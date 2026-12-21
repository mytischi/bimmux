"""bimmux 3D Viewer Engine — Pure-Python solid-mesh compiler, 3D-diff engine, and HTML renderer.

Zero external dependencies (Python standard library only).
Compiles Scene/BIM IR v0.1 & v0.2 documents into compact meter-normalized 3D triangle meshes
ready for Three.js WebGL or air-gapped Canvas 3D rendering.
"""

from __future__ import annotations

from decimal import Decimal, ROUND_HALF_UP
import hashlib
import html
import json
import math
import re
import shutil
import subprocess
import tempfile
from pathlib import Path
from typing import Any

try:
    from ui.viewer_v03 import V03Context
except ImportError:
    from viewer_v03 import V03Context

VIEWER_SCHEMA_VERSION = "0.1"

_EMBEDDED_GEOMETRY_DEFAULTS: dict[str, Any] = {
    "schema_version": "0.2",
    "wall_thickness_mm": 200.0,
    "wall_default_height_mm": 3000.0,
    "floor_thickness_mm": 200.0,
    "roof_thickness_mm": 200.0,
    "ceiling_thickness_mm": 100.0,
    "column_width_mm": 400.0,
    "column_depth_mm": 400.0,
    "column_default_height_mm": 3000.0,
    "beam_width_mm": 300.0,
    "beam_height_mm": 450.0,
    "pipe_diameter_mm": 100.0,
    "duct_width_mm": 400.0,
    "duct_height_mm": 250.0,
    "duct_diameter_mm": 315.0,
    "cable_tray_width_mm": 300.0,
    "cable_tray_height_mm": 100.0,
    "conduit_diameter_mm": 32.0,
    "mep_equipment_size_mm": [800.0, 600.0, 800.0],
    "short_segment_min_mm": 5.0,
    "loop_closure_max_gap_mm": 0.5,
    "large_coord_max_m": 500.0,
    "hard_clash_error_penetration_mm": 15.0,
    "flush_z_tolerance_mm": 2.0,
    "mep_node_connect_tolerance_mm": 50.0,
}

# {arch++} monochrome-inspired palette with vivid MEP discipline colors
# kind -> (rgb, discipline, default_opacity)
KIND_STYLE: dict[str, tuple[list[int], str, float]] = {
    "wall": ([226, 228, 233], "arch", 1.0),
    "floor": ([88, 180, 235], "arch", 1.0),
    "roof": ([180, 128, 235], "arch", 1.0),
    "ceiling": ([148, 163, 184], "arch", 1.0),
    "toposolid": ([132, 169, 140], "arch", 1.0),
    "column": ([245, 185, 66], "struct", 1.0),
    "beam": ([74, 212, 128], "struct", 1.0),
    "pipe": ([59, 130, 246], "mep", 1.0),
    "duct": ([45, 212, 191], "mep", 1.0),
    "cable_tray": ([249, 115, 22], "mep", 1.0),
    "conduit": ([163, 230, 53], "mep", 1.0),
    "mep_equipment": ([244, 114, 182], "mep", 1.0),
    "family_instance": ([168, 198, 134], "arch", 1.0),
    "component_family": ([168, 198, 134], "arch", 1.0),
    "direct_shape": ([163, 163, 163], "other", 1.0),
    "room": ([56, 189, 248], "arch", 0.22),
    "area": ([56, 189, 248], "arch", 0.22),
    "opening": ([248, 113, 113], "arch", 0.25),
    "level": ([148, 163, 184], "datum", 1.0),
    "grid": ([148, 163, 184], "datum", 1.0),
}

_VOLATILE_DIFF_KEYS = frozenset({
    "content_hash",
    "revit",
    "annotations",
    "extensions",
    "layer",
})

_EXCLUDED_GEOM_HASH_KEYS = _VOLATILE_DIFF_KEYS | frozenset({"parameters"})

_SEVERITY_RANK: dict[str, int] = {
    "fail": 3,
    "warn": 2,
    "ok": 1,
    "info": 1,
    "none": 0,
}

CLASH_FAIL_RGB: list[int] = [234, 67, 53]   # #EA4335
CLASH_WARN_RGB: list[int] = [245, 158, 11]  # #F59E0B

_BOOTSTRAP_MARKER = (
    '<script id="bimmux-bootstrap" type="application/json">'
    '{"scene":null,"apiUrl":null,"watchPollMs":0,"title":"bimmux 3D Viewer","embeddedMode":false}'
    "</script>"
)

_BOOTSTRAP_TAG_RE = re.compile(
    r'<script\s+[^>]*id=["\']bimmux-bootstrap["\'][^>]*>.*?</script>',
    flags=re.DOTALL,
)


def load_geometry_defaults(path: Path | None = None) -> dict[str, Any]:
    """Load shared offline geometry defaults from schema/geometry-defaults.json."""
    merged = dict(_EMBEDDED_GEOMETRY_DEFAULTS)
    defaults_path = path or (Path(__file__).resolve().parent.parent / "schema" / "geometry-defaults.json")
    try:
        if defaults_path.is_file():
            loaded = json.loads(defaults_path.read_text(encoding="utf-8"))
            if isinstance(loaded, dict):
                merged.update(loaded)
    except Exception:
        pass
    return merged


GEOMETRY_DEFAULTS: dict[str, Any] = load_geometry_defaults()


# ---------------------------------------------------------------------------
# Vector & Curve Math Helpers (Pure Python)
# ---------------------------------------------------------------------------


def _r4(val: float) -> float:
    rv = round(float(val), 4)
    return 0.0 if rv == 0.0 else rv


def _v_sub(a: tuple[float, float, float], b: tuple[float, float, float]) -> tuple[float, float, float]:
    return (a[0] - b[0], a[1] - b[1], a[2] - b[2])


def _v_add(a: tuple[float, float, float], b: tuple[float, float, float]) -> tuple[float, float, float]:
    return (a[0] + b[0], a[1] + b[1], a[2] + b[2])


def _v_scale(a: tuple[float, float, float], s: float) -> tuple[float, float, float]:
    return (a[0] * s, a[1] * s, a[2] * s)


def _v_dot(a: tuple[float, float, float], b: tuple[float, float, float]) -> float:
    return a[0] * b[0] + a[1] * b[1] + a[2] * b[2]


def _v_cross(a: tuple[float, float, float], b: tuple[float, float, float]) -> tuple[float, float, float]:
    return (
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    )


def _v_len(a: tuple[float, float, float]) -> float:
    return math.sqrt(a[0] * a[0] + a[1] * a[1] + a[2] * a[2])


def _v_norm(a: tuple[float, float, float]) -> tuple[float, float, float]:
    length = _v_len(a)
    if length < 1e-12:
        return (0.0, 0.0, 0.0)
    return (a[0] / length, a[1] / length, a[2] / length)


def _pt3(raw: Any, scale: float = 1.0) -> tuple[float, float, float]:
    return (float(raw[0]) * scale, float(raw[1]) * scale, float(raw[2]) * scale)


def _tessellate_arc(
    start: tuple[float, float, float],
    mid: tuple[float, float, float],
    end: tuple[float, float, float],
    segments: int = 12,
) -> list[tuple[float, float, float]]:
    """Tessellate a 3-point circular arc in 3D into `segments + 1` points."""
    u_raw = _v_sub(mid, start)
    w_raw = _v_sub(end, start)
    if _v_len(u_raw) < 1e-9 or _v_len(w_raw) < 1e-9:
        return [start, end]
    u = _v_norm(u_raw)
    n_raw = _v_cross(u, w_raw)
    if _v_len(n_raw) < 1e-9:
        return [start, mid, end]
    n = _v_norm(n_raw)
    v = _v_cross(n, u)

    ax = _v_dot(u_raw, u)
    ay = _v_dot(u_raw, v)
    bx = _v_dot(w_raw, u)
    by = _v_dot(w_raw, v)

    denom = 2.0 * (ax * by - ay * bx)
    if abs(denom) < 1e-12:
        return [start, mid, end]

    a2 = ax * ax + ay * ay
    b2 = bx * bx + by * by
    cx = (by * a2 - ay * b2) / denom
    cy = (ax * b2 - bx * a2) / denom
    radius = math.hypot(cx, cy)
    if radius < 1e-9 or not math.isfinite(radius):
        return [start, mid, end]

    ang0 = math.atan2(-cy, -cx)
    ang_m = math.atan2(ay - cy, ax - cx)
    ang1 = math.atan2(by - cy, bx - cx)

    def _norm_pos(delta: float) -> float:
        two_pi = 2.0 * math.pi
        return (delta % two_pi + two_pi) % two_pi

    ccw_m = _norm_pos(ang_m - ang0)
    ccw_1 = _norm_pos(ang1 - ang0)
    if ccw_m <= ccw_1:
        sweep = ccw_1
    else:
        sweep = -(2.0 * math.pi - ccw_1)

    pts: list[tuple[float, float, float]] = []
    for i in range(segments + 1):
        t = i / segments
        ang = ang0 + sweep * t
        px = cx + radius * math.cos(ang)
        py = cy + radius * math.sin(ang)
        p = _v_add(start, _v_add(_v_scale(u, px), _v_scale(v, py)))
        pts.append(p)
    return pts


def _bspline_basis(i: int, p: int, u: float, knots: list[float]) -> float:
    """Evaluate Cox-de Boor B-spline basis function N_{i,p}(u)."""
    if p == 0:
        if knots[i] <= u < knots[i + 1]:
            return 1.0
        # Include right endpoint on last non-empty span
        if u == knots[-1] and knots[i] < knots[i + 1] and knots[i + 1] == knots[-1]:
            return 1.0
        return 0.0
    left = 0.0
    d1 = knots[i + p] - knots[i]
    if abs(d1) > 1e-12:
        left = ((u - knots[i]) / d1) * _bspline_basis(i, p - 1, u, knots)
    right = 0.0
    d2 = knots[i + p + 1] - knots[i + 1]
    if abs(d2) > 1e-12:
        right = ((knots[i + p + 1] - u) / d2) * _bspline_basis(i + 1, p - 1, u, knots)
    return left + right


def _tessellate_nurbs(curve: dict[str, Any], scale: float, segments: int = 12) -> list[tuple[float, float, float]]:
    """Evaluate a rational or non-rational B-spline curve into `segments + 1` points."""
    raw_cps = curve.get("control_points") or []
    if len(raw_cps) < 2:
        return []
    cps = [_pt3(p, scale) for p in raw_cps]
    n = len(cps)
    degree = max(1, min(int(curve.get("degree") or 1), n - 1))

    raw_weights = curve.get("weights")
    if isinstance(raw_weights, list) and len(raw_weights) == n:
        weights = [max(float(w), 1e-9) for w in raw_weights]
    else:
        weights = [1.0] * n

    raw_knots = curve.get("knots")
    expected_knots = n + degree + 1
    if isinstance(raw_knots, list) and len(raw_knots) == expected_knots:
        knots = [float(k) for k in raw_knots]
    elif isinstance(raw_knots, list) and len(raw_knots) == n + degree - 1:
        # Rhino/OpenNURBS sometimes omits the two phantom end knots
        knots = [float(raw_knots[0])] + [float(k) for k in raw_knots] + [float(raw_knots[-1])]
    else:
        # Fallback: uniform clamped knot vector
        knots = [0.0] * (degree + 1)
        interior = n - degree - 1
        for k in range(1, interior + 1):
            knots.append(k / (interior + 1))
        knots.extend([1.0] * (degree + 1))

    u_min = knots[degree]
    u_max = knots[n]
    if abs(u_max - u_min) < 1e-12:
        return [cps[0], cps[-1]]

    pts: list[tuple[float, float, float]] = []
    for s in range(segments + 1):
        u = u_min + (u_max - u_min) * (s / segments)
        if s == segments:
            u = u_max
        wx = wy = wz = wsum = 0.0
        for idx in range(n):
            b = _bspline_basis(idx, degree, u, knots) * weights[idx]
            if b != 0.0:
                wx += b * cps[idx][0]
                wy += b * cps[idx][1]
                wz += b * cps[idx][2]
                wsum += b
        if wsum > 1e-12:
            pts.append((wx / wsum, wy / wsum, wz / wsum))
        else:
            pts.append(cps[0] if s == 0 else cps[-1])
    return pts


def _tessellate_curve(curve: dict[str, Any], scale: float, segments: int = 12) -> list[tuple[float, float, float]]:
    ctype = str(curve.get("type") or "line").lower()
    if ctype == "line":
        if "start" not in curve or "end" not in curve:
            return []
        return [_pt3(curve["start"], scale), _pt3(curve["end"], scale)]
    if ctype == "arc":
        if "start" not in curve or "mid" not in curve or "end" not in curve:
            return []
        return _tessellate_arc(
            _pt3(curve["start"], scale),
            _pt3(curve["mid"], scale),
            _pt3(curve["end"], scale),
            segments=segments,
        )
    if ctype == "nurbs":
        return _tessellate_nurbs(curve, scale, segments=segments)
    return []


def _tessellate_curve_loop(loop: list[dict[str, Any]], scale: float, segments: int = 12) -> list[tuple[float, float, float]]:
    """Convert an ordered IR curve_loop into a clean closed ring of 3D points (no duplicate closing point)."""
    pts: list[tuple[float, float, float]] = []
    for seg in loop or []:
        if not isinstance(seg, dict):
            continue
        seg_pts = _tessellate_curve(seg, scale, segments=segments)
        for p in seg_pts:
            if not pts or _v_len(_v_sub(p, pts[-1])) > 1e-5:
                pts.append(p)
    while len(pts) > 1 and _v_len(_v_sub(pts[-1], pts[0])) <= 1e-5:
        pts.pop()
    return pts


