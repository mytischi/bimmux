"""Pure-Python 2D/3D spatial geometry, OBB/SAT clash math, and loop validation for bimmux_py."""

from __future__ import annotations

import math
from typing import Any, Sequence

from ._scene_defaults import (
    GuardrailFinding,
    _LINEAR_MEP_KINDS,
    _LOOP_GAP_TOL_M,
    _MEP_KINDS,
    _MEP_NODE_CONNECT_TOL_M,
    _MIN_SEGMENT_M,
    _SLOPPY_LOOP_MAX_GAP_M,
)


def _parse_mep_connectors_m(
    el: dict[str, Any], scale: float
) -> list[tuple[tuple[float, float, float], str | None]]:
    raw_conns = el.get("connectors")
    if not isinstance(raw_conns, list):
        return []
    out: list[tuple[tuple[float, float, float], str | None]] = []
    for c in raw_conns:
        if not isinstance(c, dict):
            continue
        pt = _pt3_m(c.get("point"), scale)
        if pt is None:
            continue
        cto_raw = c.get("connected_to")
        cto = str(cto_raw).strip() if cto_raw else None
        out.append((pt, cto))
    return out


def _dist2(a: tuple[float, float], b: tuple[float, float]) -> float:
    return math.hypot(a[0] - b[0], a[1] - b[1])


def _dist3(a: tuple[float, float, float], b: tuple[float, float, float]) -> float:
    return math.sqrt((a[0] - b[0]) ** 2 + (a[1] - b[1]) ** 2 + (a[2] - b[2]) ** 2)


def _pt3_m(p: Any, scale: float) -> tuple[float, float, float] | None:
    if not isinstance(p, (list, tuple)) or len(p) < 2:
        return None
    try:
        x = float(p[0]) * scale
        y = float(p[1]) * scale
        z = float(p[2]) * scale if len(p) >= 3 else 0.0
    except (TypeError, ValueError):
        return None
    if not (math.isfinite(x) and math.isfinite(y) and math.isfinite(z)):
        return None
    return (x, y, z)


def _curve_endpoints_m(
    curve: Any, scale: float
) -> tuple[tuple[float, float, float], tuple[float, float, float]] | None:
    if not isinstance(curve, dict):
        return None
    ct = str(curve.get("type") or "").lower()
    if ct in ("line", "arc"):
        s = _pt3_m(curve.get("start"), scale)
        e = _pt3_m(curve.get("end"), scale)
        return (s, e) if (s is not None and e is not None) else None
    if ct == "nurbs":
        cps = curve.get("control_points") or []
        if len(cps) >= 2:
            s = _pt3_m(cps[0], scale)
            e = _pt3_m(cps[-1], scale)
            return (s, e) if (s is not None and e is not None) else None
    return None


def _curve_sample_pts_m(curve: Any, scale: float) -> list[tuple[float, float, float]]:
    if not isinstance(curve, dict):
        return []
    ct = str(curve.get("type") or "").lower()
    if ct == "line":
        s = _pt3_m(curve.get("start"), scale)
        e = _pt3_m(curve.get("end"), scale)
        return [s, e] if (s is not None and e is not None) else []
    if ct == "arc":
        s = _pt3_m(curve.get("start"), scale)
        m = _pt3_m(curve.get("mid"), scale)
        e = _pt3_m(curve.get("end"), scale)
        if s is not None and m is not None and e is not None:
            return [s, m, e]
        return [p for p in (s, e) if p is not None]
    if ct == "nurbs":
        out: list[tuple[float, float, float]] = []
        for cp in curve.get("control_points") or []:
            p = _pt3_m(cp, scale)
            if p is not None:
                out.append(p)
        return out
    return []


def _curve_min_len_m(curve: Any, scale: float) -> float | None:
    if not isinstance(curve, dict):
        return None
    ct = str(curve.get("type") or "").lower()
    if ct == "line":
        eps = _curve_endpoints_m(curve, scale)
        return _dist3(eps[0], eps[1]) if eps else None
    if ct == "arc":
        pts = _curve_sample_pts_m(curve, scale)
        if len(pts) == 3:
            return min(_dist3(pts[0], pts[1]), _dist3(pts[1], pts[2]), _dist3(pts[0], pts[2]))
        if len(pts) == 2:
            return _dist3(pts[0], pts[1])
        return None
    if ct == "nurbs":
        pts = _curve_sample_pts_m(curve, scale)
        if len(pts) >= 2:
            total = sum(_dist3(pts[i], pts[i + 1]) for i in range(len(pts) - 1))
            return total
    return None


def _poly_area_3d(pts: Sequence[tuple[float, float, float]]) -> float:
    n = len(pts)
    if n < 3:
        return 0.0
    p0x, p0y, p0z = pts[0]
    cx = cy = cz = 0.0
    for i in range(1, n - 1):
        ax, ay, az = pts[i][0] - p0x, pts[i][1] - p0y, pts[i][2] - p0z
        bx, by, bz = pts[i + 1][0] - p0x, pts[i + 1][1] - p0y, pts[i + 1][2] - p0z
        cx += ay * bz - az * by
        cy += az * bx - ax * bz
        cz += ax * by - ay * bx
    return 0.5 * math.sqrt(cx * cx + cy * cy + cz * cz)


