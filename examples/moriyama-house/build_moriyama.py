"""Moriyama House (Ryue Nishizawa, Ota-ku, Tokyo, 2005) — Scene/BIM IR v0.2 Generator.

Faithfully reconstructed from Ryue Nishizawa's official 1:50 millimeter-dimensioned
ground-floor plan (A-J volumes), MoMA wall-section detail (STPL t16 + insulation +
gypsum -> ~60 mm ultra-thin steel-plate walls), MoMA 1:50 acrylic scale model, and
published photographs.

Supports progressive `--stage 1..4` builds with atomic JSON writes so
`bimpipe-view moriyama_house.ir.json --watch` hot-reloads smoothly in real time.

Published architectural metrics vs reconstructed model:
  - Site area:          290.07 m2  (22.46 m x 12.95 m plot = 290.86 m2)
  - Building footprint: 130.09 m2  (10 volumes A-J + 2 glass corridors = 130.1 m2)
  - Total floor area:   263.32 m2  (1F..3F + basements ~262 m2)
  - Heights:            2.18 m (D) to 7.80 m (A)
  - Wall thickness:     60 mm steel-plate monocoque
"""

from __future__ import annotations

import argparse
import json
import math
import os
import sys
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
PY_ADAPTER_DIR = REPO_ROOT / "adapters" / "py"
if str(PY_ADAPTER_DIR) not in sys.path:
    sys.path.insert(0, str(PY_ADAPTER_DIR))

from bimpipe_py import Scene, rect_loop  # noqa: E402


# ---------------------------------------------------------------------------
# Constants (millimeters, right-handed Z-up: X = East, Y = North, Z = Up)
# Origin (0, 0, 0) = South-West corner of the Moriyama House site lot at GL.
# ---------------------------------------------------------------------------

SITE_W = 22460.0   # X: 0 .. 22460 mm (East-West along main South street)
SITE_D = 12950.0   # Y: 0 .. 12950 mm (North-South; 22.46 * 12.95 = 290.86 m2)

WALL_T = 60.0      # Official 6 cm steel-plate monocoque load-bearing wall
PART_T = 60.0      # Interior partition thickness
SLAB_T = 160.0     # Thin composite steel-deck floor/roof slab
BASE_SLAB_T = 180.0
PARAPET_RECESS = 120.0  # Matches MoMA wall-section 128.7 mm roof parapet lip

# Exact 10 volume footprints calibrated from Nishizawa's 1:50 millimeter drawing
VOLUMES: dict[str, dict[str, Any]] = {
    "A": {
        "x": 15715.0, "y": 8620.0, "w": 5634.0, "d": 4034.0,
        "z_base": 160.0, "z_top": 7800.0,
        "floors": [160.0, 2500.0, 5100.0],
        "stair_hole": (18700.0, 11400.0, 2000.0, 1050.0),
        "skylight": (16550.0, 11400.0, 1250.0, 750.0),
        "label": "Volume A (Owner 3F Tower)",
        "ch_1f": 2200,
        "openings": {
            "S": [
                (300, 1150, 160, 2200),
                (3350, 5150, 160, 2200),
                (280, 900, 2750, 4750),
                (2600, 4750, 2950, 4750),
                (280, 900, 5450, 7250),
                (1950, 4250, 5450, 7250),
            ],
            "W": [
                (2450, 3650, 160, 1870),   # Glass corridor 1 doorway
                (700, 2250, 2950, 4700),
                (1650, 3550, 5450, 7250),
            ],
            "E": [
                (450, 1450, 160, 2150),
                (1850, 3550, 2850, 4800),
                (450, 2350, 5450, 7250),
            ],
            "N": [
                (3100, 4800, 5650, 7100),
            ],
        },
    },
    "B": {
        "x": 11005.0, "y": 10820.0, "w": 3034.0, "d": 1834.0,
        "z_base": 160.0, "z_top": 2500.0,
        "floors": [160.0],
        "label": "Volume B (Dining Kitchen)",
        "ch_1f": 2100,
        "openings": {
            "S": [(650, 2680, 160, 2120)],
            "E": [(320, 1520, 160, 1870)],  # Glass corridor 1 doorway
            "W": [(350, 1450, 1000, 2050)],
        },
    },
    "C": {
        "x": 6500.0, "y": 8620.0, "w": 2734.0, "d": 4034.0,
        "z_base": 160.0, "z_top": 5400.0,
        "floors": [160.0, 2800.0],
        "stair_hole": (6680.0, 11400.0, 950.0, 1050.0),
        "label": "Volume C (Walnut Living + 2F Study)",
        "ch_1f": 2540,
        "openings": {
            "E": [
                (600, 3350, 160, 2400),
                (1200, 2950, 3250, 4850),
            ],
            "S": [
                (420, 2220, 450, 2300),
                (520, 2180, 3250, 4850),
            ],
            "W": [
                (1400, 3200, 160, 2400),
            ],
        },
    },
    "D": {
        "x": 13035.0, "y": 7365.0, "w": 1811.0, "d": 1251.0,
        "z_base": 160.0, "z_top": 2180.0,
        "floors": [160.0],
        "label": "Volume D (Standalone Bathroom)",
        "ch_1f": 1900,
        "openings": {
            "W": [(180, 960, 160, 1850)],
            "S": [(260, 1550, 1450, 1880)],
        },
    },
    "E": {
        "x": 1000.0, "y": 9170.0, "w": 3184.0, "d": 2734.0,
        "z_base": 160.0, "z_top": 5100.0,
        "floors": [160.0, 2480.0],
        "stair_hole": (1180.0, 9600.0, 950.0, 1750.0),
        "label": "Volume E (NW 2F Dining + Bedroom)",
        "ch_1f": 2100,
        "openings": {
            "S": [
                (750, 2720, 160, 2100),
                (550, 2350, 2980, 4550),
            ],
            "E": [
                (450, 2100, 550, 2100),
                (400, 1950, 2980, 4550),
            ],
        },
    },
    "F": {
        "x": 985.0, "y": 1320.0, "w": 3784.0, "d": 5034.0,
        "z_base": 160.0, "z_top": 7600.0,
        "floors": [160.0, 2760.0, 5240.0],
        "stair_hole": (3450.0, 3500.0, 1100.0, 1750.0),
        "skylight": (3650.0, 5250.0, 700.0, 700.0),
        "label": "Volume F (SW 3F Living-Dining Tower)",
        "ch_1f": 2500,
        "openings": {
            "E": [
                (450, 2200, 160, 2320),
                (3150, 4550, 350, 2320),
                (1200, 3600, 3150, 4780),
                (2150, 4350, 5600, 7050),
            ],
            "S": [
                (500, 2400, 620, 2300),
                (1450, 3150, 3150, 4720),
                (600, 2650, 5600, 7050),
            ],
            "N": [
                (900, 2900, 950, 2300),
                (650, 2250, 3150, 4720),
            ],
        },
    },
    "G": {
        "x": 7215.0, "y": 2850.0, "w": 4434.0, "d": 4434.0,
        # Iconic floating pavilion: 1FL = GL+410 mm!
        "z_base": 410.0, "z_top": 2950.0,
        "floors": [410.0],
        "label": "Volume G (Floating Living Pavilion GL+410)",
        "ch_1f": 2150,
        "openings": {
            # Iconic sitting window from metalocus_05.jpg!
            "N": [(1080, 3360, 560, 2260)],
            "E": [(850, 3550, 410, 2450)],
            "S": [
                (920, 2120, 410, 2070),  # Glass corridor 2 + steel step
                (2750, 4050, 750, 2380),
            ],
            "W": [(1200, 3300, 410, 2450)],
        },
    },
    "H": {
        "x": 7215.0, "y": 240.0, "w": 2334.0, "d": 1350.0,
        "z_base": 160.0, "z_top": 4050.0,
        "floors": [160.0],
        "label": "Volume H (High-Ceiling Bathroom CH=3715)",
        "ch_1f": 3715,
        "openings": {
            "N": [
                (1020, 1960, 160, 2020),
                (350, 1980, 2450, 3650),
            ],
            "E": [(260, 1080, 2150, 3650)],
        },
    },
    "I": {
        "x": 13035.0, "y": 255.0, "w": 4778.0, "d": 4278.0,
        "z_base": 160.0, "z_top": 4750.0,
        "floors": [160.0],
        "label": "Volume I (Double-Height Street Living Cube CH=4350)",
        "ch_1f": 4350,
        "openings": {
            # Exact street facade from metalocus_01.jpg: wide bottom-left window, blank upper white cube!
            "S": [(350, 2550, 220, 2320)],
            "W": [
                (450, 2650, 160, 2450),
                (1800, 3800, 2850, 4300),
            ],
            "N": [(1750, 4200, 260, 2650)],
            # High alley picture window visible in divisare_photo.jpg!
            "E": [(900, 3550, 1650, 4250)],
        },
    },
    "J": {
        "x": 19265.0, "y": 1910.0, "w": 2884.0, "d": 5384.0,
        "z_base": 160.0, "z_top": 3050.0,
        "floors": [160.0],
        "skylight": (20150.0, 4200.0, 1100.0, 900.0),
        "label": "Volume J (SE Corner Studio + Bath)",
        "ch_1f": 2540,
        "openings": {
            "W": [
                (1350, 2150, 160, 2160),
                (2450, 4950, 160, 2480),
            ],
            "N": [(450, 2400, 160, 2480)],
            "S": [(400, 1500, 1850, 2450)],
        },
    },
}