# ---------------------------------------------------------------------------
# Pure-Python 2D Ear-Clipping Triangulator + Hole Bridging
# ---------------------------------------------------------------------------


def _signed_area_2d(pts: list[tuple[float, float]]) -> float:
    n = len(pts)
    if n < 3:
        return 0.0
    acc = 0.0
    for i in range(n):
        x1, y1 = pts[i]
        x2, y2 = pts[(i + 1) % n]
        acc += x1 * y2 - x2 * y1
    return 0.5 * acc


def _cross_2d(a: tuple[float, float], b: tuple[float, float], c: tuple[float, float]) -> float:
    return (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])


def _point_in_tri_2d(
    p: tuple[float, float],
    a: tuple[float, float],
    b: tuple[float, float],
    c: tuple[float, float],
    eps: float = 1e-10,
) -> bool:
    """Return True if p lies inside or on the boundary of CCW triangle (a, b, c)."""
    c1 = _cross_2d(a, b, p)
    c2 = _cross_2d(b, c, p)
    c3 = _cross_2d(c, a, p)
    return c1 >= -eps and c2 >= -eps and c3 >= -eps


def _same_pt_2d(a: tuple[float, float], b: tuple[float, float], eps: float = 1e-8) -> bool:
    return abs(a[0] - b[0]) <= eps and abs(a[1] - b[1]) <= eps


def _segments_intersect_proper(
    a: tuple[float, float],
    b: tuple[float, float],
    c: tuple[float, float],
    d: tuple[float, float],
    eps: float = 1e-9,
) -> bool:
    """Return True if open segments (a,b) and (c,d) properly intersect."""
    if _same_pt_2d(a, c) or _same_pt_2d(a, d) or _same_pt_2d(b, c) or _same_pt_2d(b, d):
        return False
    o1 = _cross_2d(a, b, c)
    o2 = _cross_2d(a, b, d)
    o3 = _cross_2d(c, d, a)
    o4 = _cross_2d(c, d, b)
    if ((o1 > eps and o2 < -eps) or (o1 < -eps and o2 > eps)) and (
        (o3 > eps and o4 < -eps) or (o3 < -eps and o4 > eps)
    ):
        return True
    return False


def _clean_ring_2d(pts: list[tuple[float, float]]) -> list[tuple[float, float]]:
    out: list[tuple[float, float]] = []
    for p in pts:
        if not out or not _same_pt_2d(p, out[-1], eps=1e-7):
            out.append((float(p[0]), float(p[1])))
    while len(out) > 1 and _same_pt_2d(out[-1], out[0], eps=1e-7):
        out.pop()
    return out


def _bridge_hole_into_outer(
    outer: list[tuple[float, float]],
    hole: list[tuple[float, float]],
) -> list[tuple[float, float]]:
    """Merge a CW hole polygon into a CCW outer polygon via a mutually visible bridge edge."""
    if len(outer) < 3 or len(hole) < 3:
        return outer

    # 1. Rightmost vertex M of hole
    m_idx = max(range(len(hole)), key=lambda i: (hole[i][0], hole[i][1]))
    mx, my = hole[m_idx]
    m_pt = (mx, my)

    # 2. Cast +X ray from M to find closest intersection with outer polygon edges
    best_x = math.inf
    best_edge_idx = -1
    n_out = len(outer)

    for i in range(n_out):
        a = outer[i]
        b = outer[(i + 1) % n_out]
        # Skip edges completely to the left of M
        if max(a[0], b[0]) < mx - 1e-9:
            continue
        # Horizontal edge at y == my
        if abs(a[1] - b[1]) <= 1e-9:
            if abs(a[1] - my) <= 1e-9:
                cand_x = min(x for x in (a[0], b[0]) if x >= mx - 1e-9) if max(a[0], b[0]) >= mx - 1e-9 else math.inf
                if cand_x < best_x:
                    best_x = cand_x
                    best_edge_idx = i
            continue
        # Check if y spans my (half-open to avoid double counting vertices, inclusive on endpoints)
        if (a[1] <= my <= b[1]) or (b[1] <= my <= a[1]):
            t = (my - a[1]) / (b[1] - a[1])
            ix = a[0] + t * (b[0] - a[0])
            if ix >= mx - 1e-9 and ix < best_x:
                # For CCW outer, a rightward ray from interior hits an edge going upward (b.y > a.y)
                # Prefer upward edges when ties occur
                best_x = ix
                best_edge_idx = i

    chosen_outer_idx = -1

    if best_edge_idx >= 0 and math.isfinite(best_x):
        i_pt = (best_x, my)
        ea = outer[best_edge_idx]
        eb = outer[(best_edge_idx + 1) % n_out]
        if _same_pt_2d(i_pt, ea, eps=1e-7):
            chosen_outer_idx = best_edge_idx
        elif _same_pt_2d(i_pt, eb, eps=1e-7):
            chosen_outer_idx = (best_edge_idx + 1) % n_out
        else:
            # Pick endpoint P of intersected edge with larger x
            p_idx = best_edge_idx if ea[0] >= eb[0] else (best_edge_idx + 1) % n_out
            p_pt = outer[p_idx]

            # Build CCW triangle (M, I, P) for reflex check
            tri_pts = (m_pt, i_pt, p_pt) if _cross_2d(m_pt, i_pt, p_pt) >= 0 else (m_pt, p_pt, i_pt)

            best_reflex_idx = -1
            best_angle = math.inf
            best_dist = math.inf

            for idx in range(n_out):
                if idx == p_idx:
                    continue
                prev_v = outer[(idx - 1) % n_out]
                curr_v = outer[idx]
                next_v = outer[(idx + 1) % n_out]
                # Reflex vertex in CCW polygon has cross < 0
                if _cross_2d(prev_v, curr_v, next_v) >= 1e-10:
                    continue
                if _same_pt_2d(curr_v, m_pt) or _same_pt_2d(curr_v, p_pt):
                    continue
                if _point_in_tri_2d(curr_v, tri_pts[0], tri_pts[1], tri_pts[2]):
                    dx = curr_v[0] - mx
                    dy = curr_v[1] - my
                    ang = abs(math.atan2(dy, dx))
                    dist = dx * dx + dy * dy
                    if ang < best_angle - 1e-9 or (abs(ang - best_angle) <= 1e-9 and dist < best_dist):
                        best_angle = ang
                        best_dist = dist
                        best_reflex_idx = idx

            chosen_outer_idx = best_reflex_idx if best_reflex_idx >= 0 else p_idx

    # Robustness fallback: find nearest visible outer vertex directly
    if chosen_outer_idx < 0:
        order = sorted(
            range(n_out),
            key=lambda i: (outer[i][0] - mx) ** 2 + (outer[i][1] - my) ** 2,
        )
        chosen_outer_idx = order[0]
        for cand in order:
            p_cand = outer[cand]
            blocked = False
            for j in range(n_out):
                if _segments_intersect_proper(m_pt, p_cand, outer[j], outer[(j + 1) % n_out]):
                    blocked = True
                    break
            if not blocked:
                for j in range(len(hole)):
                    if _segments_intersect_proper(m_pt, p_cand, hole[j], hole[(j + 1) % len(hole)]):
                        blocked = True
                        break
            if not blocked:
                chosen_outer_idx = cand
                break

    # Splice hole into outer loop at chosen_outer_idx -> hole[m_idx..] -> hole[..m_idx] -> outer[chosen_outer_idx]
    hole_reordered = hole[m_idx:] + hole[:m_idx]
    return (
        outer[: chosen_outer_idx + 1]
        + hole_reordered
        + [hole[m_idx], outer[chosen_outer_idx]]
        + outer[chosen_outer_idx + 1 :]
    )


def triangulate_polygon_2d(
    outer_raw: list[tuple[float, float]],
    holes_raw: list[list[tuple[float, float]]] | None = None,
) -> tuple[list[tuple[float, float]], list[tuple[int, int, int]]]:
    """Pure-Python ear-clipping triangulator supporting concave polygons and multiple holes.

    Returns (vertices_2d, triangles) where each triangle is (i0, i1, i2) in CCW order.
    """
    outer = _clean_ring_2d(outer_raw)
    if len(outer) < 3:
        return [], []
    if _signed_area_2d(outer) < 0.0:
        outer = list(reversed(outer))

    holes: list[list[tuple[float, float]]] = []
    for h_raw in holes_raw or []:
        h = _clean_ring_2d(h_raw)
        if len(h) >= 3:
            if _signed_area_2d(h) > 0.0:
                h = list(reversed(h))
            holes.append(h)

    # Sort holes by rightmost X descending before bridging
    holes.sort(key=lambda h: max(p[0] for p in h), reverse=True)

    poly = list(outer)
    for h in holes:
        poly = _bridge_hole_into_outer(poly, h)

    n = len(poly)
    if n < 3:
        return poly, []

    indices = list(range(n))
    tris: list[tuple[int, int, int]] = []
    guard = n * n + 10

    while len(indices) > 3 and guard > 0:
        guard -= 1
        m = len(indices)
        ear_found = False

        # Pass 1: strict convex ear with no vertices inside
        for i in range(m):
            i_prev = indices[(i - 1) % m]
            i_curr = indices[i]
            i_next = indices[(i + 1) % m]
            a, b, c = poly[i_prev], poly[i_curr], poly[i_next]
            area2 = _cross_2d(a, b, c)
            if area2 <= 1e-10:
                continue
            contains_any = False
            for j in range(m):
                ij = indices[j]
                if ij in (i_prev, i_curr, i_next):
                    continue
                pj = poly[ij]
                if _same_pt_2d(pj, a) or _same_pt_2d(pj, b) or _same_pt_2d(pj, c):
                    continue
                if _point_in_tri_2d(pj, a, b, c, eps=1e-10):
                    contains_any = True
                    break
            if not contains_any:
                tris.append((i_prev, i_curr, i_next))
                indices.pop(i)
                ear_found = True
                break

        if ear_found:
            continue

        # Pass 2: remove collinear / zero-area spikes (common at bridge junctions)
        for i in range(m):
            i_prev = indices[(i - 1) % m]
            i_curr = indices[i]
            i_next = indices[(i + 1) % m]
            a, b, c = poly[i_prev], poly[i_curr], poly[i_next]
            if abs(_cross_2d(a, b, c)) <= 1e-10:
                indices.pop(i)
                ear_found = True
                break

        if ear_found:
            continue

        # Pass 3: relaxed convex ear fallback to guarantee termination on near-degenerate input
        best_i = -1
        best_area = -1.0
        for i in range(m):
            i_prev = indices[(i - 1) % m]
            i_curr = indices[i]
            i_next = indices[(i + 1) % m]
            area2 = _cross_2d(poly[i_prev], poly[i_curr], poly[i_next])
            if area2 > best_area:
                best_area = area2
                best_i = i
        if best_i >= 0:
            i_prev = indices[(best_i - 1) % m]
            i_curr = indices[best_i]
            i_next = indices[(best_i + 1) % m]
            if best_area > 1e-12:
                tris.append((i_prev, i_curr, i_next))
            indices.pop(best_i)
        else:
            break

    if len(indices) == 3:
        a, b, c = poly[indices[0]], poly[indices[1]], poly[indices[2]]
        if _cross_2d(a, b, c) > 1e-12:
            tris.append((indices[0], indices[1], indices[2]))

    return poly, tris


# ---------------------------------------------------------------------------
# Solid 3D Triangle Mesh Builders (All Coordinates in Meters)
# ---------------------------------------------------------------------------


class _MeshBuilder:
    """Accumulates vertices and outward-facing triangles into a compact flat mesh dict."""

    def __init__(self, role: str = "solid", opacity: float = 1.0) -> None:
        self.role = role
        self.opacity = float(opacity)
        self.vertices: list[float] = []
        self.indices: list[int] = []

    def add_vertex(self, p: tuple[float, float, float]) -> int:
        idx = len(self.vertices) // 3
        self.vertices.extend((_r4(p[0]), _r4(p[1]), _r4(p[2])))
        return idx

    def add_tri(self, i0: int, i1: int, i2: int) -> None:
        if i0 != i1 and i1 != i2 and i2 != i0:
            self.indices.extend((i0, i1, i2))

    def add_quad(self, i0: int, i1: int, i2: int, i3: int) -> None:
        self.add_tri(i0, i1, i2)
        self.add_tri(i0, i2, i3)

    def add_flat_tri(
        self,
        p0: tuple[float, float, float],
        p1: tuple[float, float, float],
        p2: tuple[float, float, float],
    ) -> None:
        """Append an unshared flat-shaded triangle so sharp creases never bleed normals."""
        i0 = self.add_vertex(p0)
        i1 = self.add_vertex(p1)
        i2 = self.add_vertex(p2)
        self.add_tri(i0, i1, i2)

    def add_flat_quad(
        self,
        p0: tuple[float, float, float],
        p1: tuple[float, float, float],
        p2: tuple[float, float, float],
        p3: tuple[float, float, float],
    ) -> None:
        """Append an unshared flat-shaded quad (2 triangles) with crisp 90° face normals."""
        i0 = self.add_vertex(p0)
        i1 = self.add_vertex(p1)
        i2 = self.add_vertex(p2)
        i3 = self.add_vertex(p3)
        self.add_quad(i0, i1, i2, i3)

    def to_dict(self) -> dict[str, Any] | None:
        if not self.indices or not self.vertices:
            return None
        return {
            "role": self.role,
            "vertices": self.vertices,
            "indices": self.indices,
            "opacity": _r4(self.opacity),
        }


