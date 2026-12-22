"""Regenerate the bimmux app icon set: favicon.svg, PNGs and icon.ico.

    python generate.py        (needs Pillow)

Section Stair Mux (C2-V2, {arch++} Dark Graphite):
  - Classic tmux 3-pane T-split in crisp off-white (#f4f4f4)
  - Architectural cross-section details (45-deg staircase + two story portals)
    in subdued dark graphite (#52525b) for clear figure-ground hierarchy
  - Signature {arch++} signal-red bottom status bar (#e5484d) on obsidian (#101012)
"""
import io
import struct
from pathlib import Path

from PIL import Image, ImageDraw

ICONS = Path(__file__).resolve().parent
SVG = ICONS.parents[1] / "public" / "favicon.svg"

TILE, EDGE = "#101012", "#262626"
STRUCT, DETAIL, BAR = "#f4f4f4", "#52525b", "#e5484d"

# Master geometry on a 112x112 full-bleed rounded-square grid (rx=19).
# Vertical wall width = 7 (exact 1/16 of 112), staircase = five 9x9 steps at 45 deg.
MASTER = dict(
    u=112.0,
    rx=19.0,
    bar_y=96.0,
    vx=52.5,
    vw=7.0,
    hy=51.0,
    hh=7.0,
    stair_x0=7.5,
    steps=5,
    step=9.0,
    door_x=80.75,
    door_w=10.0,
    door_top_y=20.0,
    door_bot_y=69.0,
)

# Pixel-snapped hinting for small raster sizes (keeps T-dividers & bar razor-sharp).
HINTED = {
    16: dict(u=16.0, rx=3.0, bar_y=13.0, vx=7.0, vw=2.0, hy=7.0, hh=1.0, stair_x0=1.0, steps=3, step=2.0, door_x=11.0, door_w=2.0, door_top_y=3.0, door_bot_y=10.0),
    20: dict(u=20.0, rx=3.5, bar_y=17.0, vx=9.0, vw=2.0, hy=9.0, hh=1.5, stair_x0=1.0, steps=4, step=2.0, door_x=14.0, door_w=2.0, door_top_y=4.0, door_bot_y=12.0),
    24: dict(u=24.0, rx=4.0, bar_y=20.0, vx=11.0, vw=2.0, hy=11.0, hh=2.0, stair_x0=2.0, steps=3, step=3.0, door_x=17.0, door_w=2.0, door_top_y=4.0, door_bot_y=15.0),
    32: dict(u=32.0, rx=5.5, bar_y=27.0, vx=15.0, vw=2.0, hy=15.0, hh=2.0, stair_x0=3.0, steps=4, step=3.0, door_x=23.0, door_w=3.0, door_top_y=6.0, door_bot_y=20.0),
    40: dict(u=40.0, rx=7.0, bar_y=34.0, vx=19.0, vw=2.5, hy=18.0, hh=2.5, stair_x0=3.0, steps=4, step=4.0, door_x=29.0, door_w=3.5, door_top_y=7.0, door_bot_y=25.0),
}


def stair_polygon(x0, bar_y, steps, step, vx, hy):
    pts = [(x0, bar_y)]
    x, y = x0, bar_y
    for _ in range(steps):
        y -= step
        pts.append((x, y))
        x += step
        pts.append((x, y))
    # Meet vertical wall cleanly and return along the 45-degree soffit line
    if pts[-1] != (vx, hy):
        pts.append((vx, hy))
    pts.append((vx, hy + step))
    soffit_x = vx - (bar_y - (hy + step))
    pts.append((soffit_x, bar_y))
    return pts


def render(size, ss=16):
    g = dict(HINTED.get(size, MASTER))
    if size >= 256:
        ss = 8
    n, k = size * ss, size * ss / g["u"]
    r = g["rx"] * k
    b = max(1.0, size / 128.0) * ss

    # Dark tile with crisp subtle rim (keeps silhouette visible on dark taskbars)
    img = Image.new("RGB", (n, n), EDGE)
    d = ImageDraw.Draw(img)
    d.rounded_rectangle([b, b, n - b - 1, n - b - 1], max(0.0, r - b), fill=TILE)

    # Architectural cross-section details in subdued graphite (#52525b)
    stair = stair_polygon(g["stair_x0"], g["bar_y"], g["steps"], g["step"], g["vx"], g["hy"])
    d.polygon([(x * k, y * k) for x, y in stair], fill=DETAIL)
    d.rectangle([g["door_x"] * k, g["door_top_y"] * k, (g["door_x"] + g["door_w"]) * k, g["hy"] * k], fill=DETAIL)
    d.rectangle([g["door_x"] * k, g["door_bot_y"] * k, (g["door_x"] + g["door_w"]) * k, g["bar_y"] * k], fill=DETAIL)

    # Main tmux 3-pane T-frame in crisp off-white (#f4f4f4)
    d.rectangle([g["vx"] * k, 0, (g["vx"] + g["vw"]) * k, g["bar_y"] * k], fill=STRUCT)
    d.rectangle([g["vx"] * k, g["hy"] * k, n, (g["hy"] + g["hh"]) * k], fill=STRUCT)

    # Signature {arch++} red bottom status bar (#e5484d)
    d.rectangle([0, g["bar_y"] * k, n, n], fill=BAR)

    # Rounded-square alpha mask
    mask = Image.new("L", (n, n), 0)
    ImageDraw.Draw(mask).rounded_rectangle([0, 0, n - 1, n - 1], r, fill=255)
    out = img.resize((size, size), Image.BOX)
    out.putalpha(mask.resize((size, size), Image.BOX))
    return out


def svg():
    g = MASTER
    num = lambda v: f"{v:g}"
    stair = stair_polygon(g["stair_x0"], g["bar_y"], g["steps"], g["step"], g["vx"], g["hy"])
    stair_pts = " ".join(f"{num(x)},{num(y)}" for x, y in stair)
    u, rx = num(g["u"]), num(g["rx"])
    return "\n".join([
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {u} {u}" fill="none">',
        "  <title>bimmux</title>",
        f'  <defs><clipPath id="r"><rect width="{u}" height="{u}" rx="{rx}"/></clipPath></defs>',
        '  <g clip-path="url(#r)">',
        f'    <rect width="{u}" height="{num(g["bar_y"])}" fill="{EDGE}"/>',
        f'    <rect x="1" y="1" width="{num(g["u"] - 2)}" height="{num(g["u"] - 2)}" rx="{num(g["rx"] - 1)}" fill="{TILE}"/>',
        f'    <polygon points="{stair_pts}" fill="{DETAIL}"/>',
        f'    <rect x="{num(g["door_x"])}" y="{num(g["door_top_y"])}" width="{num(g["door_w"])}" height="{num(g["hy"] - g["door_top_y"])}" fill="{DETAIL}"/>',
        f'    <rect x="{num(g["door_x"])}" y="{num(g["door_bot_y"])}" width="{num(g["door_w"])}" height="{num(g["bar_y"] - g["door_bot_y"])}" fill="{DETAIL}"/>',
        f'    <rect x="{num(g["vx"])}" width="{num(g["vw"])}" height="{num(g["bar_y"])}" fill="{STRUCT}"/>',
        f'    <rect x="{num(g["vx"])}" y="{num(g["hy"])}" width="{num(g["u"] - g["vx"])}" height="{num(g["hh"])}" fill="{STRUCT}"/>',
        f'    <rect y="{num(g["bar_y"])}" width="{u}" height="{num(g["u"] - g["bar_y"])}" fill="{BAR}"/>',
        "  </g>",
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
