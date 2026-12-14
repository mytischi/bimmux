"""Parametric pavilion generator driven by a JSON params file (for bimpipe-ui Ephemeral Micro-UI).

Usage:
  python ui/examples/pavilion_gen.py --params params.json | bimpipe plan -
"""

from __future__ import annotations

import argparse
import json
import math
import sys
from pathlib import Path

_PY_ADAPTER = Path(__file__).resolve().parents[2] / "adapters" / "py"
if str(_PY_ADAPTER) not in sys.path:
    sys.path.insert(0, str(_PY_ADAPTER))

from bimpipe_py import Scene, box_mesh, rect_loop


def generate(params: dict) -> Scene:
    span_x = float(params.get("span_x", 8000))
    span_y = float(params.get("span_y", 6000))
    height = float(params.get("height", 3600))
    wave_amp = float(params.get("canopy_wave", 450))
    inset = float(params.get("col_inset", 400))
    ox = float(params.get("offset_x", 0))
    oy = float(params.get("offset_y", 22000))
    level = str(params.get("level", "Level 1"))

    s = Scene("ui:ephemeral-pavilion", units="mm")
    s.add_floor("ui/pavilion/slab", rect_loop(ox, oy, span_x, span_y, z=0.0), level=level)
    s.add_wall("ui/pavilion/wall/south", (ox, oy, 0), (ox + span_x, oy, 0), level=level, height=height)
    s.add_wall("ui/pavilion/wall/north", (ox, oy + span_y, 0), (ox + span_x, oy + span_y, 0), level=level, height=height)

    corners = [
        ("sw", ox + inset, oy + inset),
        ("se", ox + span_x - inset, oy + inset),
        ("nw", ox + inset, oy + span_y - inset),
        ("ne", ox + span_x - inset, oy + span_y - inset),
    ]
    for tag, cx, cy in corners:
        s.add_column(f"ui/pavilion/col/{tag}", (cx, cy, 0), level=level, height=height)

    s.add_beam("ui/pavilion/beam/west", (ox + inset, oy + inset, height), (ox + inset, oy + span_y - inset, height), level=level)
    s.add_beam("ui/pavilion/beam/east", (ox + span_x - inset, oy + inset, height), (ox + span_x - inset, oy + span_y - inset, height), level=level)

    nx, ny = 8, 6
    verts, faces = [], []
    for dz in (0.0, 180.0):
        for iy in range(ny + 1):
            v = iy / ny
            for ix in range(nx + 1):
                u = ix / nx
                px = ox - 450 + u * (span_x + 900)
                py = oy - 450 + v * (span_y + 900)
                wave = wave_amp * math.sin(u * math.pi) * math.cos((v - 0.5) * math.pi)
                pz = height + 100.0 + wave + dz
                verts.append([round(px, 2), round(py, 2), round(pz, 2)])
    stride = (nx + 1) * (ny + 1)
    for iy in range(ny):
        for ix in range(nx):
            i0 = iy * (nx + 1) + ix
            i1, i2, i3 = i0 + 1, i0 + (nx + 1) + 1, i0 + (nx + 1)
            faces.extend([[i0, i2, i1], [i0, i3, i2]])
            t0, t1, t2, t3 = i0 + stride, i1 + stride, i2 + stride, i3 + stride
            faces.extend([[t0, t1, t2], [t0, t2, t3]])

    s.add_direct_shape("ui/pavilion/canopy", category="OST_Roofs", mesh={"vertices": verts, "faces": faces})
    s.add_direct_shape(
        "ui/pavilion/bench",
        category="OST_GenericModel",
        mesh=box_mesh((ox + span_x * 0.3, oy + span_y * 0.35, 0), (span_x * 0.4, span_y * 0.3, 480)),
    )
    return s


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--params", required=True)
    args = ap.parse_args()
    params = json.loads(Path(args.params).read_text(encoding="utf-8"))
    generate(params).emit()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