def _inset_run_ends(
    pts: list[tuple[float, float, float]],
    inset: float = 0.002,
) -> list[tuple[float, float, float]]:
    """Pull both ends of an insulation run inward (<= 10% of the end segment).

    Coplanar end caps on a pipe/duct and its sleeve z-fight, which makes the run read as an
    inside-out, open-ended tube. Interior joints of tessellated arcs are left untouched.
    """
    if len(pts) < 2:
        return pts

    def _pull(end: tuple[float, float, float], nxt: tuple[float, float, float]) -> tuple[float, float, float]:
        d = _v_sub(nxt, end)
        seg_len = _v_len(d)
        return end if seg_len < 1e-6 else _v_add(end, _v_scale(d, min(inset / seg_len, 0.1)))

    return [_pull(pts[0], pts[1]), *pts[1:-1], _pull(pts[-1], pts[-2])]


def _orient_closed_shells_outward(vertices: list[float], indices: list[int]) -> None:
    """Re-wind (in place) every closed shell of a mesh so its triangles face outward.

    Mirrors Rust `pack_scene::orient_closed_shells_outward`. Open or non-orientable patches have no
    defined outside and keep their authored winding; a shell nested in an oppositely wound one is a
    cavity and stays facing into the void.
    """
    pos = [tuple(vertices[i : i + 3]) for i in range(0, len(vertices), 3)]
    weld: dict[tuple[float, ...], int] = {}
    welded = [weld.setdefault(p, len(weld)) for p in pos]
    n_tris = len(indices) // 3
    corners = [tuple(welded[i] for i in indices[t * 3 : t * 3 + 3]) for t in range(n_tris)]

    # Undirected edge -> [(triangle, runs low->high)]
    edges: dict[tuple[int, int], list[tuple[int, bool]]] = {}
    for t, c in enumerate(corners):
        if len(set(c)) == 3:
            for k in range(3):
                a, b = c[k], c[(k + 1) % 3]
                edges.setdefault((min(a, b), max(a, b)), []).append((t, a < b))

    shells: list[tuple[list[tuple[int, bool]], float, float, list[float], list[float]]] = []
    seen = [len(set(c)) != 3 for c in corners]
    for seed in range(n_tris):
        if seen[seed]:
            continue
        # Flood across 2-manifold edges, flipping neighbours that disagree with the seed
        seen[seed] = True
        patch = [(seed, False)]
        balance: dict[tuple[int, int], int] = {}
        for t, flip in patch:  # grows while iterating
            c = corners[t]
            for k in range(3):
                a, b = c[k], c[(k + 1) % 3]
                key = (min(a, b), max(a, b))
                balance[key] = balance.get(key, 0) + (1 if (a < b) != flip else -1)
                inc = edges[key]
                if len(inc) == 2:
                    other, forward = inc[1] if inc[0][0] == t else inc[0]
                    if not seen[other]:
                        seen[other] = True
                        patch.append((other, flip ^ (forward == (a < b))))
        if any(balance.values()):
            continue

        origin = pos[indices[seed * 3]]
        authored = volume = 0.0
        pts = []
        for t, flip in patch:
            tri = [pos[i] for i in indices[t * 3 : t * 3 + 3]]
            pts.extend(tri)
            pa, pb, pc = (_v_sub(p, origin) for p in tri)
            v = _v_dot(pa, _v_cross(pb, pc)) / 6.0
            authored += v
            volume += -v if flip else v
        if abs(volume) > 1e-15:
            lo = [min(p[k] for p in pts) for k in range(3)]
            hi = [max(p[k] for p in pts) for k in range(3)]
            shells.append((patch, authored, volume, lo, hi))

    for patch, authored, volume, lo, hi in shells:
        is_cavity = any(
            o_auth * authored < 0.0 and all(o_lo[k] < lo[k] and o_hi[k] > hi[k] for k in range(3))
            for _, o_auth, _, o_lo, o_hi in shells
        )
        invert = (volume > 0.0) == is_cavity
        for t, flip in patch:
            if flip != invert:
                i = t * 3
                indices[i + 1], indices[i + 2] = indices[i + 2], indices[i + 1]


def _add_prism_segment(
    mb: _MeshBuilder,
    p0: tuple[float, float, float],
    p1: tuple[float, float, float],
    width: float,
    height: float,
    *,
    vertical_mode: str = "centered",
) -> None:
    """Append a 6-face solid oriented rectangular prism along 3D segment p0 -> p1."""
    dx, dy, dz = p1[0] - p0[0], p1[1] - p0[1], p1[2] - p0[2]
    seg_len = math.sqrt(dx * dx + dy * dy + dz * dz)
    if seg_len < 1e-6:
        return
    dir_v = (dx / seg_len, dy / seg_len, dz / seg_len)
    horiz = math.hypot(dx, dy)
    if horiz > 1e-6:
        # u points to the left of horizontal travel (dir x +Z = (-dy, dx, 0) rotated -> actually (-dy, dx, 0) is +90 deg CCW = left)
        u = (-dy / horiz, dx / horiz, 0.0)
        if vertical_mode == "centered":
            v_raw = _v_cross(dir_v, u)
            v = _v_norm(v_raw) if _v_len(v_raw) > 1e-9 else (0.0, 0.0, 1.0)
            # Ensure v points generally upward (+Z)
            if v[2] < 0:
                v = _v_scale(v, -1.0)
        else:
            v = (0.0, 0.0, 1.0)
    else:
        u = (1.0, 0.0, 0.0)
        v = (0.0, 1.0, 0.0)

    # Ensure right-handed frame (u x v aligns with dir_v) for consistent outward winding
    if _v_dot(_v_cross(u, v), dir_v) < 0.0:
        u = _v_scale(u, -1.0)

    hw = width * 0.5
    if vertical_mode == "up":
        v_lo, v_hi = 0.0, height
    elif vertical_mode == "down":
        v_lo, v_hi = -height, 0.0
    else:
        v_lo, v_hi = -height * 0.5, height * 0.5

    # CCW around +dir_v: (-hw, v_lo) -> (+hw, v_lo) -> (+hw, v_hi) -> (-hw, v_hi)
    offsets = [(-hw, v_lo), (hw, v_lo), (hw, v_hi), (-hw, v_hi)]

    def _ring_pts(pt: tuple[float, float, float]) -> list[tuple[float, float, float]]:
        return [
            (
                pt[0] + ou * u[0] + ov * v[0],
                pt[1] + ou * u[1] + ov * v[1],
                pt[2] + ou * u[2] + ov * v[2],
            )
            for ou, ov in offsets
        ]

    q0 = _ring_pts(p0)
    q1 = _ring_pts(p1)

    # Emit each of the 6 orthogonal faces with dedicated vertices so vertex normals stay flat
    # Start cap (normal -dir_v): reverse of CCW
    mb.add_flat_quad(q0[0], q0[3], q0[2], q0[1])
    # End cap (normal +dir_v): CCW
    mb.add_flat_quad(q1[0], q1[1], q1[2], q1[3])
    # 4 sides (outward normals)
    for i in range(4):
        j = (i + 1) % 4
        mb.add_flat_quad(q0[i], q0[j], q1[j], q1[i])


def _add_cylinder_segment(
    mb: _MeshBuilder,
    p0: tuple[float, float, float],
    p1: tuple[float, float, float],
    radius: float,
    segments: int = 12,
) -> None:
    """Append a closed `segments`-sided solid cylinder along 3D segment p0 -> p1."""
    axis = _v_sub(p1, p0)
    seg_len = _v_len(axis)
    if seg_len < 1e-6 or radius <= 1e-6:
        return
    d = _v_scale(axis, 1.0 / seg_len)
    ref = (0.0, 0.0, 1.0) if abs(d[2]) < 0.9 else (1.0, 0.0, 0.0)
    u = _v_norm(_v_cross(ref, d))
    v = _v_cross(d, u)

    ring_pts0: list[tuple[float, float, float]] = []
    ring_pts1: list[tuple[float, float, float]] = []
    for i in range(segments):
        ang = (2.0 * math.pi * i) / segments
        ca, sa = math.cos(ang) * radius, math.sin(ang) * radius
        off = _v_add(_v_scale(u, ca), _v_scale(v, sa))
        ring_pts0.append(_v_add(p0, off))
        ring_pts1.append(_v_add(p1, off))

    # Smooth shared rings for curved side wall
    r0 = [mb.add_vertex(pt) for pt in ring_pts0]
    r1 = [mb.add_vertex(pt) for pt in ring_pts1]
    for i in range(segments):
        j = (i + 1) % segments
        mb.add_quad(r0[i], r0[j], r1[j], r1[i])

    # Dedicated flat rings for start & end caps so 90° rim normals don't darken pipe ends
    cap0_center = mb.add_vertex(p0)
    cap1_center = mb.add_vertex(p1)
    cap0_ring = [mb.add_vertex(pt) for pt in ring_pts0]
    cap1_ring = [mb.add_vertex(pt) for pt in ring_pts1]
    for i in range(segments):
        j = (i + 1) % segments
        mb.add_tri(cap0_center, cap0_ring[j], cap0_ring[i])
        mb.add_tri(cap1_center, cap1_ring[i], cap1_ring[j])


def _add_oriented_box(
    mb: _MeshBuilder,
    cx: float,
    cy: float,
    z0: float,
    width: float,
    depth: float,
    height: float,
    rotation_deg: float = 0.0,
) -> None:
    """Append a rotated 3D box centered in XY around (cx, cy), Z in [z0, z0 + height]."""
    if height < 0.0:  # authored downward: keep z0 as the lower face so the box is not inside-out
        z0, height = z0 + height, -height
    hw = width * 0.5
    hd = depth * 0.5
    rad = math.radians(rotation_deg)
    ca, sa = math.cos(rad), math.sin(rad)
    local_xy = [(-hw, -hd), (hw, -hd), (hw, hd), (-hw, hd)]

    bot_pts: list[tuple[float, float, float]] = []
    top_pts: list[tuple[float, float, float]] = []
    for lx, ly in local_xy:
        wx = cx + lx * ca - ly * sa
        wy = cy + lx * sa + ly * ca
        bot_pts.append((wx, wy, z0))
        top_pts.append((wx, wy, z0 + height))

    # Bottom (-Z)
    mb.add_flat_quad(bot_pts[0], bot_pts[3], bot_pts[2], bot_pts[1])
    # Top (+Z)
    mb.add_flat_quad(top_pts[0], top_pts[1], top_pts[2], top_pts[3])
    # 4 sides (outward, crisp flat normals)
    for i in range(4):
        j = (i + 1) % 4
        mb.add_flat_quad(bot_pts[i], bot_pts[j], top_pts[j], top_pts[i])


def _add_octahedron(
    mb: _MeshBuilder,
    center: tuple[float, float, float],
    radius: float = 0.045,
) -> None:
    """Append an 8-sided diamond/octahedron marker centered at `center`."""
    cx, cy, cz = center
    p_top = (cx, cy, cz + radius)
    p_bot = (cx, cy, cz - radius)
    ring = [
        (cx + radius, cy, cz),
        (cx, cy + radius, cz),
        (cx - radius, cy, cz),
        (cx, cy - radius, cz),
    ]
    for i in range(4):
        j = (i + 1) % 4
        mb.add_flat_tri(ring[i], ring[j], p_top)
        mb.add_flat_tri(ring[j], ring[i], p_bot)


def _add_extruded_polygon_z(
    mb: _MeshBuilder,
    outer_2d: list[tuple[float, float]],
    holes_2d: list[list[tuple[float, float]]],
    z_bot: float,
    z_top: float,
) -> None:
    """Extrude a 2D polygon (with optional holes) along Z from z_bot to z_top."""
    poly_2d, tris = triangulate_polygon_2d(outer_2d, holes_2d)
    if not poly_2d or not tris:
        return

    top_idx = [mb.add_vertex((x, y, z_top)) for x, y in poly_2d]
    bot_idx = [mb.add_vertex((x, y, z_bot)) for x, y in poly_2d]

    for i0, i1, i2 in tris:
        mb.add_tri(top_idx[i0], top_idx[i1], top_idx[i2])
        mb.add_tri(bot_idx[i0], bot_idx[i2], bot_idx[i1])

    # Outer side walls (ensure CCW so outward normal points away from interior)
    outer_clean = _clean_ring_2d(outer_2d)
    if len(outer_clean) >= 3:
        if _signed_area_2d(outer_clean) < 0.0:
            outer_clean = list(reversed(outer_clean))
        n = len(outer_clean)
        for i in range(n):
            j = (i + 1) % n
            x0, y0 = outer_clean[i]
            x1, y1 = outer_clean[j]
            mb.add_flat_quad((x0, y0, z_bot), (x1, y1, z_bot), (x1, y1, z_top), (x0, y0, z_top))

    # Inner opening side walls (ensure CW so outward normal points into the hole)
    for h_raw in holes_2d:
        h_clean = _clean_ring_2d(h_raw)
        if len(h_clean) < 3:
            continue
        if _signed_area_2d(h_clean) > 0.0:
            h_clean = list(reversed(h_clean))
        nh = len(h_clean)
        for i in range(nh):
            j = (i + 1) % nh
            x0, y0 = h_clean[i]
            x1, y1 = h_clean[j]
            mb.add_flat_quad((x0, y0, z_bot), (x1, y1, z_bot), (x1, y1, z_top), (x0, y0, z_top))