def _obb_from_segment(
    p0: tuple[float, float], p1: tuple[float, float], width: float
) -> tuple[tuple[float, float], tuple[float, float], tuple[float, float], tuple[float, float]]:
    dx = p1[0] - p0[0]
    dy = p1[1] - p0[1]
    length = math.hypot(dx, dy)
    hw = width * 0.5
    if length < 1e-9:
        return (
            (p0[0] - hw, p0[1] - hw),
            (p0[0] + hw, p0[1] - hw),
            (p0[0] + hw, p0[1] + hw),
            (p0[0] - hw, p0[1] + hw),
        )
    nx = -dy / length * hw
    ny = dx / length * hw
    return (
        (p0[0] - nx, p0[1] - ny),
        (p1[0] - nx, p1[1] - ny),
        (p1[0] + nx, p1[1] + ny),
        (p0[0] + nx, p0[1] + ny),
    )


def _obb_from_center(
    cx: float, cy: float, width: float, depth: float, rot_deg: float = 0.0
) -> tuple[tuple[float, float], tuple[float, float], tuple[float, float], tuple[float, float]]:
    hw = width * 0.5
    hd = depth * 0.5
    if abs(rot_deg) < 1e-6:
        return (
            (cx - hw, cy - hd),
            (cx + hw, cy - hd),
            (cx + hw, cy + hd),
            (cx - hw, cy + hd),
        )
    rad = math.radians(rot_deg)
    cr = math.cos(rad)
    sr = math.sin(rad)
    return (
        (cx + (-hw) * cr - (-hd) * sr, cy + (-hw) * sr + (-hd) * cr),
        (cx + hw * cr - (-hd) * sr, cy + hw * sr + (-hd) * cr),
        (cx + hw * cr - hd * sr, cy + hw * sr + hd * cr),
        (cx + (-hw) * cr - hd * sr, cy + (-hw) * sr + hd * cr),
    )


def _obb_from_aabb_xy(
    x0: float, y0: float, x1: float, y1: float
) -> tuple[tuple[float, float], tuple[float, float], tuple[float, float], tuple[float, float]]:
    return ((x0, y0), (x1, y0), (x1, y1), (x0, y1))


def _sat_obb_penetration(
    obb_a: Sequence[tuple[float, float]], obb_b: Sequence[tuple[float, float]]
) -> float:
    min_ov = float("inf")
    axes = (
        (obb_a[1][0] - obb_a[0][0], obb_a[1][1] - obb_a[0][1]),
        (obb_a[3][0] - obb_a[0][0], obb_a[3][1] - obb_a[0][1]),
        (obb_b[1][0] - obb_b[0][0], obb_b[1][1] - obb_b[0][1]),
        (obb_b[3][0] - obb_b[0][0], obb_b[3][1] - obb_b[0][1]),
    )
    for ax, ay in axes:
        length = math.hypot(ax, ay)
        if length < 1e-12:
            continue
        ux = ax / length
        uy = ay / length
        pa0 = obb_a[0][0] * ux + obb_a[0][1] * uy
        pa1 = obb_a[1][0] * ux + obb_a[1][1] * uy
        pa2 = obb_a[2][0] * ux + obb_a[2][1] * uy
        pa3 = obb_a[3][0] * ux + obb_a[3][1] * uy
        min_a = min(pa0, pa1, pa2, pa3)
        max_a = max(pa0, pa1, pa2, pa3)

        pb0 = obb_b[0][0] * ux + obb_b[0][1] * uy
        pb1 = obb_b[1][0] * ux + obb_b[1][1] * uy
        pb2 = obb_b[2][0] * ux + obb_b[2][1] * uy
        pb3 = obb_b[3][0] * ux + obb_b[3][1] * uy
        min_b = min(pb0, pb1, pb2, pb3)
        max_b = max(pb0, pb1, pb2, pb3)

        ov = min(max_a, max_b) - max(min_a, min_b)
        if ov <= 1e-6:
            return 0.0
        if ov < min_ov:
            min_ov = ov
    return 0.0 if min_ov == float("inf") else min_ov


def _poly_area_2d(pts: Sequence[tuple[float, float]]) -> float:
    n = len(pts)
    if n < 3:
        return 0.0
    acc = 0.0
    for i in range(n):
        x0, y0 = pts[i]
        x1, y1 = pts[(i + 1) % n]
        acc += x0 * y1 - x1 * y0
    return abs(acc) * 0.5


