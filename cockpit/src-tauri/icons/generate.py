"""Regenerate the bimmux app icon set: favicon.svg, PNGs and icon.ico.

    python generate.py        (needs Pillow)

B1 Pure Sketch ({arch++} / bimplot sibling mark):
  - Shared {arch++} tile (#0b0b0e fill, #27272f border, rx=22 on 128x128)
  - Shared curly braces { } (#f4f4f6, 5.5u stroke) matching bimplot
  - Minimalist tmux 3-pane multiplexer square (#18181f fill, #f4f4f6 3.5u grid)
"""
import io
import math
import struct
from pathlib import Path

from PIL import Image, ImageDraw

ICONS = Path(__file__).resolve().parent
SVG = ICONS.parents[1] / "public" / "favicon.svg"

TILE, EDGE = "#0b0b0e", "#27272f"
INK, PANE = "#f4f4f6", "#18181f"

LEFT_BRACE_D = (
    "M36 28C29 28 27 32 27 38V54C27 59 24 63 19 64"
    "C24 65 27 69 27 74V90C27 96 29 100 36 100"
)
RIGHT_BRACE_D = (
    "M92 28C99 28 101 32 101 38V54C101 59 104 63 109 64"
    "C104 65 101 69 101 74V90C101 96 99 100 92 100"
)


def _cubic(p0, p1, p2, p3, n=32):
    out = []
    for i in range(1, n + 1):
        t = i / n
        mt = 1.0 - t
        x = mt**3 * p0[0] + 3 * mt**2 * t * p1[0] + 3 * mt * t**2 * p2[0] + t**3 * p3[0]
        y = mt**3 * p0[1] + 3 * mt**2 * t * p1[1] + 3 * mt * t**2 * p2[1] + t**3 * p3[1]
        out.append((x, y))
    return out


def brace_points(mirror=False):
    pts = [(36.0, 28.0)]
    pts += _cubic((36.0, 28.0), (29.0, 28.0), (27.0, 32.0), (27.0, 38.0))
    pts.append((27.0, 54.0))
    pts += _cubic((27.0, 54.0), (27.0, 59.0), (24.0, 63.0), (19.0, 64.0))
    pts += _cubic((19.0, 64.0), (24.0, 65.0), (27.0, 69.0), (27.0, 74.0))
    pts.append((27.0, 90.0))
    pts += _cubic((27.0, 90.0), (27.0, 96.0), (29.0, 100.0), (36.0, 100.0))
    if mirror:
        pts = [(128.0 - x, y) for x, y in pts]
    return pts


def draw_stroke(draw, pts, width, color):
    """Draw a smooth polyline stroke with round joins and square endcaps."""
    hw = width / 2.0
    # Extend endpoints by hw for square linecap
    ext = list(pts)
    for idx, nxt in ((0, 1), (-1, -2)):
        dx, dy = ext[idx][0] - ext[nxt][0], ext[idx][1] - ext[nxt][1]
        d = math.hypot(dx, dy)
        if d > 1e-6:
            ext[idx] = (ext[idx][0] + dx / d * hw, ext[idx][1] + dy / d * hw)
    for i in range(len(ext) - 1):
        x0, y0 = ext[i]
        x1, y1 = ext[i + 1]
        dx, dy = x1 - x0, y1 - y0
        d = math.hypot(dx, dy)
        if d < 1e-6:
            continue
        nx, ny = -dy / d * hw, dx / d * hw
        draw.polygon(
            [(x0 + nx, y0 + ny), (x1 + nx, y1 + ny), (x1 - nx, y1 - ny), (x0 - nx, y0 - ny)],
            fill=color,
        )
        if 0 < i < len(ext) - 1:
            draw.ellipse([x0 - hw, y0 - hw, x0 + hw, y0 + hw], fill=color)
    # Round cap at the sharp inner/outer brace cusp (middle vertex)
    for x, y in ext[1:-1]:
        draw.ellipse([x - hw, y - hw, x + hw, y + hw], fill=color)


def render(size, ss=16):
    if size >= 256:
        ss = 8
    n = size * ss
    k = n / 128.0

    img = Image.new("RGBA", (n, n), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)

    # Outer tile (matches bimplot: x=4..124, rx=22, stroke=2)
    b = max(2.0 * k, ss * 1.0)
    x0, x1 = 4.0 * k, 124.0 * k
    r = 22.0 * k
    d.rounded_rectangle([x0 - b / 2, x0 - b / 2, x1 + b / 2, x1 + b / 2], r + b / 2, fill=EDGE)
    d.rounded_rectangle([x0 + b / 2, x0 + b / 2, x1 - b / 2, x1 - b / 2], max(0.0, r - b / 2), fill=TILE)

    # Slightly boost stroke widths at tiny raster sizes so lines stay crisp
    brace_w = (7.2 if size <= 20 else 6.2 if size <= 24 else 5.5) * k
    grid_w = (5.4 if size <= 20 else 4.8 if size <= 24 else 4.4 if size <= 32 else 3.5) * k

    for mirror in (False, True):
        pts = [(x * k, y * k) for x, y in brace_points(mirror)]
        draw_stroke(d, pts, brace_w, INK)

    # Minimalist tmux 3-pane multiplexer square (x=41..87, y=41..87)
    gx0, gx1 = 41.0 * k, 87.0 * k
    gmid = 64.0 * k
    ghw = grid_w / 2.0
    d.rectangle([gx0, gx0, gx1, gx1], fill=PANE)
    # Outer square frame (miter corners)
    d.rectangle([gx0 - ghw, gx0 - ghw, gx1 + ghw, gx0 + ghw], fill=INK)
    d.rectangle([gx0 - ghw, gx1 - ghw, gx1 + ghw, gx1 + ghw], fill=INK)
    d.rectangle([gx0 - ghw, gx0 - ghw, gx0 + ghw, gx1 + ghw], fill=INK)
    d.rectangle([gx1 - ghw, gx0 - ghw, gx1 + ghw, gx1 + ghw], fill=INK)
    # Vertical center divider + right horizontal divider
    d.rectangle([gmid - ghw, gx0, gmid + ghw, gx1], fill=INK)
    d.rectangle([gmid, gmid - ghw, gx1, gmid + ghw], fill=INK)

    return img.resize((size, size), Image.BOX)


def svg():
    return "\n".join([
        '<svg viewBox="0 0 128 128" xmlns="http://www.w3.org/2000/svg">',
        "  <title>bimmux</title>",
        f'  <rect x="4" y="4" width="120" height="120" rx="22" fill="{TILE}" stroke="{EDGE}" stroke-width="2"/>',
        f'  <path d="{LEFT_BRACE_D}"',
        f'        fill="none" stroke="{INK}" stroke-width="5.5" stroke-linecap="square" stroke-linejoin="round"/>',
        f'  <path d="{RIGHT_BRACE_D}"',
        f'        fill="none" stroke="{INK}" stroke-width="5.5" stroke-linecap="square" stroke-linejoin="round"/>',
        f'  <rect x="41" y="41" width="46" height="46" fill="{PANE}" stroke="{INK}" stroke-width="3.5" stroke-linejoin="miter"/>',
        f'  <path d="M64 41V87M64 64H87" fill="none" stroke="{INK}" stroke-width="3.5"/>',
        "</svg>",
        "",
    ])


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