def _add_extruded_planar_3d_polygon(
    mb: _MeshBuilder,
    pts_3d: list[tuple[float, float, float]],
    thickness: float,
) -> None:
    """Triangulate an arbitrary planar 3D polygon (e.g. vertical wall profile) and extrude ±thickness/2."""
    if len(pts_3d) < 3:
        return
    # Compute Newell normal
    nx = ny = nz = 0.0
    n_pts = len(pts_3d)
    for i in range(n_pts):
        p0 = pts_3d[i]
        p1 = pts_3d[(i + 1) % n_pts]
        nx += (p0[1] - p1[1]) * (p0[2] + p1[2])
        ny += (p0[2] - p1[2]) * (p0[0] + p1[0])
        nz += (p0[0] - p1[0]) * (p0[1] + p1[1])
    normal = _v_norm((nx, ny, nz))
    if _v_len(normal) < 1e-9:
        return

    origin = pts_3d[0]
    ref = (0.0, 0.0, 1.0) if abs(normal[2]) < 0.9 else (1.0, 0.0, 0.0)
    u = _v_norm(_v_cross(ref, normal))
    v = _v_cross(normal, u)

    pts_2d = [(_v_dot(_v_sub(p, origin), u), _v_dot(_v_sub(p, origin), v)) for p in pts_3d]
    poly_2d, tris = triangulate_polygon_2d(pts_2d)
    if not poly_2d or not tris:
        return

    half_t = thickness * 0.5
    off_pos = _v_scale(normal, half_t)
    off_neg = _v_scale(normal, -half_t)

    def _lift(xy: tuple[float, float], off: tuple[float, float, float]) -> tuple[float, float, float]:
        base = _v_add(origin, _v_add(_v_scale(u, xy[0]), _v_scale(v, xy[1])))
        return _v_add(base, off)

    pos_idx = [mb.add_vertex(_lift(xy, off_pos)) for xy in poly_2d]
    neg_idx = [mb.add_vertex(_lift(xy, off_neg)) for xy in poly_2d]

    for i0, i1, i2 in tris:
        mb.add_tri(pos_idx[i0], pos_idx[i1], pos_idx[i2])
        mb.add_tri(neg_idx[i0], neg_idx[i2], neg_idx[i1])

    ring = _clean_ring_2d(pts_2d)
    if len(ring) >= 3:
        if _signed_area_2d(ring) < 0.0:
            ring = list(reversed(ring))
        rn = len(ring)
        for i in range(rn):
            j = (i + 1) % rn
            mb.add_flat_quad(
                _lift(ring[i], off_neg),
                _lift(ring[j], off_neg),
                _lift(ring[j], off_pos),
                _lift(ring[i], off_pos),
            )


def _add_inline_mesh(mb: _MeshBuilder, raw_mesh: dict[str, Any], scale: float) -> None:
    """Convert inline IR mesh (vertices + tri/quad/ngon faces) to triangles."""
    raw_verts = raw_mesh.get("vertices") or []
    raw_faces = raw_mesh.get("faces") or []
    if len(raw_verts) < 3 or not raw_faces:
        return
    base_idx = len(mb.vertices) // 3
    for rv in raw_verts:
        mb.add_vertex(_pt3(rv, scale))
    n_verts = len(raw_verts)
    for face in raw_faces:
        if not isinstance(face, (list, tuple)) or len(face) < 3:
            continue
        f_idx = [int(i) for i in face]
        if any(i < 0 or i >= n_verts for i in f_idx):
            continue
        # Fan-triangulate triangles, quads, and convex polygons
        a = base_idx + f_idx[0]
        for k in range(1, len(f_idx) - 1):
            mb.add_tri(a, base_idx + f_idx[k], base_idx + f_idx[k + 1])


# ---------------------------------------------------------------------------
# 3D-Diff Engine
# ---------------------------------------------------------------------------


def _canonicalize_for_hash(obj: Any) -> Any:
    if isinstance(obj, bool) or obj is None:
        return obj
    if isinstance(obj, float):
        if not math.isfinite(obj):
            return None
        scaled = obj * 10000.0
        q = int(Decimal.from_float(scaled).to_integral_value(rounding=ROUND_HALF_UP))
        val = q / 10000.0
        if val == 0.0:
            return 0
        if abs(val - math.trunc(val)) < 1e-9 and abs(val) < 1e15:
            return int(math.trunc(val))
        return val
    if isinstance(obj, int):
        return obj
    if isinstance(obj, str):
        return obj
    if isinstance(obj, list):
        return [_canonicalize_for_hash(v) for v in obj]
    if isinstance(obj, dict):
        return {str(k): _canonicalize_for_hash(obj[k]) for k in sorted(obj.keys())}
    return str(obj)