def _clip_convex_poly_2d(
    subject: Sequence[tuple[float, float]], clip: Sequence[tuple[float, float]]
) -> list[tuple[float, float]]:
    output = list(subject)
    n_clip = len(clip)
    for i in range(n_clip):
        if not output:
            return []
        ax, ay = clip[i]
        bx, by = clip[(i + 1) % n_clip]
        ex, ey = bx - ax, by - ay
        inp = output
        output = []
        sx, sy = inp[-1]
        s_side = ex * (sy - ay) - ey * (sx - ax)
        s_in = s_side >= -1e-12
        for px, py in inp:
            p_side = ex * (py - ay) - ey * (px - ax)
            p_in = p_side >= -1e-12
            if p_in:
                if not s_in:
                    dx, dy = px - sx, py - sy
                    denom = ex * dy - ey * dx
                    if abs(denom) > 1e-12:
                        t = max(0.0, min(1.0, -s_side / denom))
                        output.append((sx + t * dx, sy + t * dy))
                output.append((px, py))
            elif s_in:
                dx, dy = px - sx, py - sy
                denom = ex * dy - ey * dx
                if abs(denom) > 1e-12:
                    t = max(0.0, min(1.0, -s_side / denom))
                    output.append((sx + t * dx, sy + t * dy))
            sx, sy, s_side, s_in = px, py, p_side, p_in
    return output


def _point_in_poly_2d(px: float, py: float, poly: Sequence[tuple[float, float]]) -> bool:
    n = len(poly)
    if n < 3:
        return False
    inside = False
    x1, y1 = poly[-1]
    for x2, y2 in poly:
        if (y1 > py) != (y2 > py):
            x_int = x1 + (py - y1) * (x2 - x1) / (y2 - y1)
            if px < x_int:
                inside = not inside
        x1, y1 = x2, y2
    return inside


def _segments_intersect_2d(
    a0: tuple[float, float],
    a1: tuple[float, float],
    b0: tuple[float, float],
    b1: tuple[float, float],
) -> tuple[bool, float, float]:
    rx, ry = a1[0] - a0[0], a1[1] - a0[1]
    sx, sy = b1[0] - b0[0], b1[1] - b0[1]
    denom = rx * sy - ry * sx
    if abs(denom) < 1e-12:
        return (False, 0.0, 0.0)
    qx, qy = b0[0] - a0[0], b0[1] - a0[1]
    t = (qx * sy - qy * sx) / denom
    u = (qx * ry - qy * rx) / denom
    if -1e-9 <= t <= 1.0 + 1e-9 and -1e-9 <= u <= 1.0 + 1e-9:
        return (True, max(0.0, min(1.0, t)), max(0.0, min(1.0, u)))
    return (False, t, u)


def _point_to_segment_2d(
    p: tuple[float, float], a: tuple[float, float], b: tuple[float, float]
) -> tuple[float, float]:
    abx, aby = b[0] - a[0], b[1] - a[1]
    l2 = abx * abx + aby * aby
    if l2 < 1e-12:
        return (_dist2(p, a), 0.0)
    t = max(0.0, min(1.0, ((p[0] - a[0]) * abx + (p[1] - a[1]) * aby) / l2))
    proj_x = a[0] + t * abx
    proj_y = a[1] + t * aby
    return (math.hypot(p[0] - proj_x, p[1] - proj_y), t)


def _point_to_segment_3d(
    p: tuple[float, float, float],
    a: tuple[float, float, float],
    b: tuple[float, float, float],
) -> tuple[float, float, tuple[float, float, float]]:
    abx, aby, abz = b[0] - a[0], b[1] - a[1], b[2] - a[2]
    l2 = abx * abx + aby * aby + abz * abz
    if l2 < 1e-12:
        return (_dist3(p, a), 0.0, a)
    t = max(
        0.0,
        min(
            1.0,
            ((p[0] - a[0]) * abx + (p[1] - a[1]) * aby + (p[2] - a[2]) * abz) / l2,
        ),
    )
    proj = (a[0] + t * abx, a[1] + t * aby, a[2] + t * abz)
    return (_dist3(p, proj), t, proj)


def _unit_vec3(
    a: tuple[float, float, float], b: tuple[float, float, float]
) -> tuple[float, float, float] | None:
    dx, dy, dz = b[0] - a[0], b[1] - a[1], b[2] - a[2]
    length = math.sqrt(dx * dx + dy * dy + dz * dz)
    if length < 1e-12:
        return None
    return (dx / length, dy / length, dz / length)


def _dist_point_to_obb_3d(
    p: tuple[float, float, float],
    obb_xy: Sequence[tuple[float, float]],
    z0: float,
    z1: float,
) -> float:
    px, py, pz = p
    if _point_in_poly_2d(px, py, obb_xy):
        d_xy = 0.0
    else:
        n_verts = len(obb_xy)
        d_xy = min(
            _point_to_segment_2d((px, py), obb_xy[i], obb_xy[(i + 1) % n_verts])[0]
            for i in range(n_verts)
        )
    if z0 <= pz <= z1:
        d_z = 0.0
    else:
        d_z = min(abs(pz - z0), abs(pz - z1))
    return math.hypot(d_xy, d_z)