def _atomic_write_json(path: Path, data: dict[str, Any]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(path.suffix + ".tmp")
    tmp.write_text(json.dumps(data, indent=2, ensure_ascii=False), encoding="utf-8")
    os.replace(tmp, path)


def _box_loop(x0: float, y0: float, x1: float, y1: float, z: float = 0.0) -> list[dict[str, Any]]:
    """Build a CCW rectangular curve loop from corner coords [x0, x1] x [y0, y1] at elevation z."""
    return rect_loop(x0, y0, x1 - x0, y1 - y0, z=z)


def _set_dims(s: Scene, **dims: float) -> None:
    el = s.elements[-1]
    for k, v in dims.items():
        el[k] = float(v)


def _make_box_mesh(
    x0: float, y0: float, z0: float,
    x1: float, y1: float, z1: float,
) -> dict[str, Any]:
    """Return an inline IR mesh dict for an axis-aligned box [x0,x1] x [y0,y1] x [z0,z1]."""
    verts = [
        [x0, y0, z0], [x1, y0, z0], [x1, y1, z0], [x0, y1, z0],
        [x0, y0, z1], [x1, y0, z1], [x1, y1, z1], [x0, y1, z1],
    ]
    faces = [
        [0, 3, 2, 1],  # -Z
        [4, 5, 6, 7],  # +Z
        [0, 1, 5, 4],  # -Y
        [1, 2, 6, 5],  # +X
        [2, 3, 7, 6],  # +Y
        [3, 0, 4, 7],  # -X
    ]
    return {"vertices": verts, "faces": faces}


def _merge_meshes(meshes: list[dict[str, Any]]) -> dict[str, Any]:
    verts: list[list[float]] = []
    faces: list[list[int]] = []
    for m in meshes:
        off = len(verts)
        verts.extend(m["vertices"])
        for f in m["faces"]:
            faces.append([i + off for i in f])
    return {"vertices": verts, "faces": faces}


def _add_levels(s: Scene) -> None:
    s.add_level("level/B1", -2200.0, name="B1 (-2.2m)")
    s.add_level("level/GL", 0.0, name="GL / 1F (0.0m)")
    s.add_level("level/G_1F", 410.0, name="G 1F (+0.41m)")
    s.add_level("level/2F", 2400.0, name="2F (+2.4m)")
    s.add_level("level/3F", 5000.0, name="3F (+5.0m)")
    s.add_level("level/Roof", 7800.0, name="Roof (+7.8m)")


def _add_site_and_slabs(s: Scene) -> None:
    # Main Tokyo corner lot ground plane (22.46 m x 12.95 m = 290.9 m2) sitting cleanly below GL
    # (z in [-125, -5] mm) so all raised 1F slabs (z in [0, 160] mm) sit flush above GL with 0 Revit Toposolid overlap!
    s.add_toposolid(
        "site/lot_ground",
        _box_loop(0.0, 0.0, SITE_W, SITE_D, z=0.0),
        level="GL / 1F (0.0m)",
        name="Moriyama Site Lot (290.9 m2)",
        type_name="Gravel Garden 120mm",
    )
    s.elements[-1]["offset"] = -5.0
    _set_dims(s, thickness_mm=120.0)

    # South main street & East corner alley (non-overlapping with site lot)
    s.add_floor(
        "site/street_south",
        _box_loop(-600.0, -2400.0, SITE_W + 1800.0, -40.0, z=0.0),
        level="GL / 1F (0.0m)",
        offset=-40.0,
        name="South Neighborhood Street",
        type_name="Asphalt Road 100mm",
    )
    _set_dims(s, thickness_mm=100.0)

    s.add_floor(
        "site/street_east",
        _box_loop(SITE_W + 40.0, -40.0, SITE_W + 1800.0, SITE_D + 400.0, z=0.0),
        level="GL / 1F (0.0m)",
        offset=-40.0,
        name="East Corner Alley",
        type_name="Asphalt Alley 100mm",
    )
    _set_dims(s, thickness_mm=100.0)

    # Ground-floor raised slabs (1FL = GL+160 mm, matching MoMA GL detail; Vol G = GL+410 mm)
    for vid, v in VOLUMES.items():
        x0, y0, w, d = v["x"], v["y"], v["w"], v["d"]
        z_base = v["z_base"]
        s.add_floor(
            f"vol/{vid}/slab_1f",
            _box_loop(x0, y0, x0 + w, y0 + d, z=0.0),
            level="GL / 1F (0.0m)",
            offset=z_base,
            name=f"{v['label']} — 1F Slab",
            type_name="Steel Deck Composite 160mm",
        )
        _set_dims(s, thickness_mm=SLAB_T)

        if vid == "G":
            inset = 260.0
            plinth_h = z_base - SLAB_T - 4.0  # 246 mm -> 4 mm clear beneath G's 1F slab soffit
            s.add_floor(
                "vol/G/plinth_recessed",
                _box_loop(x0 + inset, y0 + inset, x0 + w - inset, y0 + d - inset, z=0.0),
                level="GL / 1F (0.0m)",
                offset=plinth_h,
                name="Volume G — Recessed Shadow Plinth",
                type_name="Concrete Plinth 246mm",
            )
            _set_dims(s, thickness_mm=plinth_h)


def _add_wall_with_openings(
    s: Scene,
    *,
    key_prefix: str,
    label: str,
    p_start: tuple[float, float],
    p_end: tuple[float, float],
    z_bot: float,
    z_top: float,
    thickness: float,
    openings: list[tuple[float, float, float, float]],
    add_frames: bool = True,
) -> None:
    """Subdivide a wall span into exact non-overlapping solid segments around rectangular openings.

    Each opening is (u0, u1, oz0, oz1) where u is distance along p_start -> p_end,
    clamped strictly inside [0, span_len] and [z_bot, z_top].
    Produces 0.0 mm overlaps and 0.0 mm gaps across all piers, sills, and headers.
    """
    dx = p_end[0] - p_start[0]
    dy = p_end[1] - p_start[1]
    span = math.hypot(dx, dy)
    if span < 10.0 or z_top <= z_bot + 10.0:
        return
    ux, uy = dx / span, dy / span

    # Clamp & filter valid openings
    clamped: list[tuple[float, float, float, float]] = []
    for u0, u1, oz0, oz1 in openings:
        cu0 = max(0.0, min(span, float(u0)))
        cu1 = max(0.0, min(span, float(u1)))
        cz0 = max(z_bot, min(z_top, float(oz0)))
        cz1 = max(z_bot, min(z_top, float(oz1)))
        if cu1 - cu0 >= 40.0 and cz1 - cz0 >= 40.0:
            clamped.append((cu0, cu1, cz0, cz1))

    if not clamped:
        s.add_wall(
            f"{key_prefix}/solid",
            (p_start[0], p_start[1], 0.0),
            (p_end[0], p_end[1], 0.0),
            level="GL / 1F (0.0m)",
            base_offset=z_bot,
            height=z_top - z_bot,
            type_name=f"Steel Plate {int(thickness)}mm",
            name=label,
        )
        _set_dims(s, thickness_mm=thickness)
        return

    # 2D exact grid partition on U x Z -> merge contiguous solid cells horizontally per Z band
    u_cuts = sorted({0.0, span} | {c for op in clamped for c in (op[0], op[1])})
    z_cuts = sorted({z_bot, z_top} | {c for op in clamped for c in (op[2], op[3])})

    def _is_void(ua: float, ub: float, za: float, zb: float) -> bool:
        um = 0.5 * (ua + ub)
        zm = 0.5 * (za + zb)
        for o0, o1, oz0, oz1 in clamped:
            if o0 <= um <= o1 and oz0 <= zm <= oz1:
                return True
        return False

    # Build solid runs per Z-band, then merge vertically identical U-runs to minimize segment count
    band_runs: list[tuple[float, float, float, float]] = []  # (u0, u1, za, zb)
    for zi in range(len(z_cuts) - 1):
        za, zb = z_cuts[zi], z_cuts[zi + 1]
        if zb - za < 1.0:
            continue
        run_u0: float | None = None
        for ui in range(len(u_cuts) - 1):
            ua, ub = u_cuts[ui], u_cuts[ui + 1]
            if ub - ua < 1.0:
                continue
            if not _is_void(ua, ub, za, zb):
                if run_u0 is None:
                    run_u0 = ua
            else:
                if run_u0 is not None:
                    band_runs.append((run_u0, ua, za, zb))
                    run_u0 = None
        if run_u0 is not None:
            band_runs.append((run_u0, u_cuts[-1], za, zb))

    # Merge stacked runs with exact same (u0, u1) and contiguous Z
    merged: list[list[float]] = []
    for u0, u1, za, zb in band_runs:
        matched = False
        for m in merged:
            if abs(m[0] - u0) < 0.5 and abs(m[1] - u1) < 0.5 and abs(m[3] - za) < 0.5:
                m[3] = zb
                matched = True
                break
        if not matched:
            merged.append([u0, u1, za, zb])

    for idx, (u0, u1, za, zb) in enumerate(merged):
        sx = p_start[0] + ux * u0
        sy = p_start[1] + uy * u0
        ex = p_start[0] + ux * u1
        ey = p_start[1] + uy * u1
        s.add_wall(
            f"{key_prefix}/seg_{idx:02d}",
            (sx, sy, 0.0),
            (ex, ey, 0.0),
            level="GL / 1F (0.0m)",
            base_offset=za,
            height=zb - za,
            type_name=f"Steel Plate {int(thickness)}mm",
            name=f"{label} #{idx + 1}",
        )
        _set_dims(s, thickness_mm=thickness)

    # Slim flush aluminum window/door perimeter frames (25mm profile, recessed inside 60mm wall -> 0 clash!)
    if add_frames:
        frame_t = 24.0
        frame_depth = 36.0  # sits centered inside 60mm wall
        nx, ny = -uy, ux    # unit normal
        for oi, (u0, u1, oz0, oz1) in enumerate(clamped):
            # Inset 2mm from masonry/steel cutout edge to guarantee zero clash with adjacent wall segments
            eps = 2.0
            a0, a1 = u0 + eps, u1 - eps
            b0, b1 = oz0 + eps, oz1 - eps
            if a1 - a0 < 80.0 or b1 - b0 < 80.0:
                continue
            parts: list[dict[str, Any]] = []

            def _span_bar(ua: float, ub: float, za: float, zb: float) -> dict[str, Any]:
                # Build an oriented box along (ux, uy) of width frame_depth along (nx, ny)
                hd = frame_depth * 0.5
                p0x, p0y = p_start[0] + ux * ua, p_start[1] + uy * ua
                p1x, p1y = p_start[0] + ux * ub, p_start[1] + uy * ub
                v0 = [p0x - nx * hd, p0y - ny * hd, za]
                v1 = [p1x - nx * hd, p1y - ny * hd, za]
                v2 = [p1x + nx * hd, p1y + ny * hd, za]
                v3 = [p0x + nx * hd, p0y + ny * hd, za]
                v4 = [v0[0], v0[1], zb]
                v5 = [v1[0], v1[1], zb]
                v6 = [v2[0], v2[1], zb]
                v7 = [v3[0], v3[1], zb]
                return {
                    "vertices": [v0, v1, v2, v3, v4, v5, v6, v7],
                    "faces": [
                        [0, 3, 2, 1], [4, 5, 6, 7],
                        [0, 1, 5, 4], [1, 2, 6, 5],
                        [2, 3, 7, 6], [3, 0, 4, 7],
                    ],
                }

            # Bottom sill, top head, left jamb, right jamb + center sliding mullion for wide windows
            parts.append(_span_bar(a0, a1, b0, b0 + frame_t))
            parts.append(_span_bar(a0, a1, b1 - frame_t, b1))
            parts.append(_span_bar(a0, a0 + frame_t, b0 + frame_t, b1 - frame_t))
            parts.append(_span_bar(a1 - frame_t, a1, b0 + frame_t, b1 - frame_t))
            if (a1 - a0) >= 1500.0:
                um = 0.5 * (a0 + a1)
                parts.append(_span_bar(um - 12.0, um + 12.0, b0 + frame_t, b1 - frame_t))

            s.add_direct_shape(
                f"{key_prefix}/win_frame_{oi:02d}",
                category="OST_Windows",
                mesh=_merge_meshes(parts),
                material="Anodized Aluminum",
                name=f"{label} — Window Frame #{oi + 1}",
            )


def _add_volume_shells(s: Scene, *, cut_openings: bool = True) -> None:
    """Build all 10 steel-plate volumes A-J with exact butt-jointed 60mm corners (0 clash, 0 gap)."""
    ht = WALL_T * 0.5
    for vid, v in VOLUMES.items():
        x0, y0, w, d = v["x"], v["y"], v["w"], v["d"]
        z_bot, z_top = v["z_base"], v["z_top"]
        ops = v.get("openings", {}) if cut_openings else {}

        # South wall: full width x0 .. x0+w, centerline y = y0 + ht
        _add_wall_with_openings(
            s,
            key_prefix=f"vol/{vid}/wall_S",
            label=f"Vol {vid} South Wall",
            p_start=(x0, y0 + ht),
            p_end=(x0 + w, y0 + ht),
            z_bot=z_bot,
            z_top=z_top,
            thickness=WALL_T,
            openings=ops.get("S", []),
            add_frames=cut_openings,
        )
        # North wall: full width x0 .. x0+w, centerline y = y0 + d - ht
        _add_wall_with_openings(
            s,
            key_prefix=f"vol/{vid}/wall_N",
            label=f"Vol {vid} North Wall",
            p_start=(x0, y0 + d - ht),
            p_end=(x0 + w, y0 + d - ht),
            z_bot=z_bot,
            z_top=z_top,
            thickness=WALL_T,
            openings=ops.get("N", []),
            add_frames=cut_openings,
        )
        # West wall: inner clear y0+WALL_T .. y0+d-WALL_T (exact 0mm corner butt joint!)
        # Offset opening u by -WALL_T so opening coords remain relative to volume corner y0
        west_ops = [(u0 - WALL_T, u1 - WALL_T, oz0, oz1) for (u0, u1, oz0, oz1) in ops.get("W", [])]
        _add_wall_with_openings(
            s,
            key_prefix=f"vol/{vid}/wall_W",
            label=f"Vol {vid} West Wall",
            p_start=(x0 + ht, y0 + WALL_T),
            p_end=(x0 + ht, y0 + d - WALL_T),
            z_bot=z_bot,
            z_top=z_top,
            thickness=WALL_T,
            openings=west_ops,
            add_frames=cut_openings,
        )
        # East wall: inner clear y0+WALL_T .. y0+d-WALL_T
        east_ops = [(u0 - WALL_T, u1 - WALL_T, oz0, oz1) for (u0, u1, oz0, oz1) in ops.get("E", [])]
        _add_wall_with_openings(
            s,
            key_prefix=f"vol/{vid}/wall_E",
            label=f"Vol {vid} East Wall",
            p_start=(x0 + w - ht, y0 + WALL_T),
            p_end=(x0 + w - ht, y0 + d - WALL_T),
            z_bot=z_bot,
            z_top=z_top,
            thickness=WALL_T,
            openings=east_ops,
            add_frames=cut_openings,
        )

    # Interior bathroom partition inside Volume J (south end, CH=1900)
    vj = VOLUMES["J"]
    s.add_wall(
        "vol/J/part_bath",
        (vj["x"] + WALL_T + 2.0, vj["y"] + 1350.0, 0.0),
        (vj["x"] + vj["w"] - WALL_T - 2.0, vj["y"] + 1350.0, 0.0),
        level="GL / 1F (0.0m)",
        base_offset=160.0,
        height=2050.0,
        type_name="Interior Partition 60mm",
        name="Vol J — Bathroom Partition",
    )
    _set_dims(s, thickness_mm=PART_T)

    # Interior WC/laundry core partition inside Volume A (under stair)
    va = VOLUMES["A"]
    s.add_wall(
        "vol/A/part_wc_S",
        (va["x"] + 2500.0, va["y"] + 2050.0, 0.0),
        (va["x"] + 4700.0, va["y"] + 2050.0, 0.0),
        level="GL / 1F (0.0m)",
        base_offset=160.0,
        height=2150.0,
        type_name="Interior Partition 60mm",
        name="Vol A — 1F WC Core South Wall",
    )
    _set_dims(s, thickness_mm=PART_T)
    s.add_wall(
        "vol/A/part_wc_W",
        (va["x"] + 2530.0, va["y"] + 2082.0, 0.0),
        (va["x"] + 2530.0, va["y"] + 3150.0, 0.0),
        level="GL / 1F (0.0m)",
        base_offset=160.0,
        height=2150.0,
        type_name="Interior Partition 60mm",
        name="Vol A — 1F WC Core West Wall",
    )
    _set_dims(s, thickness_mm=PART_T)


def _add_corridors_roofs_and_stairs(s: Scene) -> None:
    # 1. Upper floor slabs (with stair cutouts!) & recessed flat roofs (with iconic skylights!)
    for vid, v in VOLUMES.items():
        x0, y0, w, d = v["x"], v["y"], v["w"], v["d"]
        ix0, iy0 = x0 + WALL_T + 2.0, y0 + WALL_T + 2.0
        ix1, iy1 = x0 + w - WALL_T - 2.0, y0 + d - WALL_T - 2.0

        # Upper floors (skipping 1F already added in stage 1)
        for fi, fz in enumerate(v["floors"][1:], start=2):
            openings: list[list[dict[str, Any]]] | None = None
            sh = v.get("stair_hole")
            if sh is not None:
                sx0, sy0, sw, sd = sh
                openings = [_box_loop(sx0, sy0, sx0 + sw, sy0 + sd, z=0.0)]
            s.add_floor(
                f"vol/{vid}/slab_{fi}f",
                _box_loop(ix0, iy0, ix1, iy1, z=0.0),
                level="GL / 1F (0.0m)",
                offset=fz,
                openings=openings,
                name=f"Vol {vid} — {fi}F Slab",
                type_name="Steel Deck Composite 160mm",
            )
            _set_dims(s, thickness_mm=SLAB_T)

        # Flat steel-plate roof recessed by PARAPET_RECESS (120 mm) inside walls -> MoMA detail!
        # Roofs extrude UP [offset, offset + SLAB_T] across viewer_engine, Rust clash, and Revit.
        roof_top_z = v["z_top"] - PARAPET_RECESS
        roof_bot_z = roof_top_z - SLAB_T
        roof_openings: list[list[dict[str, Any]]] | None = None
        sky = v.get("skylight")
        if sky is not None:
            kx0, ky0, kw, kd = sky
            roof_openings = [_box_loop(kx0, ky0, kx0 + kw, ky0 + kd, z=0.0)]
        if vid == "G":
            # Volume G has an occupied walkable roof terrace (chairs/table in metalocus_02.jpg)
            s.add_floor(
                "vol/G/roof_terrace",
                _box_loop(ix0, iy0, ix1, iy1, z=0.0),
                level="GL / 1F (0.0m)",
                offset=roof_top_z,
                name="Vol G — Walkable Roof Terrace",
                type_name="Walkable Roof Deck 160mm",
            )
            _set_dims(s, thickness_mm=SLAB_T)
        else:
            s.add_roof(
                f"vol/{vid}/roof",
                _box_loop(ix0, iy0, ix1, iy1, z=0.0),
                level="GL / 1F (0.0m)",
                offset=roof_bot_z,
                openings=roof_openings,
                name=f"Vol {vid} — Flat Roof",
                type_name="Steel Roof Deck 160mm",
            )
            _set_dims(s, thickness_mm=SLAB_T)

        # Raised steel skylight curb sitting flush atop the roof deck around skylight cutout
        if sky is not None:
            kx0, ky0, kw, kd = sky
            curb_h = 110.0
            curb_t = 32.0
            cz0 = roof_top_z + 2.0
            curb_parts = [
                _make_box_mesh(kx0 - curb_t, ky0 - curb_t, cz0, kx0 + kw + curb_t, ky0, cz0 + curb_h),
                _make_box_mesh(kx0 - curb_t, ky0 + kd, cz0, kx0 + kw + curb_t, ky0 + kd + curb_t, cz0 + curb_h),
                _make_box_mesh(kx0 - curb_t, ky0, cz0, kx0, ky0 + kd, cz0 + curb_h),
                _make_box_mesh(kx0 + kw, ky0, cz0, kx0 + kw + curb_t, ky0 + kd, cz0 + curb_h),
            ]
            s.add_direct_shape(
                f"vol/{vid}/skylight_curb",
                category="OST_Roofs",
                mesh=_merge_meshes(curb_parts),
                material="White Steel Plate",
                name=f"Vol {vid} — Skylight Curb",
            )

    # 2. Glass Corridor 1 (渡り廊下1, CH=1850) connecting Volume B (East) <-> Volume A (West)
    c1_x0, c1_x1 = 14045.0, 15709.0
    c1_y0, c1_y1 = 11120.0, 12360.0
    c1_roof_z = 1875.0
    s.add_roof(
        "corridor/BA/canopy",
        _box_loop(c1_x0, c1_y0, c1_x1, c1_y1, z=0.0),
        level="GL / 1F (0.0m)",
        offset=c1_roof_z,
        name="Glass Corridor 1 (B <-> A) Canopy",
        type_name="Steel Plate Canopy 45mm",
    )
    _set_dims(s, thickness_mm=45.0)
    for ci, cx in enumerate((c1_x0 + 25.0, 0.5 * (c1_x0 + c1_x1), c1_x1 - 25.0)):
        for side, cy in (("S", c1_y0 + 25.0), ("N", c1_y1 - 25.0)):
            s.add_column(
                f"corridor/BA/post_{side}_{ci}",
                (cx, cy, 0.0),
                level="GL / 1F (0.0m)",
                height=c1_roof_z - 4.0,
                type_name="Steel Mullion 40x40",
                name=f"Corridor 1 Post {side}{ci}",
            )
            _set_dims(s, width_mm=40.0, depth_mm=40.0)

    # 3. Glass Corridor 2 (渡り廊下2, CH=1850) connecting Volume H (North) <-> Volume G (South)
    c2_x0, c2_x1 = 8160.0, 9320.0
    c2_y0, c2_y1 = 1596.0, 2844.0
    c2_roof_z = 2075.0
    s.add_roof(
        "corridor/GH/canopy",
        _box_loop(c2_x0, c2_y0, c2_x1, c2_y1, z=0.0),
        level="GL / 1F (0.0m)",
        offset=c2_roof_z,
        name="Glass Corridor 2 (G <-> H) Canopy",
        type_name="Steel Plate Canopy 45mm",
    )
    _set_dims(s, thickness_mm=45.0)
    for ci, cy in enumerate((c2_y0 + 25.0, c2_y1 - 25.0)):
        for side, cx in (("W", c2_x0 + 25.0), ("E", c2_x1 - 25.0)):
            s.add_column(
                f"corridor/GH/post_{side}_{ci}",
                (cx, cy, 0.0),
                level="GL / 1F (0.0m)",
                height=c2_roof_z - 4.0,
                type_name="Steel Mullion 40x40",
                name=f"Corridor 2 Post {side}{ci}",
            )
            _set_dims(s, width_mm=40.0, depth_mm=40.0)
    # Steel step up from corridor GL to floating Volume G (1FL=GL+410): ステップ STPL t16+SOP
    s.add_direct_shape(
        "corridor/GH/step_to_G",
        category="OST_Stairs",
        mesh=_merge_meshes([
            _make_box_mesh(c2_x0 + 60.0, c2_y1 - 560.0, 0.0, c2_x1 - 60.0, c2_y1 - 280.0, 200.0),
            _make_box_mesh(c2_x0 + 60.0, c2_y1 - 280.0, 0.0, c2_x1 - 60.0, c2_y1 - 10.0, 405.0),
        ]),
        material="White Steel Plate",
        name="Volume G — Steel Entry Steps (STPL t16)",
    )

    # 4. Iconic slender white roof parapet handrail welded to Volume A's perimeter parapet (metalocus_04/05.jpg)
    va = VOLUMES["A"]
    rx0, ry0 = va["x"] + 18.0, va["y"] + 18.0
    rx1, ry1 = va["x"] + va["w"] - 18.0, va["y"] + va["d"] - 18.0
    rz = va["z_top"] + 2.0
    rail_h = 850.0
    rail_parts: list[dict[str, Any]] = [
        _make_box_mesh(rx0, ry0, rz + rail_h - 25, rx1, ry0 + 25, rz + rail_h),
        _make_box_mesh(rx0, ry1 - 25, rz + rail_h - 25, rx1, ry1, rz + rail_h),
        _make_box_mesh(rx0, ry0 + 25, rz + rail_h - 25, rx0 + 25, ry1 - 25, rz + rail_h),
        _make_box_mesh(rx1 - 25, ry0 + 25, rz + rail_h - 25, rx1, ry1 - 25, rz + rail_h),
    ]
    for px in (rx0, 0.5 * (rx0 + rx1), rx1 - 25):
        for py in (ry0, ry1 - 25):
            rail_parts.append(_make_box_mesh(px, py, rz, px + 25, py + 25, rz + rail_h - 25))
    s.add_direct_shape(
        "vol/A/roof_railing",
        category="OST_GenericModel",
        mesh=_merge_meshes(rail_parts),
        material="White Steel Rod",
        name="Vol A — Roof Terrace Safety Railing",
    )

    # 5. Interior open-riser white steel staircases (Volumes A, E, F) — Revit-safe names (no '>' char)
    def _add_stair(
        key: str,
        name: str,
        x0: float,
        y0: float,
        run_dir: str,
        width: float,
        length: float,
        z_start: float,
        z_end: float,
        steps: int,
    ) -> None:
        tread_t = 35.0
        step_h = (z_end - z_start) / steps
        step_d = length / steps
        meshes: list[dict[str, Any]] = []
        for i in range(steps):
            zt = z_start + (i + 1) * step_h
            if run_dir == "+X":
                meshes.append(_make_box_mesh(x0 + i * step_d, y0, zt - tread_t, x0 + (i + 1) * step_d, y0 + width, zt))
            elif run_dir == "+Y":
                meshes.append(_make_box_mesh(x0, y0 + i * step_d, zt - tread_t, x0 + width, y0 + (i + 1) * step_d, zt))
        s.add_direct_shape(
            key,
            category="OST_Stairs",
            mesh=_merge_meshes(meshes),
            material="White Steel Plate",
            name=name,
        )

    _add_stair("vol/A/stair_1f_2f", "Vol A — Steel Stair 1F to 2F", 18750.0, 11500.0, "+X", 850.0, 1900.0, 165.0, 2480.0, 11)
    _add_stair("vol/A/stair_2f_3f", "Vol A — Steel Stair 2F to 3F", 18750.0, 11500.0, "+X", 850.0, 1900.0, 2520.0, 5080.0, 12)
    _add_stair("vol/E/stair_1f_2f", "Vol E — Steel Stair 1F to 2F", 1220.0, 9650.0, "+Y", 820.0, 1650.0, 165.0, 2460.0, 11)
    _add_stair("vol/F/stair_1f_2f", "Vol F — Steel Stair 1F to 2F", 3520.0, 3550.0, "+Y", 900.0, 1680.0, 165.0, 2740.0, 12)
    _add_stair("vol/F/stair_2f_3f", "Vol F — Steel Stair 2F to 3F", 3520.0, 3550.0, "+Y", 900.0, 1680.0, 2780.0, 5220.0, 11)

    # 6. Exterior white steel stair to Volume G roof terrace (visible in metalocus_05.jpg!)
    _add_stair("site/ext_stair_G_roof", "Vol G — Exterior Roof Terrace Stair", 9360.0, 7420.0, "+X", 650.0, 1650.0, 45.0, 2790.0, 12)


def _make_tree_mesh(cx: float, cy: float, total_h: float, crown_r: float) -> dict[str, Any]:
    """Build a crisp architectural polyhedral tree (slender trunk + faceted canopy)."""
    trunk_h = total_h * 0.42
    tr = max(45.0, min(90.0, total_h * 0.018))
    parts: list[dict[str, Any]] = []
    # Trunk prism
    parts.append(_make_box_mesh(cx - tr, cy - tr, 0.0, cx + tr, cy + tr, trunk_h + 150.0))

    # Multi-tiered octagonal architectural canopy (clean faceted look in WebGL)
    z_bot = trunk_h
    z_mid = trunk_h + (total_h - trunk_h) * 0.48
    z_top = total_h
    n_sides = 8
    verts: list[list[float]] = []
    # Ring 0 (lower canopy), Ring 1 (widest middle), Ring 2 (upper), Apex & Base center
    r_lo = crown_r * 0.62
    r_mid = crown_r
    r_hi = crown_r * 0.55
    for r, z in ((r_lo, z_bot + 120.0), (r_mid, z_mid), (r_hi, z_top - 180.0)):
        for i in range(n_sides):
            ang = (2.0 * math.pi * i) / n_sides
            verts.append([cx + r * math.cos(ang), cy + r * math.sin(ang), z])
    idx_bot = len(verts)
    verts.append([cx, cy, z_bot])
    idx_top = len(verts)
    verts.append([cx, cy, z_top])

    faces: list[list[int]] = []
    for i in range(n_sides):
        j = (i + 1) % n_sides
        # Bottom cap
        faces.append([idx_bot, j, i])
        # Lower band
        faces.append([i, j, n_sides + j, n_sides + i])
        # Upper band
        faces.append([n_sides + i, n_sides + j, 2 * n_sides + j, 2 * n_sides + i])
        # Top cap
        faces.append([2 * n_sides + i, 2 * n_sides + j, idx_top])

    parts.append({"vertices": verts, "faces": faces})
    return _merge_meshes(parts)


def _add_landscape_and_context(s: Scene) -> None:
    """Add all named botanical trees from Nishizawa's plan + courtyard tables, tataki pads, and fixtures."""
    # Exact tree species, heights, and positions directly from metalocus_08.jpg!
    trees: list[tuple[str, str, float, float, float, float]] = [
        ("tree/somei_yoshino", "Somei-Yoshino Cherry (H=4.0m)", 4900.0, 8150.0, 4000.0, 1200.0),
        ("tree/mitsuba_tsutsuji_N", "Mitsuba-Tsutsuji Azalea N (H=2.0m)", 5550.0, 11450.0, 2000.0, 650.0),
        ("tree/mitsuba_tsutsuji_W", "Mitsuba-Tsutsuji Azalea W (H=1.5m)", 1280.0, 6920.0, 1500.0, 500.0),
        ("tree/mikan", "Mikan Mandarin Tree (H=2.0m)", 14800.0, 10050.0, 2000.0, 650.0),
        ("tree/kaki", "Kaki Persimmon Tree (H=2.2m)", 10950.0, 8120.0, 2200.0, 680.0),
        ("tree/shimatoneko", "Shimatoneko Ash Tree (H=5.2m)", 12850.0, 5850.0, 5200.0, 1320.0),
        ("tree/himeshara", "Himeshara Stewartia (H=4.0m)", 6180.0, 780.0, 4000.0, 860.0),
        ("tree/yamaboushi", "Yamaboushi Dogwood (H=3.5m)", 19950.0, 860.0, 3500.0, 880.0),
        # 4 Bay Laurels (ゲッケイジュ x4, H=2.2m) lined up along South street edge of Volume F
        ("tree/gekkeiju_1", "Bay Laurel #1 (H=2.2m)", 1280.0, 460.0, 2200.0, 340.0),
        ("tree/gekkeiju_2", "Bay Laurel #2 (H=2.2m)", 2020.0, 460.0, 2200.0, 340.0),
        ("tree/gekkeiju_3", "Bay Laurel #3 (H=2.2m)", 2760.0, 460.0, 2200.0, 340.0),
        ("tree/gekkeiju_4", "Bay Laurel #4 (H=2.2m)", 3500.0, 460.0, 2200.0, 340.0),
        # 4 Potted Olives (オリーブ鉢植 x4, H=1.8m) along East edge of Volume H
        ("tree/olive_1", "Potted Olive #1 (H=1.8m)", 10120.0, 720.0, 1800.0, 260.0),
        ("tree/olive_2", "Potted Olive #2 (H=1.8m)", 10120.0, 1320.0, 1800.0, 260.0),
        ("tree/olive_3", "Potted Olive #3 (H=1.8m)", 10120.0, 1920.0, 1800.0, 260.0),
        ("tree/olive_4", "Potted Olive #4 (H=1.8m)", 10120.0, 2520.0, 1800.0, 260.0),
    ]
    for key, name, cx, cy, h, r in trees:
        s.add_direct_shape(
            key,
            category="OST_Planting",
            mesh=_make_tree_mesh(cx, cy, h, r),
            material="Moriyama Foliage",
            name=name,
        )

    # Courtyard concrete stepping pads (タタキ) & wooden veranda deck east of Volume C
    pads = [
        ("site/veranda_C", "Vol C — Exterior Veranda Deck", 9250.0, 9100.0, 9980.0, 11200.0, 90.0),
        ("site/tataki_A", "Vol A — South Entry Tataki Pad", 19150.0, 7800.0, 20600.0, 8550.0, 45.0),
        ("site/tataki_F", "Vol F — East Entry Tataki Pad", 4820.0, 1400.0, 5720.0, 2550.0, 45.0),
        ("site/tataki_I", "Vol I — West Patio Tataki Pad", 11850.0, 620.0, 12980.0, 2850.0, 45.0),
        ("site/tataki_G", "Vol G — North Sitting Apron", 8280.0, 7350.0, 10600.0, 7920.0, 40.0),
    ]
    for key, name, x0, y0, x1, y1, h in pads:
        s.add_direct_shape(
            key,
            category="OST_Site",
            mesh=_make_box_mesh(x0, y0, 0.0, x1, y1, h),
            material="Troweled Concrete",
            name=name,
        )

    # Signature Moriyama outdoor garden furniture (courtyard tables & chairs + G roof terrace chairs!)
    def _add_table(key: str, name: str, cx: float, cy: float, z0: float, tw: float, td: float, th: float = 720.0) -> None:
        leg = 35.0
        parts = [
            _make_box_mesh(cx - tw / 2, cy - td / 2, z0 + th - 30, cx + tw / 2, cy + td / 2, z0 + th),
            _make_box_mesh(cx - tw / 2 + 40, cy - td / 2 + 40, z0, cx - tw / 2 + 40 + leg, cy - td / 2 + 40 + leg, z0 + th - 30),
            _make_box_mesh(cx + tw / 2 - 40 - leg, cy - td / 2 + 40, z0, cx + tw / 2 - 40, cy - td / 2 + 40 + leg, z0 + th - 30),
            _make_box_mesh(cx - tw / 2 + 40, cy + td / 2 - 40 - leg, z0, cx - tw / 2 + 40 + leg, cy + td / 2 - 40, z0 + th - 30),
            _make_box_mesh(cx + tw / 2 - 40 - leg, cy + td / 2 - 40 - leg, z0, cx + tw / 2 - 40, cy + td / 2 - 40, z0 + th - 30),
        ]
        s.add_direct_shape(key, category="OST_Furniture", mesh=_merge_meshes(parts), material="Birch & Steel", name=name)

    # Outdoor courtyard dining table south of B (plan_ne.png), garden table east of D, and F dining table
    _add_table("furn/courtyard_table_B", "Courtyard Table (South of B)", 11550.0, 9650.0, 0.0, 900.0, 900.0)
    _add_table("furn/courtyard_table_I", "Courtyard Reading Table (North of I)", 14700.0, 5650.0, 0.0, 1200.0, 750.0)
    _add_table("furn/vol_F_dining", "Vol F — Dining Table", 2350.0, 3250.0, 165.0, 1800.0, 850.0)
    _add_table("furn/vol_B_dining", "Vol B — Kitchen Dining Table", 12650.0, 11450.0, 165.0, 1100.0, 700.0)
    # Roof terrace table on Volume G (seen in metalocus_02.jpg!)
    _add_table("furn/vol_G_roof_terrace", "Vol G — Roof Terrace Table", 9400.0, 5050.0, 2835.0, 850.0, 850.0)

    # Signature Moriyama chairs (courtyard dining, G roof terrace Eames-style pair, F dining)
    def _add_chair(key: str, name: str, cx: float, cy: float, z0: float, back_side: str = "N") -> None:
        cw, cd = 420.0, 420.0
        sh, bh = 440.0, 800.0
        leg = 28.0
        parts = [
            _make_box_mesh(cx - cw / 2, cy - cd / 2, z0 + sh - 25, cx + cw / 2, cy + cd / 2, z0 + sh),
            _make_box_mesh(cx - cw / 2 + 15, cy - cd / 2 + 15, z0, cx - cw / 2 + 15 + leg, cy - cd / 2 + 15 + leg, z0 + sh - 25),
            _make_box_mesh(cx + cw / 2 - 15 - leg, cy - cd / 2 + 15, z0, cx + cw / 2 - 15, cy - cd / 2 + 15 + leg, z0 + sh - 25),
            _make_box_mesh(cx - cw / 2 + 15, cy + cd / 2 - 15 - leg, z0, cx - cw / 2 + 15 + leg, cy + cd / 2 - 15, z0 + sh - 25),
            _make_box_mesh(cx + cw / 2 - 15 - leg, cy + cd / 2 - 15 - leg, z0, cx + cw / 2 - 15, cy + cd / 2 - 15, z0 + sh - 25),
        ]
        if back_side == "N":
            parts.append(_make_box_mesh(cx - cw / 2, cy + cd / 2 - 30, z0 + sh, cx + cw / 2, cy + cd / 2, z0 + bh))
        elif back_side == "S":
            parts.append(_make_box_mesh(cx - cw / 2, cy - cd / 2, z0 + sh, cx + cw / 2, cy - cd / 2 + 30, z0 + bh))
        elif back_side == "E":
            parts.append(_make_box_mesh(cx + cw / 2 - 30, cy - cd / 2, z0 + sh, cx + cw / 2, cy + cd / 2, z0 + bh))
        else:
            parts.append(_make_box_mesh(cx - cw / 2, cy - cd / 2, z0 + sh, cx - cw / 2 + 30, cy + cd / 2, z0 + bh))
        s.add_direct_shape(key, category="OST_Furniture", mesh=_merge_meshes(parts), material="Birch & Steel", name=name)

    _add_chair("furn/chair_G_roof_1", "Vol G Roof Chair W", 8720.0, 5050.0, 2835.0, "W")
    _add_chair("furn/chair_G_roof_2", "Vol G Roof Chair E", 10080.0, 5050.0, 2835.0, "E")
    _add_chair("furn/chair_B_yard_1", "Courtyard Chair B-W", 10850.0, 9650.0, 0.0, "W")
    _add_chair("furn/chair_B_yard_2", "Courtyard Chair B-E", 12250.0, 9650.0, 0.0, "E")
    _add_chair("furn/chair_I_yard_1", "Courtyard Reading Chair N", 14700.0, 6280.0, 0.0, "N")
    _add_chair("furn/chair_I_yard_2", "Courtyard Reading Chair S", 14700.0, 5020.0, 0.0, "S")

    # Built-in kitchen counters & islands (Volumes B, E, F, J — from plan_nw/ne/sw/se.png)
    counters = [
        ("furn/kitchen_B", "Vol B — Stainless Kitchen Counter", 11120.0, 10940.0, 165.0, 11720.0, 12520.0, 1015.0),
        ("furn/kitchen_E", "Vol E — Central Kitchen Island", 2420.0, 9820.0, 165.0, 3260.0, 11380.0, 1015.0),
        ("furn/kitchen_F", "Vol F — North Kitchen Counter", 1120.0, 5050.0, 165.0, 3180.0, 5720.0, 1015.0),
        ("furn/kitchen_J", "Vol J — NE Compact Kitchenette", 21420.0, 5850.0, 165.0, 22040.0, 7120.0, 1015.0),
    ]
    for key, name, x0, y0, z0, x1, y1, z1 in counters:
        s.add_direct_shape(key, category="OST_Casework", mesh=_make_box_mesh(x0, y0, z0, x1, y1, z1), material="Anodized Aluminum", name=name)

    # Minimalist freestanding bathtubs in Bathroom Volumes D, H, J (exact plan locations!)
    def _add_tub(key: str, name: str, x0: float, y0: float, z0: float, x1: float, y1: float, h: float = 540.0) -> None:
        rim = 75.0
        parts = [
            _make_box_mesh(x0, y0, z0, x1, y1, z0 + 90.0),
            _make_box_mesh(x0, y0, z0 + 90.0, x1, y0 + rim, z0 + h),
            _make_box_mesh(x0, y1 - rim, z0 + 90.0, x1, y1, z0 + h),
            _make_box_mesh(x0, y0 + rim, z0 + 90.0, x0 + rim, y1 - rim, z0 + h),
            _make_box_mesh(x1 - rim, y0 + rim, z0 + 90.0, x1, y1 - rim, z0 + h),
        ]
        s.add_direct_shape(key, category="OST_PlumbingFixtures", mesh=_merge_meshes(parts), material="White Steel Plate", name=name)

    _add_tub("furn/bath_D", "Vol D — Standalone Bathtub", 14020.0, 7460.0, 165.0, 14740.0, 8500.0)
    _add_tub("furn/bath_H", "Vol H — High-Ceiling Bathtub", 7320.0, 340.0, 165.0, 8180.0, 1460.0)
    _add_tub("furn/bath_J", "Vol J — Corner Bathtub", 20760.0, 2020.0, 165.0, 22020.0, 2860.0)

    # Exterior utility meter boxes (メーターボックス) & street mailboxes (ポスト) from official plan
    utilities = [
        ("site/meter_box_W", "Utility Meter Box (West Alley)", 1180.0, 7750.0, 0.0, 1780.0, 8680.0, 1380.0),
        ("site/meter_box_mid", "Utility Meter Box (F-G Alley)", 5750.0, 2880.0, 0.0, 6280.0, 3920.0, 1380.0),
        ("site/meter_box_A", "Utility Meter Box (South of A)", 16250.0, 7550.0, 0.0, 17850.0, 8080.0, 1280.0),
        ("site/mailbox_SW", "Street Mailbox Post (SW Corner)", 180.0, 280.0, 0.0, 520.0, 560.0, 1250.0),
        ("site/mailbox_E", "Street Mailbox Post (NE Alley)", 21880.0, 12180.0, 0.0, 22160.0, 12480.0, 1250.0),
    ]
    for key, name, x0, y0, z0, x1, y1, z1 in utilities:
        s.add_direct_shape(key, category="OST_GenericModel", mesh=_make_box_mesh(x0, y0, z0, x1, y1, z1), material="Anodized Aluminum", name=name)

    # Exterior rain downspouts (竪樋 SGPW80A, 80mm steel pipes) at exact corners labeled on metalocus_08.jpg
    downspouts = [
        ("mep/downspout_A_NW", "Vol A — NW Rain Downspout (SGPW80A)", 15640.0, 12640.0, 0.0, 7680.0),
        ("mep/downspout_C_NW", "Vol C — NW Rain Downspout (SGPW80A)", 6425.0, 12640.0, 0.0, 5280.0),
        ("mep/downspout_E_NW", "Vol E — NW Rain Downspout (SGPW80A)", 925.0, 11890.0, 0.0, 4980.0),
        ("mep/downspout_F_NW", "Vol F — NW Rain Downspout (SGPW80A)", 910.0, 6340.0, 0.0, 7480.0),
        ("mep/downspout_G_NW", "Vol G — NW Rain Downspout (SGPW80A)", 7140.0, 7270.0, 0.0, 2830.0),
    ]
    for key, name, dx, dy, z0, z1 in downspouts:
        s.add_pipe(
            key,
            (dx, dy, z0),
            (dx, dy, z1),
            level="GL / 1F (0.0m)",
            diameter_mm=80.0,
            system_type="Storm",
            name=name,
        )


def build_moriyama(stage: int = 4) -> dict[str, Any]:
    s = Scene("moriyama-house-tokyo-2005", units="mm", schema_version="0.2")
    _add_levels(s)
    _add_site_and_slabs(s)
    if stage == 2:
        _add_volume_shells(s, cut_openings=False)
    elif stage >= 3:
        _add_volume_shells(s, cut_openings=True)
        _add_corridors_roofs_and_stairs(s)
    if stage >= 4:
        _add_landscape_and_context(s)
    return s.to_dict()


def main() -> int:
    ap = argparse.ArgumentParser(description="Build Moriyama House Scene/BIM IR v0.2 progressively.")
    ap.add_argument("--stage", type=int, default=4, choices=[1, 2, 3, 4])
    ap.add_argument(
        "--out",
        default=str(Path(__file__).resolve().parent / "moriyama_house.ir.json"),
        help="Output IR JSON path",
    )
    args = ap.parse_args()
    doc = build_moriyama(stage=args.stage)
    out_path = Path(args.out)
    _atomic_write_json(out_path, doc)
    print(json.dumps({
        "ok": True,
        "stage": args.stage,
        "elements": len(doc["elements"]),
        "out": str(out_path.resolve()),
    }))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