def _sha256_canonical(obj: Any) -> str:
    encoded = json.dumps(_canonicalize_for_hash(obj), sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode(
        "utf-8"
    )
    return hashlib.sha256(encoded).hexdigest()


def compute_element_hashes(el: dict[str, Any]) -> tuple[str, str]:
    """Return deterministic (geom_hash_32, meta_hash_32) matching Rust bimmux-ir and C# ElementTracker."""
    geom_part = {k: v for k, v in el.items() if k not in _EXCLUDED_GEOM_HASH_KEYS}
    geom_hash = _sha256_canonical(geom_part)[:32]

    params = el.get("parameters")
    if not isinstance(params, dict):
        params = {}
    write_params: list[dict[str, Any]] = []
    anns = el.get("annotations")
    if isinstance(anns, list):
        for ann in anns:
            if isinstance(ann, dict):
                wp = ann.get("write_parameters")
                if isinstance(wp, dict) and len(wp) > 0:
                    write_params.append(wp)
    meta_hash = _sha256_canonical({"parameters": params, "write_parameters": write_params})[:32]
    return geom_hash, meta_hash


def compare_ir_scenes(curr_doc: dict[str, Any], prev_doc: dict[str, Any]) -> dict[str, Any]:
    """Compare two IR documents by sync_key and classify every element for 3D visual diff.

    Classifications:
      - added: only in curr_doc
      - modified_geom: in both, geom_hash differs
      - modified_meta: in both, geom_hash identical, meta_hash differs
      - unchanged: in both, both hashes identical
      - removed: only in prev_doc
    """
    curr_map: dict[str, dict[str, Any]] = {}
    for el in curr_doc.get("elements") or []:
        sk = str(el.get("sync_key") or "")
        if sk:
            curr_map[sk] = el

    prev_map: dict[str, dict[str, Any]] = {}
    for el in prev_doc.get("elements") or []:
        sk = str(el.get("sync_key") or "")
        if sk:
            prev_map[sk] = el

    statuses: dict[str, str] = {}
    hashes: dict[str, dict[str, str]] = {}
    summary: dict[str, int] = {
        "added": 0,
        "modified_geom": 0,
        "modified_meta": 0,
        "removed": 0,
        "unchanged": 0,
    }

    for sk, el in curr_map.items():
        cg, cm = compute_element_hashes(el)
        hashes[sk] = {"geom_hash": cg, "meta_hash": cm}
        if sk not in prev_map:
            st = "added"
        else:
            pg, pm = compute_element_hashes(prev_map[sk])
            if cg != pg:
                st = "modified_geom"
            elif cm != pm:
                st = "modified_meta"
            else:
                st = "unchanged"
        statuses[sk] = st
        summary[st] += 1

    removed_elements: list[dict[str, Any]] = []
    for sk, el in prev_map.items():
        if sk not in curr_map:
            pg, pm = compute_element_hashes(el)
            hashes[sk] = {"geom_hash": pg, "meta_hash": pm}
            statuses[sk] = "removed"
            summary["removed"] += 1
            removed_elements.append(el)

    return {
        "statuses": statuses,
        "summary": summary,
        "removed_elements": removed_elements,
        "hashes": hashes,
    }


# ---------------------------------------------------------------------------
# Element Compilation (IR -> Meter-Normalized Viewer Element)
# ---------------------------------------------------------------------------


def _build_levels_map(ir_doc: dict[str, Any], to_m: float) -> tuple[dict[str, float], list[dict[str, Any]]]:
    levels_z: dict[str, float] = {}
    levels_list: list[dict[str, Any]] = []
    seen_sk: set[str] = set()
    for el in ir_doc.get("elements") or []:
        if str(el.get("kind") or "").lower() == "level" and el.get("elevation") is not None:
            z_m = float(el["elevation"]) * to_m
            sk = str(el.get("sync_key") or "")
            name = str(el.get("name") or sk)
            if name:
                levels_z[name.lower()] = z_m
            if sk:
                levels_z[sk.lower()] = z_m
            if sk not in seen_sk:
                seen_sk.add(sk)
                levels_list.append({
                    "sync_key": sk,
                    "name": name,
                    "elevation_m": _r4(z_m),
                })
    levels_list.sort(key=lambda lv: lv["elevation_m"])
    return levels_z, levels_list


def _compute_element_bbox(
    meshes: list[dict[str, Any]],
    lines: list[list[list[float]]],
) -> tuple[list[float], list[float]] | None:
    min_x = min_y = min_z = math.inf
    max_x = max_y = max_z = -math.inf
    found = False

    for m in meshes:
        verts = m.get("vertices") or []
        for i in range(0, len(verts) - 2, 3):
            x, y, z = verts[i], verts[i + 1], verts[i + 2]
            if x < min_x:
                min_x = x
            if y < min_y:
                min_y = y
            if z < min_z:
                min_z = z
            if x > max_x:
                max_x = x
            if y > max_y:
                max_y = y
            if z > max_z:
                max_z = z
            found = True

    for seg in lines:
        for pt in seg:
            x, y, z = pt[0], pt[1], pt[2]
            if x < min_x:
                min_x = x
            if y < min_y:
                min_y = y
            if z < min_z:
                min_z = z
            if x > max_x:
                max_x = x
            if y > max_y:
                max_y = y
            if z > max_z:
                max_z = z
            found = True

    if not found:
        return None
    return ([_r4(min_x), _r4(min_y), _r4(min_z)], [_r4(max_x), _r4(max_y), _r4(max_z)])


def _extract_annotations_meta(el: dict[str, Any]) -> tuple[str, list[int] | None, list[dict[str, Any]]]:
    """Return (annotation_status, annotation_color_rgb, normalized_annotations)."""
    raw_anns = el.get("annotations") or []
    best_status = "none"
    best_rank = 0
    best_color: list[int] | None = None
    norm_anns: list[dict[str, Any]] = []

    for ann in raw_anns:
        if not isinstance(ann, dict):
            continue
        st = str(ann.get("status") or "info").lower()
        rank = _SEVERITY_RANK.get(st, 1)
        col = ann.get("color_rgb")
        valid_col = (
            [int(col[0]), int(col[1]), int(col[2])]
            if isinstance(col, list) and len(col) == 3
            else None
        )
        if rank > best_rank:
            best_rank = rank
            best_status = st
            best_color = valid_col
        elif rank == best_rank and valid_col is not None:
            best_color = valid_col
        norm_anns.append({
            "filter": str(ann.get("filter") or ""),
            "domain": str(ann.get("domain") or "custom"),
            "status": st,
            "message": str(ann.get("message") or ""),
            "color_rgb": valid_col,
            "metrics": ann.get("metrics") if isinstance(ann.get("metrics"), dict) else {},
        })

    if best_color is None:
        if best_status == "fail":
            has_clash_fail = any(
                a["domain"] == "clash" and a["status"] == "fail" for a in norm_anns
            )
            best_color = list(CLASH_FAIL_RGB) if has_clash_fail else [239, 68, 68]
        elif best_status == "warn":
            best_color = list(CLASH_WARN_RGB)

    return best_status, best_color, norm_anns


def _build_connectors_mesh(el: dict[str, Any], to_m: float) -> tuple[dict[str, Any] | None, list[dict[str, Any]]]:
    raw_conns = el.get("connectors") or []
    if not raw_conns:
        return None, []
    mb = _MeshBuilder(role="connector", opacity=0.95)
    norm_conns: list[dict[str, Any]] = []
    for c in raw_conns:
        if not isinstance(c, dict) or not c.get("point"):
            continue
        pt_m = _pt3(c["point"], to_m)
        _add_octahedron(mb, pt_m, radius=0.05)
        item = {
            "id": str(c.get("id") or ""),
            "point_m": [_r4(pt_m[0]), _r4(pt_m[1]), _r4(pt_m[2])],
            "domain": str(c.get("domain") or ""),
            "shape": str(c.get("shape") or ""),
            "flow_direction": str(c.get("flow_direction") or ""),
            "connected_to": str(c.get("connected_to") or ""),
        }
        if c.get("diameter_mm") is not None:
            item["diameter_mm"] = float(c["diameter_mm"])
        if c.get("width_mm") is not None:
            item["width_mm"] = float(c["width_mm"])
        if c.get("height_mm") is not None:
            item["height_mm"] = float(c["height_mm"])
        norm_conns.append(item)
    return mb.to_dict(), norm_conns


def _compile_element(
    el: dict[str, Any],
    *,
    to_m: float,
    levels_z: dict[str, float],
    level_min_z: float,
    gd: dict[str, Any],
    diff_status: str = "unchanged",
    v03_ctx: V03Context | None = None,
) -> dict[str, Any]:
    kind = str(el.get("kind") or "other").lower()
    sk = str(el.get("sync_key") or "")
    base_rgb, discipline, default_opacity = KIND_STYLE.get(kind, ([163, 163, 163], "other", 1.0))
    color_rgb = list(base_rgb)
    opacity = default_opacity
    material_name = str(el.get("material") or "").strip()
    layers_meta: list[dict[str, Any]] = []
    symbols_2d_world: list[dict[str, Any]] = []
    nested_children: list[dict[str, Any]] = []
    family_tier: str | None = None
    family_category = str(el.get("category") or (el.get("revit") or {}).get("category") or "")
    hosting = ""
    resolve_meta: dict[str, Any] = {}
    v03_type_params: dict[str, Any] = {}
    v03_extra_conns: list[dict[str, Any]] = []

    st_info = (
        v03_ctx.lookup_system_type(kind, str(el.get("type_name") or ""))
        if v03_ctx is not None
        else None
    )
    if st_info is not None:
        layers_meta = list(st_info.get("layers") or [])
        if not material_name and st_info.get("ext_material"):
            material_name = str(st_info["ext_material"])
    if v03_ctx is not None and material_name:
        m_info = v03_ctx.lookup_material(material_name)
        if m_info is not None:
            color_rgb = list(m_info["color_rgb"])
            opacity = float(m_info["opacity"])

    if diff_status == "removed":
        color_rgb = [239, 68, 68]
        opacity = min(opacity, 0.45)

    meshes: list[dict[str, Any]] = []
    lines: list[list[list[float]]] = []
    dimensions: dict[str, Any] = {}

    lvl_name = str(el.get("level") or "")
    lvl_z = levels_z.get(lvl_name.lower(), level_min_z)

    # --- WALL ---
    if kind == "wall":
        default_wt = float(st_info["thickness_mm"]) if (st_info and st_info.get("thickness_mm")) else float(gd["wall_thickness_mm"])
        thick_m = float(el.get("thickness_mm") or default_wt) * 0.001
        dimensions["thickness_mm"] = round(thick_m * 1000.0, 1)
        cut_wall_meshes = (
            v03_ctx.build_wall_meshes_with_openings(sk, color_rgb, opacity)
            if (v03_ctx is not None and not el.get("profile"))
            else None
        )
        if cut_wall_meshes:
            meshes.extend(cut_wall_meshes)
            hw = v03_ctx.host_walls.get(sk.lower()) if v03_ctx else None
            if hw:
                dimensions["height_mm"] = round(float(hw["height_mm"]), 1)
                dimensions["length_mm"] = round(float(hw["len_mm"]), 1)
        else:
            mb = _MeshBuilder(role="solid", opacity=opacity)
            if el.get("profile"):
                prof_pts = _tessellate_curve_loop(el["profile"], to_m, segments=12)
                _add_extruded_planar_3d_polygon(mb, prof_pts, thick_m)
            elif el.get("curve"):
                pts = _tessellate_curve(el["curve"], to_m, segments=12)
                if len(pts) >= 2:
                    base_off = float(el.get("base_offset") or 0.0) * to_m
                    top_off = float(el.get("top_offset") or 0.0) * to_m
                    base_z = (levels_z[lvl_name.lower()] if lvl_name.lower() in levels_z else pts[0][2]) + base_off
                    top_k = str(el.get("top_level") or "").lower()
                    constrained_h = ((levels_z[top_k] + top_off) - base_z) if top_k in levels_z else 0.0
                    if constrained_h > 0.01:
                        h_m = constrained_h
                    elif el.get("height") is not None:
                        h_m = float(el["height"]) * to_m
                    else:
                        h_m = float(gd["wall_default_height_mm"]) * 0.001
                    if h_m <= 0.01:
                        h_m = float(gd["wall_default_height_mm"]) * 0.001
                    dimensions["height_mm"] = round(h_m * 1000.0, 1)
                    total_len = 0.0
                    for i in range(len(pts) - 1):
                        a = (pts[i][0], pts[i][1], base_z)
                        b = (pts[i + 1][0], pts[i + 1][1], base_z)
                        total_len += _v_len(_v_sub(b, a))
                        _add_prism_segment(mb, a, b, thick_m, h_m, vertical_mode="up")
                    dimensions["length_mm"] = round(total_len * 1000.0, 1)
            m_dict = mb.to_dict()
            if m_dict:
                meshes.append(m_dict)

    # --- FLOOR / ROOF / CEILING / TOPOSOLID ---
    elif kind in ("floor", "roof", "ceiling", "toposolid"):
        thick_key = {
            "floor": "floor_thickness_mm",
            "roof": "roof_thickness_mm",
            "ceiling": "ceiling_thickness_mm",
            "toposolid": "floor_thickness_mm",
        }[kind]
        default_st_t = float(st_info["thickness_mm"]) if (st_info and st_info.get("thickness_mm")) else float(gd[thick_key])
        thick_m = float(el.get("thickness_mm") or default_st_t) * 0.001
        dimensions["thickness_mm"] = round(thick_m * 1000.0, 1)
        if el.get("boundary"):
            outer_3d = _tessellate_curve_loop(el["boundary"], to_m, segments=12)
            if len(outer_3d) >= 3:
                off_m = float(el.get("offset") or 0.0) * to_m
                # Match Rust pack_scene: avoid double-adding offset when boundary Z already encodes level + offset
                mean_z = sum(p[2] for p in outer_3d) / len(outer_3d)
                if lvl_name.lower() in levels_z:
                    lvl_z = levels_z[lvl_name.lower()]
                    target_z = lvl_z + off_m
                    if abs(mean_z) < 1e-9 or abs(mean_z - target_z) < 1e-3 or abs(mean_z - lvl_z) < 1e-3:
                        z_ref = target_z
                    else:
                        z_ref = mean_z + off_m
                else:
                    z_ref = mean_z + off_m
                # Match Revit FootPrintRoof, Rust clash engine, and bimmux_py guardrail:
                # roofs extrude UP [z_ref, z_ref + thick]; floors/ceilings/toposolids extrude DOWN.
                if kind == "roof":
                    z_bot = z_ref
                    z_top = z_ref + thick_m
                else:
                    z_top = z_ref
                    z_bot = z_ref - thick_m
                outer_2d = [(p[0], p[1]) for p in outer_3d]
                holes_2d: list[list[tuple[float, float]]] = []
                for op in el.get("openings") or []:
                    op_3d = _tessellate_curve_loop(op, to_m, segments=12)
                    if len(op_3d) >= 3:
                        holes_2d.append([(p[0], p[1]) for p in op_3d])
                mb = _MeshBuilder(role="solid", opacity=opacity)
                _add_extruded_polygon_z(mb, outer_2d, holes_2d, z_bot, z_top)
                m_dict = mb.to_dict()
                if m_dict:
                    meshes.append(m_dict)
                area_m2 = abs(_signed_area_2d(outer_2d)) - sum(abs(_signed_area_2d(h)) for h in holes_2d)
                dimensions["area_m2"] = round(max(area_m2, 0.0), 2)
                if holes_2d:
                    dimensions["openings"] = len(holes_2d)

    # --- COLUMN ---
    elif kind == "column" and el.get("base_point"):
        bp = _pt3(el["base_point"], to_m)
        cw = float(el.get("width_mm") or gd["column_width_mm"]) * 0.001
        cd = float(el.get("depth_mm") or gd["column_depth_mm"]) * 0.001
        rot = float(el.get("rotation_deg") or 0.0)
        mb = _MeshBuilder(role="solid", opacity=opacity)
        if el.get("top_point"):
            tp = _pt3(el["top_point"], to_m)
            if math.hypot(tp[0] - bp[0], tp[1] - bp[1]) > 1e-4:
                _add_prism_segment(mb, bp, tp, cw, cd, vertical_mode="centered")
                h_m = _v_len(_v_sub(tp, bp))
            else:
                z_lo, z_hi = min(bp[2], tp[2]), max(bp[2], tp[2])
                h_m = max(z_hi - z_lo, 0.05)
                _add_oriented_box(mb, bp[0], bp[1], z_lo, cw, cd, h_m, rotation_deg=rot)
        else:
            top_k = str(el.get("top_level") or "").lower()
            if el.get("height") is not None:
                h_m = float(el["height"]) * to_m
            elif top_k in levels_z and levels_z[top_k] > bp[2]:
                h_m = levels_z[top_k] - bp[2]
            else:
                h_m = float(gd["column_default_height_mm"]) * 0.001
            _add_oriented_box(mb, bp[0], bp[1], bp[2], cw, cd, h_m, rotation_deg=rot)
        dimensions.update({
            "width_mm": round(cw * 1000.0, 1),
            "depth_mm": round(cd * 1000.0, 1),
            "height_mm": round(h_m * 1000.0, 1),
        })
        m_dict = mb.to_dict()
        if m_dict:
            meshes.append(m_dict)

    # --- BEAM ---
    elif kind == "beam" and el.get("curve"):
        bw = float(el.get("width_mm") or gd["beam_width_mm"]) * 0.001
        bh = float(el.get("height_mm") or gd["beam_height_mm"]) * 0.001
        pts = _tessellate_curve(el["curve"], to_m, segments=12)
        mb = _MeshBuilder(role="solid", opacity=opacity)
        total_len = 0.0
        for i in range(len(pts) - 1):
            total_len += _v_len(_v_sub(pts[i + 1], pts[i]))
            _add_prism_segment(mb, pts[i], pts[i + 1], bw, bh, vertical_mode="down")
        dimensions.update({
            "width_mm": round(bw * 1000.0, 1),
            "height_mm": round(bh * 1000.0, 1),
            "length_mm": round(total_len * 1000.0, 1),
        })
        m_dict = mb.to_dict()
        if m_dict:
            meshes.append(m_dict)

    # --- PIPE / CONDUIT ---
    elif kind in ("pipe", "conduit") and el.get("curve"):
        default_d = gd["pipe_diameter_mm"] if kind == "pipe" else gd["conduit_diameter_mm"]
        diam_mm = float(el.get("diameter_mm") or default_d)
        insul_mm = float(el.get("insulation_mm") or 0.0)
        rad_m = (diam_mm * 0.5) * 0.001
        pts = _tessellate_curve(el["curve"], to_m, segments=12)

        mb_solid = _MeshBuilder(role="solid", opacity=opacity)
        mb_insul = _MeshBuilder(role="insulation", opacity=min(0.35, opacity)) if insul_mm > 0 else None
        ins_pts = _inset_run_ends(pts)
        total_len = 0.0
        for i in range(len(pts) - 1):
            total_len += _v_len(_v_sub(pts[i + 1], pts[i]))
            _add_cylinder_segment(mb_solid, pts[i], pts[i + 1], rad_m, segments=12)
            if mb_insul is not None:
                _add_cylinder_segment(mb_insul, ins_pts[i], ins_pts[i + 1], rad_m + insul_mm * 0.001, segments=12)

        dimensions["diameter_mm"] = round(diam_mm, 1)
        dimensions["length_mm"] = round(total_len * 1000.0, 1)
        if insul_mm > 0:
            dimensions["insulation_mm"] = round(insul_mm, 1)
        if el.get("slope") is not None:
            dimensions["slope"] = float(el["slope"])

        for mb in (mb_solid, mb_insul):
            if mb is not None:
                md = mb.to_dict()
                if md:
                    meshes.append(md)

    # --- DUCT ---
    elif kind == "duct" and el.get("curve"):
        shape = str(el.get("shape") or "rectangular").lower()
        insul_mm = float(el.get("insulation_mm") or 0.0)
        pts = _tessellate_curve(el["curve"], to_m, segments=12)
        mb_solid = _MeshBuilder(role="solid", opacity=opacity)
        mb_insul = _MeshBuilder(role="insulation", opacity=min(0.35, opacity)) if insul_mm > 0 else None
        ins_pts = _inset_run_ends(pts)
        total_len = 0.0

        if shape == "round":
            diam_mm = float(el.get("diameter_mm") or gd["duct_diameter_mm"])
            rad_m = (diam_mm * 0.5) * 0.001
            for i in range(len(pts) - 1):
                total_len += _v_len(_v_sub(pts[i + 1], pts[i]))
                _add_cylinder_segment(mb_solid, pts[i], pts[i + 1], rad_m, segments=12)
                if mb_insul is not None:
                    _add_cylinder_segment(mb_insul, ins_pts[i], ins_pts[i + 1], rad_m + insul_mm * 0.001, segments=12)
            dimensions["shape"] = "round"
            dimensions["diameter_mm"] = round(diam_mm, 1)
        else:
            w_mm = float(el.get("width_mm") or gd["duct_width_mm"])
            h_mm = float(el.get("height_mm") or gd["duct_height_mm"])
            w_m, h_m = w_mm * 0.001, h_mm * 0.001
            ins_m = insul_mm * 0.001
            for i in range(len(pts) - 1):
                total_len += _v_len(_v_sub(pts[i + 1], pts[i]))
                _add_prism_segment(mb_solid, pts[i], pts[i + 1], w_m, h_m, vertical_mode="centered")
                if mb_insul is not None:
                    _add_prism_segment(
                        mb_insul,
                        ins_pts[i],
                        ins_pts[i + 1],
                        w_m + 2.0 * ins_m,
                        h_m + 2.0 * ins_m,
                        vertical_mode="centered",
                    )
            dimensions["shape"] = shape
            dimensions["width_mm"] = round(w_mm, 1)
            dimensions["height_mm"] = round(h_mm, 1)

        dimensions["length_mm"] = round(total_len * 1000.0, 1)
        if insul_mm > 0:
            dimensions["insulation_mm"] = round(insul_mm, 1)

        for mb in (mb_solid, mb_insul):
            if mb is not None:
                md = mb.to_dict()
                if md:
                    meshes.append(md)

    # --- CABLE TRAY ---
    elif kind == "cable_tray" and el.get("curve"):
        w_mm = float(el.get("width_mm") or gd["cable_tray_width_mm"])
        h_mm = float(el.get("height_mm") or gd["cable_tray_height_mm"])
        pts = _tessellate_curve(el["curve"], to_m, segments=12)
        mb = _MeshBuilder(role="solid", opacity=opacity)
        total_len = 0.0
        for i in range(len(pts) - 1):
            total_len += _v_len(_v_sub(pts[i + 1], pts[i]))
            _add_prism_segment(mb, pts[i], pts[i + 1], w_mm * 0.001, h_mm * 0.001, vertical_mode="centered")
        dimensions.update({
            "width_mm": round(w_mm, 1),
            "height_mm": round(h_mm, 1),
            "length_mm": round(total_len * 1000.0, 1),
        })
        md = mb.to_dict()
        if md:
            meshes.append(md)

    # --- MEP EQUIPMENT / FAMILY INSTANCE / COMPONENT FAMILY / DOOR / WINDOW ---
    elif kind in ("mep_equipment", "family_instance", "component_family", "door", "window"):
        v03_built = (
            v03_ctx.compile_family_instance(el, lvl_z, color_rgb, opacity)
            if (v03_ctx is not None and kind in ("family_instance", "door", "window"))
            else None
        )
        if v03_built and v03_built.get("meshes"):
            meshes.extend(v03_built["meshes"])
            symbols_2d_world = list(v03_built.get("symbols_2d_world") or [])
            nested_children = list(v03_built.get("nested_children") or [])
            v03_extra_conns = list(v03_built.get("connectors") or [])
            dimensions.update(v03_built.get("dimensions") or {})
            if diff_status != "removed":
                color_rgb = list(v03_built["color_rgb"])
                opacity = float(v03_built["opacity"])
            family_tier = v03_built.get("family_tier")
            if v03_built.get("family_category"):
                family_category = str(v03_built["family_category"])
            hosting = str(v03_built.get("hosting") or "")
            resolve_meta = dict(v03_built.get("resolve_meta") or {})
            v03_type_params = dict(v03_built.get("type_parameters") or {})
        else:
            mb = _MeshBuilder(role="solid", opacity=opacity)
            raw_mesh = el.get("mesh") or (el.get("geometry_ref") or {}).get("fallback_mesh")
            if raw_mesh and isinstance(raw_mesh, dict) and raw_mesh.get("vertices") and raw_mesh.get("faces"):
                _add_inline_mesh(mb, raw_mesh, to_m)
            elif el.get("location"):
                loc = _pt3(el["location"], to_m)
                if kind == "mep_equipment":
                    def_w, def_d, def_h = gd["mep_equipment_size_mm"]
                else:
                    def_w, def_d, def_h = 600.0, 600.0, 1000.0
                w_mm = float(el.get("width_mm") or def_w)
                d_mm = float(el.get("depth_mm") or def_d)
                h_mm = float(el.get("height_mm") or def_h)
                rot = float(el.get("rotation_deg") or 0.0)
                _add_oriented_box(mb, loc[0], loc[1], loc[2], w_mm * 0.001, d_mm * 0.001, h_mm * 0.001, rotation_deg=rot)
                dimensions.update({
                    "width_mm": round(w_mm, 1),
                    "depth_mm": round(d_mm, 1),
                    "height_mm": round(h_mm, 1),
                })
            elif el.get("adaptive_points"):
                apts = [_pt3(p, to_m) for p in el["adaptive_points"]]
                for p in apts:
                    _add_octahedron(mb, p, radius=0.08)
                for i in range(len(apts) - 1):
                    lines.append([
                        [_r4(apts[i][0]), _r4(apts[i][1]), _r4(apts[i][2])],
                        [_r4(apts[i + 1][0]), _r4(apts[i + 1][1]), _r4(apts[i + 1][2])],
                    ])
            md = mb.to_dict()
            if md:
                meshes.append(md)

    # --- DIRECT SHAPE ---
    elif kind == "direct_shape":
        raw_mesh = el.get("mesh") or (el.get("geometry_ref") or {}).get("fallback_mesh")
        if raw_mesh and isinstance(raw_mesh, dict):
            mb = _MeshBuilder(role="solid", opacity=opacity)
            _add_inline_mesh(mb, raw_mesh, to_m)
            md = mb.to_dict()
            if md:
                meshes.append(md)

    # --- ROOM / AREA ---
    elif kind in ("room", "area"):
        mb = _MeshBuilder(role="solid", opacity=opacity)
        h_m = 2.8 if kind == "room" else 0.15
        if el.get("boundary"):
            outer_3d = _tessellate_curve_loop(el["boundary"], to_m, segments=12)
            if len(outer_3d) >= 3:
                z_bot = levels_z.get(lvl_name.lower(), outer_3d[0][2])
                outer_2d = [(p[0], p[1]) for p in outer_3d]
                _add_extruded_polygon_z(mb, outer_2d, [], z_bot, z_bot + h_m)
        elif el.get("location"):
            loc = _pt3(el["location"], to_m)
            _add_oriented_box(mb, loc[0], loc[1], loc[2], 0.8, 0.8, 0.8, rotation_deg=0.0)
        if el.get("area_m2") is not None:
            dimensions["area_m2"] = float(el["area_m2"])
        if el.get("volume_m3") is not None:
            dimensions["volume_m3"] = float(el["volume_m3"])
        md = mb.to_dict()
        if md:
            meshes.append(md)

    # --- OPENING ---
    elif kind == "opening" and el.get("boundary"):
        b_pts = _tessellate_curve_loop(el["boundary"], to_m, segments=12)
        if len(b_pts) >= 3:
            mb = _MeshBuilder(role="solid", opacity=opacity)
            _add_extruded_planar_3d_polygon(mb, b_pts, 0.25)
            md = mb.to_dict()
            if md:
                meshes.append(md)

    # --- GRID ---
    elif kind == "grid" and el.get("curve"):
        pts = _tessellate_curve(el["curve"], to_m, segments=12)
        for i in range(len(pts) - 1):
            lines.append([
                [_r4(pts[i][0]), _r4(pts[i][1]), _r4(level_min_z)],
                [_r4(pts[i + 1][0]), _r4(pts[i + 1][1]), _r4(level_min_z)],
            ])

    # --- LEVEL ---
    elif kind == "level":
        if el.get("elevation") is not None:
            dimensions["elevation_m"] = _r4(float(el["elevation"]) * to_m)

    # Winding of inline, baked and adaptive geometry comes from outside the generators above
    if kind in ("direct_shape", "component_family", "family_instance", "mep_equipment", "door", "window"):
        for md in meshes:
            _orient_closed_shells_outward(md["vertices"], md["indices"])

    # Connectors (MEP equipment, pipes, ducts, cable trays, conduits + IR v0.3 family_definition connectors)
    conn_mesh, norm_conns = _build_connectors_mesh(el, to_m)
    if conn_mesh:
        meshes.append(conn_mesh)
    if v03_extra_conns:
        norm_conns.extend(v03_extra_conns)

    merged_type_params = dict(v03_type_params)
    if isinstance(el.get("type_parameters"), dict):
        merged_type_params.update(el["type_parameters"])

    # Annotations
    ann_status, ann_color, norm_anns = _extract_annotations_meta(el)

    # Bounding box & center
    bb_pair = _compute_element_bbox(meshes, lines)
    if bb_pair:
        bmin, bmax = bb_pair
        center = [
            _r4((bmin[0] + bmax[0]) * 0.5),
            _r4((bmin[1] + bmax[1]) * 0.5),
            _r4((bmin[2] + bmax[2]) * 0.5),
        ]
        bbox_dict = {"min": bmin, "max": bmax}
    else:
        z_ref = _r4(float(el["elevation"]) * to_m) if (kind == "level" and el.get("elevation") is not None) else _r4(lvl_z)
        center = [0.0, 0.0, z_ref]
        bbox_dict = {"min": list(center), "max": list(center)}

    revit_meta = el.get("revit") if isinstance(el.get("revit"), dict) else {}
    unique_id = str(revit_meta.get("unique_id") or el.get("unique_id") or el.get("guid") or "")

    return {
        "sync_key": sk,
        "unique_id": unique_id,
        "kind": kind,
        "discipline": discipline,
        "name": str(el.get("name") or ""),
        "level": lvl_name,
        "top_level": str(el.get("top_level") or ""),
        "family_name": str(el.get("family_name") or ""),
        "type_name": str(el.get("type_name") or ""),
        "system_type": str(el.get("system_type") or ""),
        "material": material_name,
        "category": family_category,
        "hosting": hosting,
        "family_tier": family_tier,
        "resolve_meta": resolve_meta,
        "layers": layers_meta,
        "nested_children": nested_children,
        "symbols_2d_world": symbols_2d_world,
        "color_rgb": color_rgb,
        "opacity": _r4(opacity),
        "diff_status": diff_status,
        "annotation_status": ann_status,
        "annotation_color_rgb": ann_color,
        "center_m": center,
        "bbox_m": bbox_dict,
        "dimensions": dimensions,
        "connectors": norm_conns,
        "parameters": el.get("parameters") if isinstance(el.get("parameters"), dict) else {},
        "type_parameters": merged_type_params,
        "annotations": norm_anns,
        "meshes": meshes,
        "lines": lines,
    }


# ---------------------------------------------------------------------------
# Live Clash Subprocess & Paired 3D Clash Normalization
# ---------------------------------------------------------------------------


def find_bimmux_binary(bimmux_bin: str | Path | None = None) -> Path | None:
    """Locate the `bimmux` CLI executable in explicit arg, PATH, repo target, or ~/.cargo/bin."""
    if bimmux_bin is not None:
        cand = Path(bimmux_bin)
        if cand.is_file():
            return cand
        resolved = shutil.which(str(bimmux_bin))
        if resolved:
            return Path(resolved)
        return None

    repo_root = Path(__file__).resolve().parent.parent
    local_candidates = [
        repo_root / "target" / "release" / "bimmux.exe",
        repo_root / "target" / "release" / "bimmux",
        repo_root / "cli" / "target" / "release" / "bimmux.exe",
        repo_root / "cli" / "target" / "release" / "bimmux",
    ]
    for cand in local_candidates:
        if cand.is_file():
            return cand

    in_path = shutil.which("bimmux")
    if in_path:
        return Path(in_path)

    fallback_candidates = [
        Path.home() / ".cargo" / "bin" / "bimmux.exe",
        Path.home() / ".cargo" / "bin" / "bimmux",
    ]
    for cand in fallback_candidates:
        if cand.is_file():
            return cand
    return None


def run_clash_subprocess(
    ir_doc: dict[str, Any],
    *,
    base_doc: dict[str, Any] | None = None,
    no_joint_exclusions: bool = False,
    bimmux_bin: str | Path | None = None,
    timeout_s: int = 60,
) -> dict[str, Any]:
    """Run `bimmux clash --json -` (or incremental `--base`) purely in memory via stdin/stdout."""
    exe = find_bimmux_binary(bimmux_bin)
    if exe is None:
        raise RuntimeError(
            "bimmux executable not found (checked bimmux_bin, PATH, cli/target/release, and ~/.cargo/bin)."
        )

    payload_str = json.dumps(ir_doc, ensure_ascii=False)

    def _exec(cmd: list[str]) -> subprocess.CompletedProcess[str]:
        try:
            return subprocess.run(
                cmd,
                input=payload_str,
                capture_output=True,
                text=True,
                encoding="utf-8",
                shell=False,
                timeout=timeout_s,
                check=False,
            )
        except subprocess.TimeoutExpired as ex:
            raise RuntimeError(f"bimmux clash timed out after {timeout_s}s.") from ex
        except OSError as ex:
            raise RuntimeError(f"Failed to execute bimmux clash ({exe}): {ex}") from ex

    if base_doc is not None:
        with tempfile.TemporaryDirectory(prefix="bimmux_clash_") as tmpdir:
            base_file = Path(tmpdir) / "base.ir.json"
            base_file.write_text(json.dumps(base_doc, ensure_ascii=False), encoding="utf-8")
            cmd = [str(exe), "clash", "--base", str(base_file), "--incremental", "--json"]
            if no_joint_exclusions:
                cmd.append("--no-joint-exclusions")
            cmd.append("-")
            proc = _exec(cmd)
    else:
        cmd = [str(exe), "clash", "--json"]
        if no_joint_exclusions:
            cmd.append("--no-joint-exclusions")
        cmd.append("-")
        proc = _exec(cmd)

    if proc.returncode != 0:
        err_detail = (proc.stderr or proc.stdout or "").strip()
        raise RuntimeError(f"bimmux clash exited with code {proc.returncode}: {err_detail}")

    raw_out = (proc.stdout or "").strip()
    if not raw_out:
        err_detail = (proc.stderr or "").strip()
        raise RuntimeError(f"bimmux clash returned empty stdout. {err_detail}".strip())

    try:
        report = json.loads(raw_out)
    except json.JSONDecodeError as ex:
        err_detail = (proc.stderr or "").strip()
        raise RuntimeError(f"bimmux clash returned invalid JSON: {ex}. stderr={err_detail!r}") from ex

    if not isinstance(report, dict):
        raise RuntimeError("bimmux clash output must be a JSON object.")
    return report


def run_pack_scene_subprocess(
    ir_doc: dict[str, Any],
    *,
    y_up: bool = False,
    crease_deg: float = 32.0,
    no_rebase: bool = False,
    force_rebase: bool = False,
    bimmux_bin: str | Path | None = None,
    timeout_s: int = 60,
) -> bytes:
    """Invoke `bimmux pack-scene - --out -` to compile IR JSON into zero-copy BPV1 binary bytes."""
    exe = find_bimmux_binary(bimmux_bin)
    if exe is None:
        raise FileNotFoundError(
            "bimmux CLI binary not found (install bimmux in PATH, build cli/target/release/bimmux, or set BIMMUX_BIN)."
        )

    cmd = [
        str(exe),
        "pack-scene",
        "-",
        "--out",
        "-",
        "--crease-deg",
        f"{float(crease_deg):.2f}",
    ]
    if y_up:
        cmd.append("--y-up")
    if no_rebase:
        cmd.append("--no-rebase")
    if force_rebase:
        cmd.append("--force-rebase")

    payload = json.dumps(ir_doc, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
    proc = subprocess.run(
        cmd,
        input=payload,
        capture_output=True,
        shell=False,
        timeout=timeout_s,
        check=False,
    )
    if proc.returncode != 0:
        err_text = (proc.stderr or b"").decode("utf-8", errors="replace").strip()
        raise RuntimeError(f"bimmux pack-scene failed (rc={proc.returncode}): {err_text[:400]}")
    data = proc.stdout or b""
    if len(data) < 104 or data[:4] != b"BPV1":
        raise RuntimeError(f"bimmux pack-scene returned invalid BPV1 payload ({len(data)} bytes).")
    return data


def _is_vec3(val: Any) -> bool:
    return isinstance(val, (list, tuple)) and len(val) == 3 and all(isinstance(x, (int, float)) for x in val)


def _bbox_intersection_or_midpoint(
    el_a: dict[str, Any] | None,
    el_b: dict[str, Any] | None,
) -> tuple[list[float], dict[str, list[float]]]:
    """Compute collision 3D point and bbox (in meters) from two viewer elements' bounding boxes."""
    if el_a is not None and el_b is not None:
        a_min, a_max = el_a["bbox_m"]["min"], el_a["bbox_m"]["max"]
        b_min, b_max = el_b["bbox_m"]["min"], el_b["bbox_m"]["max"]
        i_min = [max(float(a_min[k]), float(b_min[k])) for k in range(3)]
        i_max = [min(float(a_max[k]), float(b_max[k])) for k in range(3)]
        if i_min[0] <= i_max[0] + 1e-6 and i_min[1] <= i_max[1] + 1e-6 and i_min[2] <= i_max[2] + 1e-6:
            mn = [_r4(min(i_min[k], i_max[k])) for k in range(3)]
            mx = [_r4(max(i_min[k], i_max[k])) for k in range(3)]
            pt = [_r4((mn[k] + mx[k]) * 0.5) for k in range(3)]
            return pt, {"min": mn, "max": mx}
        ca = el_a["center_m"]
        cb = el_b["center_m"]
        pt = [_r4((float(ca[k]) + float(cb[k])) * 0.5) for k in range(3)]
        mn = [_r4(min(float(a_min[k]), float(b_min[k]))) for k in range(3)]
        mx = [_r4(max(float(a_max[k]), float(b_max[k]))) for k in range(3)]
        return pt, {"min": mn, "max": mx}

    ref = el_a if el_a is not None else el_b
    if ref is not None:
        pt = [_r4(float(c)) for c in ref["center_m"]]
        return pt, {
            "min": [_r4(float(c)) for c in ref["bbox_m"]["min"]],
            "max": [_r4(float(c)) for c in ref["bbox_m"]["max"]],
        }
    return [0.0, 0.0, 0.0], {"min": [0.0, 0.0, 0.0], "max": [0.0, 0.0, 0.0]}


def _clash_finding_severity(
    finding: dict[str, Any],
    hard_err_mm: float,
    *,
    forced_severity: str | None = None,
) -> str:
    if forced_severity in ("fail", "warn"):
        return forced_severity
    raw_sev = str(finding.get("severity") or "").strip().lower()
    if raw_sev in ("critical", "error", "fail"):
        return "fail"
    ctype = str(finding.get("clash_type") or "hard").strip().lower()
    pen_mm = float(finding.get("penetration_mm") or 0.0)
    if ctype in ("duplicate", "containment"):
        return "fail"
    if ctype == "hard" and pen_mm >= hard_err_mm:
        return "fail"
    return "warn"


def _finalize_clashes_list(raw_pairs: dict[tuple[str, str, str], dict[str, Any]]) -> list[dict[str, Any]]:
    clashes = list(raw_pairs.values())
    clashes.sort(
        key=lambda c: (
            0 if c["severity"] == "fail" else 1,
            -float(c["penetration_mm"]),
            c["sync_key_a"],
            c["sync_key_b"],
            c["clash_type"],
        )
    )
    for idx, c in enumerate(clashes):
        c["id"] = f"CL-{idx + 1:03d}"
    return clashes


def _upsert_clash_pair(
    pairs: dict[tuple[str, str, str], dict[str, Any]],
    entry: dict[str, Any],
) -> None:
    sk_a = entry["sync_key_a"]
    sk_b = entry["sync_key_b"]
    pair_key = (min(sk_a, sk_b), max(sk_a, sk_b), entry["clash_type"])
    existing = pairs.get(pair_key)
    if existing is None:
        pairs[pair_key] = entry
        return
    new_rank = _SEVERITY_RANK.get(entry["severity"], 0)
    old_rank = _SEVERITY_RANK.get(existing["severity"], 0)
    if new_rank > old_rank or (new_rank == old_rank and entry["penetration_mm"] > existing["penetration_mm"]):
        pairs[pair_key] = entry


def _extract_clashes_from_report(
    clash_report: dict[str, Any],
    el_by_sk: dict[str, dict[str, Any]],
    gd: dict[str, Any],
) -> tuple[list[dict[str, Any]], dict[str, Any]]:
    """Normalize a Rust `ClashReport` or `IncrementalClashReport` into `(clashes, clash_status)`."""
    hard_err_mm = float(gd.get("hard_clash_error_penetration_mm", 15.0))
    is_incremental = (
        ("errors" in clash_report or "warnings" in clash_report)
        and "clashes" not in clash_report
    )

    finding_items: list[tuple[dict[str, Any], str | None]] = []
    if is_incremental:
        for f in clash_report.get("errors") or []:
            if isinstance(f, dict):
                finding_items.append((f, "fail"))
        for f in clash_report.get("warnings") or []:
            if isinstance(f, dict):
                finding_items.append((f, "warn"))
        excluded_joints = int(clash_report.get("excluded_joints") or 0)
        elapsed_ms = round(float(clash_report.get("elapsed_ms") or 0.0), 2)
        engine = str(clash_report.get("engine") or "parry3d-f64 + rstar + rayon (incremental)")
    else:
        summary = clash_report.get("summary") if isinstance(clash_report.get("summary"), dict) else {}
        for f in clash_report.get("clashes") or []:
            if isinstance(f, dict):
                finding_items.append((f, None))
        excluded_joints = int(summary.get("excluded_joints") or clash_report.get("excluded_joints") or 0)
        elapsed_ms = round(float(summary.get("elapsed_ms") or clash_report.get("elapsed_ms") or 0.0), 2)
        engine = str(summary.get("engine") or clash_report.get("engine") or "parry3d-f64 + rstar + rayon")

    pairs: dict[tuple[str, str, str], dict[str, Any]] = {}
    for f, forced_sev in finding_items:
        ref_a = f.get("element_a") if isinstance(f.get("element_a"), dict) else {}
        ref_b = f.get("element_b") if isinstance(f.get("element_b"), dict) else {}
        sk_a = str(ref_a.get("sync_key") or ref_a.get("id") or "")
        sk_b = str(ref_b.get("sync_key") or ref_b.get("id") or "")
        el_a = el_by_sk.get(sk_a)
        el_b = el_by_sk.get(sk_b)
        kind_a = str(ref_a.get("kind") or (el_a["kind"] if el_a else "") or "")
        kind_b = str(ref_b.get("kind") or (el_b["kind"] if el_b else "") or "")
        clash_type = str(f.get("clash_type") or "hard").strip().lower()
        pen_mm = round(float(f.get("penetration_mm") or 0.0), 2)
        sev = _clash_finding_severity(f, hard_err_mm, forced_severity=forced_sev)

        fallback_pt, fallback_bbox = _bbox_intersection_or_midpoint(el_a, el_b)
        loc_mm = f.get("location_mm")
        if _is_vec3(loc_mm):
            point_m = [_r4(float(loc_mm[k]) / 1000.0) for k in range(3)]
        else:
            point_m = fallback_pt

        bmin_mm = f.get("bbox_min_mm")
        bmax_mm = f.get("bbox_max_mm")
        if _is_vec3(bmin_mm) and _is_vec3(bmax_mm):
            bbox_m = {
                "min": [_r4(float(bmin_mm[k]) / 1000.0) for k in range(3)],
                "max": [_r4(float(bmax_mm[k]) / 1000.0) for k in range(3)],
            }
        else:
            bbox_m = fallback_bbox

        msg = str(f.get("message") or f"{clash_type.title()} clash between {sk_a} and {sk_b}.")
        _upsert_clash_pair(
            pairs,
            {
                "id": "",
                "sync_key_a": sk_a,
                "sync_key_b": sk_b,
                "kind_a": kind_a,
                "kind_b": kind_b,
                "clash_type": clash_type,
                "severity": sev,
                "penetration_mm": pen_mm,
                "point_m": point_m,
                "bbox_m": bbox_m,
                "message": msg,
            },
        )

    clashes = _finalize_clashes_list(pairs)
    errors = sum(1 for c in clashes if c["severity"] == "fail")
    warnings = sum(1 for c in clashes if c["severity"] == "warn")
    clash_status = {
        "checked": True,
        "total": len(clashes),
        "errors": errors,
        "warnings": warnings,
        "excluded_joints": excluded_joints,
        "elapsed_ms": elapsed_ms,
        "engine": engine,
    }
    return clashes, clash_status


def _extract_clashes_from_ir(
    ir_doc: dict[str, Any],
    compiled_elements: list[dict[str, Any]],
    el_by_sk: dict[str, dict[str, Any]],
) -> tuple[list[dict[str, Any]], dict[str, Any]]:
    """Synthesize deduplicated `clashes[]` and `clash_status` from pre-annotated IR diagnostics/annotations."""
    checked = False
    excluded_joints = 0
    elapsed_ms = 0.0
    engine = ""

    raw_diags = ir_doc.get("diagnostics") if isinstance(ir_doc.get("diagnostics"), list) else []
    for diag in raw_diags:
        if not isinstance(diag, dict):
            continue
        flt = str(diag.get("filter") or "").strip().lower()
        code = str(diag.get("code") or "").strip().upper()
        if flt == "bimmux-clash" or code == "CLASH_SUMMARY":
            checked = True
            metrics = diag.get("metrics") if isinstance(diag.get("metrics"), dict) else {}
            if "excluded_joints" in metrics:
                excluded_joints = int(metrics.get("excluded_joints") or 0)
            if "elapsed_ms" in metrics:
                elapsed_ms = round(float(metrics.get("elapsed_ms") or 0.0), 2)
            engine = str(metrics.get("engine") or engine or "ir-annotations")

    pairs: dict[tuple[str, str, str], dict[str, Any]] = {}
    for cel in compiled_elements:
        sk = cel["sync_key"]
        for ann in cel["annotations"]:
            dom = str(ann.get("domain") or "").lower()
            flt = str(ann.get("filter") or "").lower()
            if dom != "clash" and flt != "bimmux-clash":
                continue
            checked = True
            if not engine:
                engine = "ir-annotations"
            st = str(ann.get("status") or "info").lower()
            if st not in ("fail", "warn"):
                continue
            metrics = ann.get("metrics") if isinstance(ann.get("metrics"), dict) else {}
            other_sk = str(metrics.get("other_sync_key") or "").strip()
            clash_type = str(metrics.get("clash_kind") or metrics.get("clash_type") or "hard").strip().lower()
            pen_mm = round(float(metrics.get("penetration_mm") or 0.0), 2)

            if other_sk and other_sk != sk:
                sk_a, sk_b = sorted((sk, other_sk))
            else:
                sk_a, sk_b = sk, other_sk

            el_a = el_by_sk.get(sk_a)
            el_b = el_by_sk.get(sk_b) if sk_b else None
            kind_a = str(el_a["kind"] if el_a else "")
            kind_b = str(el_b["kind"] if el_b else "")

            pt_m, bbox_m = _bbox_intersection_or_midpoint(el_a, el_b)
            if _is_vec3(metrics.get("location_mm")):
                loc_mm = metrics["location_mm"]
                pt_m = [_r4(float(loc_mm[k]) / 1000.0) for k in range(3)]
            elif _is_vec3(metrics.get("point_m")):
                p_raw = metrics["point_m"]
                pt_m = [_r4(float(p_raw[k])) for k in range(3)]

            msg = str(ann.get("message") or f"{clash_type.title()} clash between {sk_a} and {sk_b or 'element'}.")
            _upsert_clash_pair(
                pairs,
                {
                    "id": "",
                    "sync_key_a": sk_a,
                    "sync_key_b": sk_b,
                    "kind_a": kind_a,
                    "kind_b": kind_b,
                    "clash_type": clash_type,
                    "severity": st,
                    "penetration_mm": pen_mm,
                    "point_m": pt_m,
                    "bbox_m": bbox_m,
                    "message": msg,
                },
            )

    clashes = _finalize_clashes_list(pairs)
    errors = sum(1 for c in clashes if c["severity"] == "fail")
    warnings = sum(1 for c in clashes if c["severity"] == "warn")
    clash_status = {
        "checked": checked,
        "total": len(clashes),
        "errors": errors,
        "warnings": warnings,
        "excluded_joints": excluded_joints,
        "elapsed_ms": elapsed_ms,
        "engine": engine,
    }
    return clashes, clash_status


def _apply_clash_overlay_to_elements(
    clashes: list[dict[str, Any]],
    el_by_sk: dict[str, dict[str, Any]],
) -> None:
    """Enrich involved viewer elements with clash annotation_status, color_rgb, and synthetic annotations."""
    for c in clashes:
        sev = c["severity"]
        col = list(CLASH_FAIL_RGB) if sev == "fail" else list(CLASH_WARN_RGB)
        new_rank = _SEVERITY_RANK.get(sev, 0)
        sk_a = c["sync_key_a"]
        sk_b = c["sync_key_b"]
        targets = [(sk_a, sk_b)]
        if sk_b and sk_b != sk_a:
            targets.append((sk_b, sk_a))

        for sk_self, sk_other in targets:
            cel = el_by_sk.get(sk_self)
            if cel is None:
                continue

            already_present = any(
                str(a.get("domain") or "").lower() == "clash"
                and str((a.get("metrics") or {}).get("other_sync_key") or "") == sk_other
                and str((a.get("metrics") or {}).get("clash_kind") or "hard").lower() == c["clash_type"]
                for a in cel["annotations"]
            )
            if not already_present:
                cel["annotations"].append({
                    "filter": "bimmux-clash",
                    "domain": "clash",
                    "status": sev,
                    "message": c["message"],
                    "color_rgb": list(col),
                    "metrics": {
                        "clash_id": c["id"],
                        "clash_kind": c["clash_type"],
                        "penetration_mm": c["penetration_mm"],
                        "other_sync_key": sk_other,
                        "point_m": list(c["point_m"]),
                    },
                })

            cur_rank = _SEVERITY_RANK.get(str(cel.get("annotation_status") or "none").lower(), 0)
            if new_rank > cur_rank:
                cel["annotation_status"] = sev
                cel["annotation_color_rgb"] = list(col)
            elif new_rank == cur_rank:
                cel["annotation_color_rgb"] = list(col)


# ---------------------------------------------------------------------------
# Public API
# ---------------------------------------------------------------------------


def ir_to_viewer_scene(
    ir_doc: dict[str, Any],
    *,
    compare_doc: dict[str, Any] | None = None,
    clash_report: dict[str, Any] | None = None,
    title: str | None = None,
    default_mode: str | None = None,
) -> dict[str, Any]:
    """Compile a Scene/BIM IR v0.1/v0.2 document into a meter-normalized ViewerScenePayload."""
    gd = GEOMETRY_DEFAULTS
    units = str(ir_doc.get("units") or "mm").lower()
    to_m = 0.001 if units == "mm" else 1.0

    levels_z, levels_list = _build_levels_map(ir_doc, to_m)

    # Merge levels from compare_doc if any removed elements rely on them
    prev_to_m = to_m
    if compare_doc is not None:
        prev_units = str(compare_doc.get("units") or "mm").lower()
        prev_to_m = 0.001 if prev_units == "mm" else 1.0
        prev_levels_z, _ = _build_levels_map(compare_doc, prev_to_m)
        for k, v in prev_levels_z.items():
            levels_z.setdefault(k, v)

    level_min_z = min(levels_z.values()) if levels_z else 0.0

    diff_result = compare_ir_scenes(ir_doc, compare_doc) if compare_doc is not None else None
    diff_statuses = diff_result["statuses"] if diff_result else {}

    v03_ctx = V03Context(
        ir_doc,
        to_m,
        levels_z,
        default_wall_thick_mm=float(gd["wall_thickness_mm"]),
    )
    prev_v03_ctx = (
        V03Context(
            compare_doc,
            prev_to_m,
            levels_z,
            default_wall_thick_mm=float(gd["wall_thickness_mm"]),
        )
        if compare_doc is not None
        else None
    )

    compiled_elements: list[dict[str, Any]] = []
    for el in ir_doc.get("elements") or []:
        if not isinstance(el, dict):
            continue
        sk = str(el.get("sync_key") or "")
        st = diff_statuses.get(sk, "unchanged")
        compiled_elements.append(
            _compile_element(
                el,
                to_m=to_m,
                levels_z=levels_z,
                level_min_z=level_min_z,
                gd=gd,
                diff_status=st,
                v03_ctx=v03_ctx,
            )
        )

    if diff_result is not None:
        for rem_el in diff_result["removed_elements"]:
            compiled_elements.append(
                _compile_element(
                    rem_el,
                    to_m=prev_to_m,
                    levels_z=levels_z,
                    level_min_z=level_min_z,
                    gd=gd,
                    diff_status="removed",
                    v03_ctx=prev_v03_ctx,
                )
            )

    # Compute overall scene XY/Z bounding box from non-level elements first
    s_min = [math.inf, math.inf, math.inf]
    s_max = [-math.inf, -math.inf, -math.inf]
    has_geom = False
    for cel in compiled_elements:
        if cel["kind"] == "level":
            continue
        if not cel["meshes"] and not cel["lines"]:
            continue
        bmin = cel["bbox_m"]["min"]
        bmax = cel["bbox_m"]["max"]
        for k in range(3):
            if bmin[k] < s_min[k]:
                s_min[k] = bmin[k]
            if bmax[k] > s_max[k]:
                s_max[k] = bmax[k]
        has_geom = True

    if not has_geom:
        z_lo = min((lv["elevation_m"] for lv in levels_list), default=0.0)
        z_hi = max((lv["elevation_m"] for lv in levels_list), default=3.0)
        s_min = [0.0, 0.0, z_lo]
        s_max = [10.0, 10.0, max(z_hi, z_lo + 3.0)]

    # Emit subtle XY footprint boundary lines for each level element
    pad = max(1.0, min(3.0, max(s_max[0] - s_min[0], s_max[1] - s_min[1]) * 0.08))
    lx0, lx1 = _r4(s_min[0] - pad), _r4(s_max[0] + pad)
    ly0, ly1 = _r4(s_min[1] - pad), _r4(s_max[1] + pad)
    for cel in compiled_elements:
        if cel["kind"] == "level":
            z_m = _r4(cel["dimensions"].get("elevation_m", cel["center_m"][2]))
            cel["lines"] = [
                [[lx0, ly0, z_m], [lx1, ly0, z_m]],
                [[lx1, ly0, z_m], [lx1, ly1, z_m]],
                [[lx1, ly1, z_m], [lx0, ly1, z_m]],
                [[lx0, ly1, z_m], [lx0, ly0, z_m]],
            ]
            cel["bbox_m"] = {"min": [lx0, ly0, z_m], "max": [lx1, ly1, z_m]}
            cel["center_m"] = [_r4((lx0 + lx1) * 0.5), _r4((ly0 + ly1) * 0.5), z_m]
            if z_m < s_min[2]:
                s_min[2] = z_m
            if z_m > s_max[2]:
                s_max[2] = z_m

    # Paired 3D clash normalization & optional live clash_report overlay
    el_by_sk: dict[str, dict[str, Any]] = {
        cel["sync_key"]: cel for cel in compiled_elements if cel.get("sync_key")
    }
    if clash_report is not None:
        clashes, clash_status = _extract_clashes_from_report(clash_report, el_by_sk, gd)
        _apply_clash_overlay_to_elements(clashes, el_by_sk)
    else:
        clashes, clash_status = _extract_clashes_from_ir(ir_doc, compiled_elements, el_by_sk)

    clash_point_lookup: dict[tuple[str, str, str], list[float]] = {}
    for c in clashes:
        k_pair = (min(c["sync_key_a"], c["sync_key_b"]), max(c["sync_key_a"], c["sync_key_b"]), c["clash_type"])
        clash_point_lookup[k_pair] = list(c["point_m"])

    # Extract flat issues list & summaries
    issues: list[dict[str, Any]] = []
    by_kind: dict[str, int] = {}
    by_discipline: dict[str, int] = {}
    by_level: dict[str, int] = {}
    issue_counts = {"fail": 0, "warn": 0, "total": 0}
    annotations_fail = 0
    annotations_warn = 0

    for cel in compiled_elements:
        k = cel["kind"]
        d = cel["discipline"]
        lv = cel["level"] or "(none)"
        by_kind[k] = by_kind.get(k, 0) + 1
        by_discipline[d] = by_discipline.get(d, 0) + 1
        by_level[lv] = by_level.get(lv, 0) + 1

        if cel["annotation_status"] == "fail":
            annotations_fail += 1
        elif cel["annotation_status"] == "warn":
            annotations_warn += 1

        for ann in cel["annotations"]:
            st = ann["status"]
            if st in ("fail", "warn"):
                default_col = (
                    list(CLASH_FAIL_RGB)
                    if (st == "fail" and ann["domain"] == "clash")
                    else ([239, 68, 68] if st == "fail" else list(CLASH_WARN_RGB))
                )
                col = ann["color_rgb"] or default_col
                metrics = ann["metrics"] if isinstance(ann["metrics"], dict) else {}
                pt_m = list(cel["center_m"])
                if _is_vec3(metrics.get("point_m")):
                    pt_m = [_r4(float(x)) for x in metrics["point_m"]]
                elif ann["domain"] == "clash" and metrics.get("other_sync_key"):
                    other_sk = str(metrics["other_sync_key"])
                    ctype = str(metrics.get("clash_kind") or "hard").lower()
                    k_pair = (min(cel["sync_key"], other_sk), max(cel["sync_key"], other_sk), ctype)
                    if k_pair in clash_point_lookup:
                        pt_m = list(clash_point_lookup[k_pair])
                issues.append({
                    "sync_key": cel["sync_key"],
                    "domain": ann["domain"],
                    "filter": ann["filter"],
                    "status": st,
                    "message": ann["message"] or f"{ann['domain']}: {st}",
                    "color_rgb": col,
                    "point_m": pt_m,
                    "metrics": ann["metrics"],
                })
                issue_counts[st] += 1
                issue_counts["total"] += 1

    issues.sort(key=lambda it: (-_SEVERITY_RANK.get(it["status"], 0), it["sync_key"], it["domain"]))

    has_diff = compare_doc is not None
    has_annotations = (
        bool(issues)
        or bool(clashes)
        or any(cel["annotation_status"] != "none" for cel in compiled_elements)
    )

    valid_modes = {"kind", "annotations", "diff", "level"}
    if default_mode and default_mode.lower() in valid_modes:
        resolved_mode = default_mode.lower()
    elif has_diff:
        resolved_mode = "diff"
    elif clash_status["errors"] > 0 or annotations_fail > 0:
        resolved_mode = "annotations"
    else:
        resolved_mode = "kind"

    source_id = str((ir_doc.get("source") or {}).get("id") or "")
    resolved_title = title or (f"bimmux · {source_id}" if source_id else "bimmux 3D Viewer")

    bbox_m = {
        "min": [_r4(s_min[0]), _r4(s_min[1]), _r4(s_min[2])],
        "max": [_r4(s_max[0]), _r4(s_max[1]), _r4(s_max[2])],
        "center": [
            _r4((s_min[0] + s_max[0]) * 0.5),
            _r4((s_min[1] + s_max[1]) * 0.5),
            _r4((s_min[2] + s_max[2]) * 0.5),
        ],
        "size": [
            _r4(s_max[0] - s_min[0]),
            _r4(s_max[1] - s_min[1]),
            _r4(s_max[2] - s_min[2]),
        ],
    }

    diff_summary = (
        dict(diff_result["summary"])
        if diff_result is not None
        else {
            "added": 0,
            "modified_geom": 0,
            "modified_meta": 0,
            "removed": 0,
            "unchanged": len(compiled_elements),
        }
    )

    return {
        "viewer_schema_version": VIEWER_SCHEMA_VERSION,
        "title": resolved_title,
        "units_source": units,
        "units_scene": "m",
        "default_mode": resolved_mode,
        "has_diff": has_diff,
        "has_annotations": has_annotations,
        "clash_status": clash_status,
        "clashes": clashes,
        "bbox_m": bbox_m,
        "levels": levels_list,
        "summary": {
            "total": len(compiled_elements),
            "by_kind": by_kind,
            "by_discipline": by_discipline,
            "by_level": by_level,
            "diff": diff_summary,
            "issues": issue_counts,
            "annotations_fail": annotations_fail,
            "annotations_warn": annotations_warn,
        },
        "issues": issues,
        "elements": compiled_elements,
        "diagnostics": ir_doc.get("diagnostics") if isinstance(ir_doc.get("diagnostics"), list) else [],
        "v03": v03_ctx.build_v03_summary(ir_doc, compiled_elements),
    }


def _safe_json_for_html_script(obj: Any) -> str:
    """Serialize JSON safely for embedding inside a <script> tag (prevents </script> injection)."""
    raw = json.dumps(obj, ensure_ascii=False, separators=(",", ":"))
    return (
        raw.replace("</", "<\\/")
        .replace("<!--", "<\\!--")
        .replace("\u2028", "\\u2028")
        .replace("\u2029", "\\u2029")
    )


def render_viewer_html(
    scene_payload: dict[str, Any] | None = None,
    *,
    api_url: str | None = None,
    bin_api_url: str | None = None,
    webgpu_asset_url: str | None = None,
    clash_api_url: str | None = None,
    watch_poll_ms: int = 0,
    title: str | None = None,
    embedded_mode: bool = False,
) -> str:
    """Render the self-contained interactive 3D HTML viewer from viewer_template.html."""
    template_path = Path(__file__).with_name("viewer_template.html")
    tpl = template_path.read_text(encoding="utf-8")

    effective_title = (
        title
        or (scene_payload.get("title") if isinstance(scene_payload, dict) else None)
        or "bimmux 3D Viewer"
    )
    config = {
        "scene": scene_payload,
        "apiUrl": api_url,
        "binApiUrl": bin_api_url,
        "webgpuAssetUrl": webgpu_asset_url,
        "clashApiUrl": clash_api_url,
        "watchPollMs": int(watch_poll_ms or 0),
        "embeddedMode": bool(embedded_mode),
        "title": effective_title,
    }
    config_json = _safe_json_for_html_script(config)
    replacement = f'<script id="bimmux-bootstrap" type="application/json">{config_json}</script>'

    if _BOOTSTRAP_MARKER in tpl:
        rendered = tpl.replace(_BOOTSTRAP_MARKER, replacement, 1)
    elif _BOOTSTRAP_TAG_RE.search(tpl):
        rendered = _BOOTSTRAP_TAG_RE.sub(lambda _m: replacement, tpl, count=1)
    elif "__BIMMUX_BOOTSTRAP__" in tpl:
        rendered = tpl.replace("__BIMMUX_BOOTSTRAP__", replacement, 1)
    else:
        raise RuntimeError("viewer_template.html is missing the bimmux-bootstrap placeholder.")

    rendered = rendered.replace("__BIMMUX_TITLE__", html.escape(str(effective_title), quote=True))
    return rendered