def _signed_dist_to_line_2d(
    p: tuple[float, float], a: tuple[float, float], b: tuple[float, float]
) -> float:
    dx, dy = b[0] - a[0], b[1] - a[1]
    length = math.hypot(dx, dy)
    if length < 1e-12:
        return 0.0
    # Left normal (-dy, dx) / length
    return ((p[0] - a[0]) * (-dy) + (p[1] - a[1]) * dx) / length


def _angle_between_segments_deg(
    a0: tuple[float, float],
    a1: tuple[float, float],
    b0: tuple[float, float],
    b1: tuple[float, float],
) -> float:
    dax, day = a1[0] - a0[0], a1[1] - a0[1]
    dbx, dby = b1[0] - b0[0], b1[1] - b0[1]
    la = math.hypot(dax, day)
    lb = math.hypot(dbx, dby)
    if la < 1e-12 or lb < 1e-12:
        return 0.0
    cos_ang = abs(dax * dbx + day * dby) / (la * lb)
    cos_ang = min(1.0, max(0.0, cos_ang))
    return math.degrees(math.acos(cos_ang))


class _IndexedElem:
    """Lightweight meter-space solid proxy stored in the 2D spatial hash grid."""

    __slots__ = (
        "sync_key",
        "kind",
        "host_sync_key",
        "aabb",
        "z0",
        "z1",
        "thickness",
        "seg",
        "seg3d",
        "obb",
        "poly",
        "holes",
        "center_xy",
        "connectors",
        "cells",
        "is_large",
    )

    def __init__(
        self,
        sync_key: str,
        kind: str,
        host_sync_key: str | None,
        aabb: tuple[float, float, float, float, float, float],
        thickness: float,
        seg: tuple[tuple[float, float], tuple[float, float]] | None = None,
        seg3d: tuple[tuple[float, float, float], tuple[float, float, float]] | None = None,
        obb: tuple[tuple[float, float], tuple[float, float], tuple[float, float], tuple[float, float]] | None = None,
        poly: list[tuple[float, float]] | None = None,
        holes: list[list[tuple[float, float]]] | None = None,
        center_xy: tuple[float, float] | None = None,
        connectors: list[tuple[tuple[float, float, float], str | None]] | None = None,
    ) -> None:
        self.sync_key = sync_key
        self.kind = kind
        self.host_sync_key = host_sync_key
        self.aabb = aabb
        self.z0 = aabb[2]
        self.z1 = aabb[5]
        self.thickness = thickness
        self.seg = seg
        self.seg3d = seg3d
        self.obb = obb
        self.poly = poly
        self.holes = holes if holes is not None else []
        self.center_xy = (
            center_xy
            if center_xy is not None
            else ((aabb[0] + aabb[3]) * 0.5, (aabb[1] + aabb[4]) * 0.5)
        )
        self.connectors: list[tuple[tuple[float, float, float], str | None]] = (
            connectors if connectors is not None else []
        )
        self.cells: list[tuple[int, int]] = []
        self.is_large: bool = False


def _point_in_slab_2d(
    px: float,
    py: float,
    outer: Sequence[tuple[float, float]],
    holes: Sequence[Sequence[tuple[float, float]]],
) -> bool:
    if not _point_in_poly_2d(px, py, outer):
        return False
    for h in holes:
        if _point_in_poly_2d(px, py, h):
            return False
    return True


def _poly_edges_intersect(
    poly_a: Sequence[tuple[float, float]], poly_b: Sequence[tuple[float, float]]
) -> bool:
    na = len(poly_a)
    nb = len(poly_b)
    for i in range(na):
        a0 = poly_a[i]
        a1 = poly_a[(i + 1) % na]
        for j in range(nb):
            b0 = poly_b[j]
            b1 = poly_b[(j + 1) % nb]
            hit, _, _ = _segments_intersect_2d(a0, a1, b0, b1)
            if hit:
                return True
    return False


def _slab_vs_convex_overlap_m(slab: _IndexedElem, other: _IndexedElem) -> float:
    ax0, ay0, _, ax1, ay1, _ = slab.aabb
    bx0, by0, _, bx1, by1, _ = other.aabb
    ix = min(ax1, bx1) - max(ax0, bx0)
    iy = min(ay1, by1) - max(ay0, by0)
    if ix <= 1e-6 or iy <= 1e-6:
        return 0.0
    outer = slab.poly
    if not outer or len(outer) < 3:
        return min(ix, iy)
    quad = other.obb if other.obb is not None else _obb_from_aabb_xy(bx0, by0, bx1, by1)

    # Reject if completely inside one slab opening/hole
    for hole in slab.holes:
        if len(hole) >= 3 and all(_point_in_poly_2d(vx, vy, hole) for vx, vy in quad):
            if not _poly_edges_intersect(quad, hole):
                return 0.0

    # Check if any quad vertex or centroid lies in solid slab material
    cx = sum(v[0] for v in quad) * 0.25
    cy = sum(v[1] for v in quad) * 0.25
    if _point_in_slab_2d(cx, cy, outer, slab.holes):
        return min(ix, iy)
    for vx, vy in quad:
        if _point_in_slab_2d(vx, vy, outer, slab.holes):
            return min(ix, iy)

    # Check if any outer slab vertex lies inside quad (or edges intersect)
    for vx, vy in outer:
        if _point_in_poly_2d(vx, vy, quad):
            return min(ix, iy)
    if _poly_edges_intersect(quad, outer):
        return min(ix, iy)
    for hole in slab.holes:
        if len(hole) >= 3 and _poly_edges_intersect(quad, hole):
            return min(ix, iy)
    return 0.0


def _xy_penetration_m(a: _IndexedElem, b: _IndexedElem) -> float:
    if a.obb is not None and b.obb is not None:
        return _sat_obb_penetration(a.obb, b.obb)
    if a.poly is not None and b.poly is None:
        return _slab_vs_convex_overlap_m(a, b)
    if b.poly is not None and a.poly is None:
        return _slab_vs_convex_overlap_m(b, a)
    ix = min(a.aabb[3], b.aabb[3]) - max(a.aabb[0], b.aabb[0])
    iy = min(a.aabb[4], b.aabb[4]) - max(a.aabb[1], b.aabb[1])
    if ix <= 1e-6 or iy <= 1e-6:
        return 0.0
    if a.poly is not None and b.poly is not None:
        # Both are slabs: verify polygons actually overlap (not concave notches)
        if any(_point_in_slab_2d(vx, vy, b.poly, b.holes) for vx, vy in a.poly):
            return min(ix, iy)
        if any(_point_in_slab_2d(vx, vy, a.poly, a.holes) for vx, vy in b.poly):
            return min(ix, iy)
        if _poly_edges_intersect(a.poly, b.poly):
            return min(ix, iy)
        return 0.0
    return min(ix, iy)


def _compute_3d_iou(a: _IndexedElem, b: _IndexedElem, z_ov: float) -> float:
    if z_ov <= 0.0:
        return 0.0
    za = max(0.0, a.z1 - a.z0)
    zb = max(0.0, b.z1 - b.z0)
    if a.obb is not None and b.obb is not None:
        inter_poly = _clip_convex_poly_2d(a.obb, b.obb)
        inter_area = _poly_area_2d(inter_poly)
        if inter_area <= 1e-9:
            return 0.0
        vol_a = _poly_area_2d(a.obb) * za
        vol_b = _poly_area_2d(b.obb) * zb
        inter_vol = inter_area * z_ov
        union_vol = vol_a + vol_b - inter_vol
        return inter_vol / union_vol if union_vol > 1e-9 else 0.0
    ix = max(0.0, min(a.aabb[3], b.aabb[3]) - max(a.aabb[0], b.aabb[0]))
    iy = max(0.0, min(a.aabb[4], b.aabb[4]) - max(a.aabb[1], b.aabb[1]))
    inter_vol = ix * iy * z_ov
    vol_a = max(0.0, a.aabb[3] - a.aabb[0]) * max(0.0, a.aabb[4] - a.aabb[1]) * za
    vol_b = max(0.0, b.aabb[3] - b.aabb[0]) * max(0.0, b.aabb[4] - b.aabb[1]) * zb
    union_vol = vol_a + vol_b - inter_vol
    return inter_vol / union_vol if union_vol > 1e-9 else 0.0


def _is_wall_t_junction(stem: _IndexedElem, main: _IndexedElem) -> bool:
    assert stem.seg is not None and main.seg is not None
    s0, s1 = stem.seg
    m0, m1 = main.seg
    tol = main.thickness * 0.65 + 0.025
    far_limit = main.thickness * 0.5 + 0.025
    for p, q in ((s0, s1), (s1, s0)):
        d_perp, _ = _point_to_segment_2d(p, m0, m1)
        if d_perp <= tol:
            sd_p = _signed_dist_to_line_2d(p, m0, m1)
            sd_q = _signed_dist_to_line_2d(q, m0, m1)
            if abs(sd_q) <= main.thickness * 0.5:
                continue
            if sd_p * sd_q < 0.0 and abs(sd_p) > far_limit:
                continue
            return True
    return False


def _is_structural_joint_exclusion(a: _IndexedElem, b: _IndexedElem) -> bool:
    # 3 & 4. Wall-Wall L-Corner and T-Junction
    if a.kind == "wall" and b.kind == "wall" and a.seg is not None and b.seg is not None:
        a0, a1 = a.seg
        b0, b1 = b.seg
        ang = _angle_between_segments_deg(a0, a1, b0, b1)
        if ang > 10.0:
            # 3. Wall-Wall L-Corner
            l_tol = max(a.thickness, b.thickness) * 0.75 + 0.05
            min_ep = min(_dist2(a0, b0), _dist2(a0, b1), _dist2(a1, b0), _dist2(a1, b1))
            if min_ep <= l_tol:
                hit, ta, tb = _segments_intersect_2d(a0, a1, b0, b1)
                if not (hit and 0.25 <= ta <= 0.75 and 0.25 <= tb <= 0.75):
                    return True
            # 4. Wall-Wall T-Junction
            if _is_wall_t_junction(a, b) or _is_wall_t_junction(b, a):
                return True
        return False

    # 5. Beam-Column / Beam-Wall End Bearing
    if a.kind == "beam" and b.kind in ("column", "wall"):
        beam, support = a, b
    elif b.kind == "beam" and a.kind in ("column", "wall"):
        beam, support = b, a
    else:
        return False

    if beam.seg is None:
        return False
    b0, b1 = beam.seg
    tol = max(beam.thickness, support.thickness) * 0.65 + 0.05

    if support.kind == "column":
        _, t_col = _point_to_segment_2d(support.center_xy, b0, b1)
        if 0.25 <= t_col <= 0.75:
            return False
        return _dist2(b0, support.center_xy) <= tol or _dist2(b1, support.center_xy) <= tol

    if support.kind == "wall" and support.seg is not None:
        w0, w1 = support.seg
        b_mid = ((b0[0] + b1[0]) * 0.5, (b0[1] + b1[1]) * 0.5)
        d_mid, _ = _point_to_segment_2d(b_mid, w0, w1)
        if d_mid <= (beam.thickness + support.thickness) * 0.5:
            return False
        hit, t_beam, _ = _segments_intersect_2d(b0, b1, w0, w1)
        if hit and 0.25 <= t_beam <= 0.75:
            return False
        far_limit = support.thickness * 0.5 + 0.05
        for p, q in ((b0, b1), (b1, b0)):
            d_p, _ = _point_to_segment_2d(p, w0, w1)
            if d_p <= tol:
                sd_p = _signed_dist_to_line_2d(p, w0, w1)
                sd_q = _signed_dist_to_line_2d(q, w0, w1)
                if sd_p * sd_q < 0.0 and abs(sd_p) > far_limit:
                    continue
                return True
    return False


def _is_mep_joint_exclusion(a: _IndexedElem, b: _IndexedElem) -> bool:
    """Smart MEP topological joint exclusions (only between two MEP primitives)."""
    if a.kind not in _MEP_KINDS or b.kind not in _MEP_KINDS:
        return False

    # 1. Explicit connectors[*].connected_to match
    if any(cto == b.sync_key for _, cto in a.connectors) or any(
        cto == a.sync_key for _, cto in b.connectors
    ):
        return True

    # 2. Linear MEP-to-MEP node connection (elbow / continuation / tee branch)
    if (
        a.kind in _LINEAR_MEP_KINDS
        and b.kind in _LINEAR_MEP_KINDS
        and a.seg3d is not None
        and b.seg3d is not None
    ):
        a0, a1 = a.seg3d
        b0, b1 = b.seg3d
        tol = max(a.thickness, b.thickness) * 0.65 + _MEP_NODE_CONNECT_TOL_M

        # 2a. End-to-end elbow or continuation (reject collinear fold-back overlap)
        for pa, qa in ((a0, a1), (a1, a0)):
            for pb, qb in ((b0, b1), (b1, b0)):
                if _dist3(pa, pb) <= tol:
                    va = _unit_vec3(pa, qa)
                    vb = _unit_vec3(pb, qb)
                    if va is None or vb is None:
                        return True
                    dot_out = va[0] * vb[0] + va[1] * vb[1] + va[2] * vb[2]
                    if dot_out <= 0.85:
                        return True

        # 2b. End-to-midspan tee / wye branch (reject mid-span crossing and collinear overlap)
        for stem, main in ((a, b), (b, a)):
            assert stem.seg3d is not None and main.seg3d is not None
            s0, s1 = stem.seg3d
            m0, m1 = main.seg3d
            far_limit = main.thickness * 0.5 + 0.025
            for p, q in ((s0, s1), (s1, s0)):
                d_p, _, proj_p = _point_to_segment_3d(p, m0, m1)
                if d_p <= tol:
                    d_q, _, proj_q = _point_to_segment_3d(q, m0, m1)
                    if d_q <= max(stem.thickness, main.thickness) * 0.5:
                        continue
                    vp = (p[0] - proj_p[0], p[1] - proj_p[1], p[2] - proj_p[2])
                    vq = (q[0] - proj_q[0], q[1] - proj_q[1], q[2] - proj_q[2])
                    dot_pq = vp[0] * vq[0] + vp[1] * vq[1] + vp[2] * vq[2]
                    if dot_pq < 0.0 and d_p > far_limit:
                        continue
                    return True
        return False

    # 3. Linear MEP endpoint terminating on/inside mep_equipment nozzle or footprint
    if a.kind in _LINEAR_MEP_KINDS and b.kind == "mep_equipment":
        lin, equip = a, b
    elif b.kind in _LINEAR_MEP_KINDS and a.kind == "mep_equipment":
        lin, equip = b, a
    else:
        return False

    if lin.seg3d is None:
        return False
    p0, p1 = lin.seg3d
    tol = lin.thickness * 0.65 + _MEP_NODE_CONNECT_TOL_M

    for cpt, _ in equip.connectors:
        if _dist3(p0, cpt) <= tol or _dist3(p1, cpt) <= tol:
            return True

    equip_obb = (
        equip.obb
        if equip.obb is not None
        else _obb_from_aabb_xy(equip.aabb[0], equip.aabb[1], equip.aabb[3], equip.aabb[4])
    )
    d0 = _dist_point_to_obb_3d(p0, equip_obb, equip.z0, equip.z1)
    d1 = _dist_point_to_obb_3d(p1, equip_obb, equip.z0, equip.z1)
    return min(d0, d1) <= tol


def _extract_loop_xy_m(
    loop_obj: Any, scale: float
) -> tuple[list[tuple[float, float]], float | None]:
    if isinstance(loop_obj, dict) and "boundary" in loop_obj:
        loop_obj = loop_obj["boundary"]
    if not isinstance(loop_obj, (list, tuple)) or not loop_obj:
        return [], None
    pts_xy: list[tuple[float, float]] = []
    first_z: float | None = None
    first_item = loop_obj[0]
    if isinstance(first_item, dict):
        for seg in loop_obj:
            ct = str(seg.get("type") or "").lower()
            if ct == "line":
                s = _pt3_m(seg.get("start"), scale)
                if s is not None:
                    if first_z is None:
                        first_z = s[2]
                    pts_xy.append((s[0], s[1]))
            elif ct == "arc":
                pts = _curve_sample_pts_m(seg, scale)
                for p in pts[:-1] if len(pts) >= 2 else pts:
                    if first_z is None:
                        first_z = p[2]
                    pts_xy.append((p[0], p[1]))
            elif ct == "nurbs":
                pts = _curve_sample_pts_m(seg, scale)
                take = pts if len(loop_obj) == 1 else pts[:-1]
                for p in take:
                    if first_z is None:
                        first_z = p[2]
                    pts_xy.append((p[0], p[1]))
            else:
                eps = _curve_endpoints_m(seg, scale)
                if eps is not None:
                    if first_z is None:
                        first_z = eps[0][2]
                    pts_xy.append((eps[0][0], eps[0][1]))
    else:
        for raw in loop_obj:
            p = _pt3_m(raw, scale)
            if p is not None:
                if first_z is None:
                    first_z = p[2]
                pts_xy.append((p[0], p[1]))
        if len(pts_xy) >= 2 and _dist2(pts_xy[0], pts_xy[-1]) <= 1e-6:
            pts_xy.pop()
    return pts_xy, first_z


def _validate_loop_geometry(
    loop_obj: Any,
    scale: float,
    label: str,
    sync_key: str,
    errors: list[GuardrailFinding],
) -> None:
    if isinstance(loop_obj, dict) and "boundary" in loop_obj:
        loop_obj = loop_obj["boundary"]
    if not isinstance(loop_obj, (list, tuple)) or not loop_obj:
        errors.append(
            {
                "code": "UNCLOSED_LOOP",
                "severity": "error",
                "sync_key": sync_key,
                "message": f"{label} is empty (requires at least 3 distinct vertices).",
                "hint": "Provide a closed loop of at least 3 non-collinear segments (e.g. via rect_loop() or poly_loop()).",
                "metrics": {"location": label, "vertex_count": 0},
            }
        )
        return

    first_item = loop_obj[0]
    if isinstance(first_item, dict):
        # Curve-segment loop (standard Scene/BIM IR v0.1 format)
        segs_ep: list[tuple[tuple[float, float, float], tuple[float, float, float]]] = []
        verts_3d: list[tuple[float, float, float]] = []
        shortest_m: float | None = None
        for seg in loop_obj:
            seg_len = _curve_min_len_m(seg, scale)
            if seg_len is not None and seg_len < _MIN_SEGMENT_M:
                if shortest_m is None or seg_len < shortest_m:
                    shortest_m = seg_len
            eps = _curve_endpoints_m(seg, scale)
            if eps is not None:
                segs_ep.append(eps)
            spts = _curve_sample_pts_m(seg, scale)
            if len(spts) >= 2:
                verts_3d.extend(spts[:-1])
            elif spts:
                verts_3d.extend(spts)

        if shortest_m is not None:
            errors.append(
                {
                    "code": "SHORT_SEGMENT",
                    "severity": "error",
                    "sync_key": sync_key,
                    "message": f"{label} contains a segment shorter than 5 mm ({shortest_m * 1000.0:.2f} mm).",
                    "hint": "Remove micro-segments or increase edge length to at least 5 mm.",
                    "metrics": {"length_mm": round(shortest_m * 1000.0, 2), "location": label},
                }
            )

        # Count unique vertices (within 1e-6 m)
        unique_verts: list[tuple[float, float, float]] = []
        for v in verts_3d:
            if not any(_dist3(v, u) <= 1e-6 for u in unique_verts):
                unique_verts.append(v)

        if len(unique_verts) < 3:
            errors.append(
                {
                    "code": "UNCLOSED_LOOP",
                    "severity": "error",
                    "sync_key": sync_key,
                    "message": f"{label} has only {len(unique_verts)} distinct vertices (minimum 3 required).",
                    "hint": "Supply at least 3 distinct non-collinear vertices forming a closed loop.",
                    "metrics": {"vertex_count": len(unique_verts), "location": label},
                }
            )
            return

        max_gap = 0.0
        n_segs = len(segs_ep)
        for i in range(n_segs):
            gap = _dist3(segs_ep[i][1], segs_ep[(i + 1) % n_segs][0])
            if gap > max_gap:
                max_gap = gap
        if max_gap > _LOOP_GAP_TOL_M:
            errors.append(
                {
                    "code": "UNCLOSED_LOOP",
                    "severity": "error",
                    "sync_key": sync_key,
                    "message": f"{label} is not closed (endpoint gap = {max_gap * 1000.0:.2f} mm > 0.5 mm).",
                    "hint": "Snap the end of each segment to the start of the next segment (or use poly_loop()/rect_loop()).",
                    "metrics": {"gap_mm": round(max_gap * 1000.0, 2), "location": label},
                }
            )
            return

        area = _poly_area_3d(unique_verts)
        if area < 1e-6:
            errors.append(
                {
                    "code": "DEGENERATE_LOOP",
                    "severity": "error",
                    "sync_key": sync_key,
                    "message": f"{label} is degenerate (collinear / zero area).",
                    "hint": "Ensure loop vertices span a non-zero area and are not collinear.",
                    "metrics": {"area_m2": round(area, 6), "location": label},
                }
            )
        return

    # Raw vertex list fallback (e.g. [[x, y, z], ...])
    raw_pts = [p for raw in loop_obj if (p := _pt3_m(raw, scale)) is not None]
    if len(raw_pts) >= 2:
        closing_gap = _dist3(raw_pts[0], raw_pts[-1])
        if closing_gap <= _LOOP_GAP_TOL_M:
            raw_pts = raw_pts[:-1]
        elif _LOOP_GAP_TOL_M < closing_gap <= _SLOPPY_LOOP_MAX_GAP_M:
            errors.append(
                {
                    "code": "UNCLOSED_LOOP",
                    "severity": "error",
                    "sync_key": sync_key,
                    "message": f"{label} has a nearly-closed endpoint gap of {closing_gap * 1000.0:.2f} mm (> 0.5 mm).",
                    "hint": "Snap the final closing vertex exactly to the first vertex or omit the repeated closing vertex.",
                    "metrics": {"gap_mm": round(closing_gap * 1000.0, 2), "location": label},
                }
            )
            return

    unique_pts: list[tuple[float, float, float]] = []
    for p in raw_pts:
        if not any(_dist3(p, u) <= 1e-6 for u in unique_pts):
            unique_pts.append(p)
    if len(unique_pts) < 3:
        errors.append(
            {
                "code": "UNCLOSED_LOOP",
                "severity": "error",
                "sync_key": sync_key,
                "message": f"{label} has only {len(unique_pts)} distinct vertices (minimum 3 required).",
                "hint": "Supply at least 3 distinct non-collinear vertices forming a closed loop.",
                "metrics": {"vertex_count": len(unique_pts), "location": label},
            }
        )
        return

    shortest_edge: float | None = None
    n_pts = len(raw_pts)
    for i in range(n_pts):
        edge_len = _dist3(raw_pts[i], raw_pts[(i + 1) % n_pts])
        if edge_len < _MIN_SEGMENT_M and (shortest_edge is None or edge_len < shortest_edge):
            shortest_edge = edge_len
    if shortest_edge is not None:
        errors.append(
            {
                "code": "SHORT_SEGMENT",
                "severity": "error",
                "sync_key": sync_key,
                "message": f"{label} contains an edge shorter than 5 mm ({shortest_edge * 1000.0:.2f} mm).",
                "hint": "Remove micro-edges or increase edge length to at least 5 mm.",
                "metrics": {"length_mm": round(shortest_edge * 1000.0, 2), "location": label},
            }
        )

    area = _poly_area_3d(unique_pts)
    if area < 1e-6:
        errors.append(
            {
                "code": "DEGENERATE_LOOP",
                "severity": "error",
                "sync_key": sync_key,
                "message": f"{label} is degenerate (collinear / zero area).",
                "hint": "Ensure loop vertices span a non-zero area and are not collinear.",
                "metrics": {"area_m2": round(area, 6), "location": label},
            }
        )
