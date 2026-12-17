#!/usr/bin/env python3
"""bimpipe-audit: Deterministic 3D spatial & topology sanity checker ('calipers' for AI agents).

Reads Scene/BIM IR v0.1/v0.2 JSON from stdin (or file), checks for common 3D modeling defects
(floating elements, Z-gaps to slabs, unclosed wall corners, duplicates, 3D clashes, invalid
slab/opening loops, clear height violations, BIM-ready & MEP guardrails, and geometric deltas
vs --prev), appends structured annotations[] with exact 3D defect coordinates, and writes
enriched IR to stdout (or --report).
"""

from __future__ import annotations

import argparse
import json
import math
import re
import sys
from pathlib import Path
from typing import Any

import numpy as np
import shapely.geometry as sg

STATUS_RGB = {
    "fail": [234, 67, 53],
    "warn": [245, 166, 35],
    "ok": [76, 183, 130],
}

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


def load_geometry_defaults(path: Path | None = None) -> dict[str, Any]:
    """Load offline geometry defaults & guardrail thresholds from schema/geometry-defaults.json."""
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

VALID_PROFILES = ("standard", "bim-ready")
MAX_ORIGIN_DISTANCE_M = float(GEOMETRY_DEFAULTS["large_coord_max_m"])
MIN_SEGMENT_LENGTH_MM = float(GEOMETRY_DEFAULTS["short_segment_min_mm"])
MIN_SEGMENT_LENGTH_M = MIN_SEGMENT_LENGTH_MM / 1000.0
LOOP_CLOSURE_MAX_GAP_MM = float(GEOMETRY_DEFAULTS["loop_closure_max_gap_mm"])
LOOP_CLOSURE_MAX_GAP_M = LOOP_CLOSURE_MAX_GAP_MM / 1000.0

WALL_THICKNESS_M = float(GEOMETRY_DEFAULTS["wall_thickness_mm"]) / 1000.0
WALL_DEFAULT_HEIGHT_MM = float(GEOMETRY_DEFAULTS["wall_default_height_mm"])
FLOOR_THICKNESS_M = float(GEOMETRY_DEFAULTS["floor_thickness_mm"]) / 1000.0
ROOF_THICKNESS_M = float(GEOMETRY_DEFAULTS["roof_thickness_mm"]) / 1000.0
CEILING_THICKNESS_M = float(GEOMETRY_DEFAULTS["ceiling_thickness_mm"]) / 1000.0
COLUMN_WIDTH_M = float(GEOMETRY_DEFAULTS["column_width_mm"]) / 1000.0
COLUMN_DEPTH_M = float(GEOMETRY_DEFAULTS["column_depth_mm"]) / 1000.0
COLUMN_DEFAULT_HEIGHT_MM = float(GEOMETRY_DEFAULTS["column_default_height_mm"])
BEAM_WIDTH_M = float(GEOMETRY_DEFAULTS["beam_width_mm"]) / 1000.0
BEAM_HEIGHT_M = float(GEOMETRY_DEFAULTS["beam_height_mm"]) / 1000.0
PIPE_DIAMETER_M = float(GEOMETRY_DEFAULTS["pipe_diameter_mm"]) / 1000.0
DUCT_WIDTH_M = float(GEOMETRY_DEFAULTS["duct_width_mm"]) / 1000.0
DUCT_HEIGHT_M = float(GEOMETRY_DEFAULTS["duct_height_mm"]) / 1000.0
DUCT_DIAMETER_M = float(GEOMETRY_DEFAULTS["duct_diameter_mm"]) / 1000.0
CABLE_TRAY_WIDTH_M = float(GEOMETRY_DEFAULTS["cable_tray_width_mm"]) / 1000.0
CABLE_TRAY_HEIGHT_M = float(GEOMETRY_DEFAULTS["cable_tray_height_mm"]) / 1000.0
CONDUIT_DIAMETER_M = float(GEOMETRY_DEFAULTS["conduit_diameter_mm"]) / 1000.0
MEP_EQUIPMENT_SIZE_M: tuple[float, float, float] = (
    float(GEOMETRY_DEFAULTS["mep_equipment_size_mm"][0]) / 1000.0,
    float(GEOMETRY_DEFAULTS["mep_equipment_size_mm"][1]) / 1000.0,
    float(GEOMETRY_DEFAULTS["mep_equipment_size_mm"][2]) / 1000.0,
)

MEP_LINEAR_KINDS = frozenset({"pipe", "duct", "cable_tray", "conduit"})
MEP_KINDS = frozenset({"pipe", "duct", "cable_tray", "conduit", "mep_equipment"})
_FLOAT_EPS_M = 1e-9

_UUID_RE = re.compile(
    r"(?:^|[/:_.-])[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}(?:$|[/:_.-])",
    re.IGNORECASE,
)
_HEX32_RE = re.compile(r"(?:^|[/:_.-])[0-9a-f]{32}(?:$|[/:_.-])", re.IGNORECASE)
_GENERIC_AUTONAME_RE = re.compile(
    r"^(obj|mesh|box|cube|body|solid|brep|item|group|component|layer|elem|element|unnamed|default)[_.\-\s]?\d+$",
    re.IGNORECASE,
)

NATIVE_DIRECT_SHAPE_CATEGORIES: dict[str, str] = {
    "ost_walls": "wall",
    "walls": "wall",
    "wall": "wall",
    "ost_floors": "floor",
    "floors": "floor",
    "floor": "floor",
    "ost_roofs": "roof",
    "roofs": "roof",
    "roof": "roof",
    "ost_ceilings": "ceiling",
    "ceilings": "ceiling",
    "ceiling": "ceiling",
    "ost_columns": "column",
    "ost_structuralcolumns": "column",
    "columns": "column",
    "structural columns": "column",
    "column": "column",
    "ost_structuralframing": "beam",
    "structural framing": "beam",
    "beams": "beam",
    "beam": "beam",
}

_HOSTED_INSERT_CATS = {"ost_doors", "ost_windows", "doors", "windows"}
_HOSTED_INSERT_WORD_RE = re.compile(r"(?:^|[^a-z])(?:doors?|windows?)(?:$|[^a-z])", re.IGNORECASE)
_HOSTED_INSERT_CAMEL_RE = re.compile(r"(?<!out)(?:Door|Window)")
_HOSTED_INSERT_RU_RE = re.compile(r"(?:двер|окн|окон)", re.IGNORECASE)

TYPE_NAME_REQUIRED_KINDS = {"wall", "floor", "roof", "ceiling", "column", "beam", "family_instance"}
FAMILY_NAME_REQUIRED_KINDS = {"column", "beam", "family_instance"}

_DEFAULT_HINTS: dict[str, str] = {
    "TINY_ELEMENT": "Verify wall segment length; merge or remove sliver walls below 100 mm.",
    "FLOATING_ELEMENT": "Snap element base elevation to its declared level or specify an intentional base_offset / support.",
    "CLEAR_HEIGHT": "Increase wall height or top_level elevation to meet the 2400 mm architectural clear height.",
    "SLAB_GEOMETRY": f"Ensure slab boundary and opening loops are closed (< {LOOP_CLOSURE_MAX_GAP_MM:g} mm gap), non-self-intersecting, and openings lie strictly inside the parent boundary.",
    "Z_GAP_TO_SLAB": "Bind wall top_level to the overhead slab level or extend wall height to close the vertical Z-gap.",
    "CLASH_3D": "Trim wall top or bind top_level to the overhead slab so it does not protrude through the slab.",
    "DUPLICATE_OVERLAP": "Remove duplicate or overlapping element definitions sharing the same footprint.",
    "WALL_CORNER_GAP": "Extend or trim wall centerlines so endpoints meet cleanly axis-to-axis at corners and T-junctions.",
}


def _non_empty_str(val: Any) -> bool:
    return isinstance(val, str) and bool(val.strip())


def _as_point3_m(val: Any, scale: float) -> np.ndarray | None:
    if not isinstance(val, (list, tuple)) or len(val) not in (2, 3):
        return None
    if any(isinstance(c, bool) or not isinstance(c, (int, float)) for c in val):
        return None
    x = float(val[0]) * scale
    y = float(val[1]) * scale
    z = float(val[2]) * scale if len(val) == 3 else 0.0
    if not (math.isfinite(x) and math.isfinite(y) and math.isfinite(z)):
        return None
    return np.array([x, y, z], dtype=float)


def _iter_curve_points_m(curve: dict[str, Any], base_path: str, scale: float) -> list[tuple[str, np.ndarray]]:
    pts: list[tuple[str, np.ndarray]] = []
    for field in ("start", "mid", "end", "center"):
        pt = _as_point3_m(curve.get(field), scale)
        if pt is not None:
            pts.append((f"{base_path}.{field}", pt))
    for ci, cp in enumerate(curve.get("control_points") or []):
        pt = _as_point3_m(cp, scale)
        if pt is not None:
            pts.append((f"{base_path}.control_points[{ci}]", pt))
    return pts


def _iter_loop_points_m(loop: Any, base_path: str, scale: float) -> list[tuple[str, np.ndarray]]:
    pts: list[tuple[str, np.ndarray]] = []
    if not isinstance(loop, list):
        return pts
    for si, item in enumerate(loop):
        if isinstance(item, dict):
            pts.extend(_iter_curve_points_m(item, f"{base_path}[{si}]", scale))
        else:
            pt = _as_point3_m(item, scale)
            if pt is not None:
                pts.append((f"{base_path}[{si}]", pt))
    return pts


def _iter_element_points_m(el: dict[str, Any], idx: int, scale: float) -> list[tuple[str, np.ndarray]]:
    base = f"$.elements[{idx}]"
    pts: list[tuple[str, np.ndarray]] = []

    for field in ("start", "end", "center", "base", "base_point", "top", "top_point", "location"):
        pt = _as_point3_m(el.get(field), scale)
        if pt is not None:
            pts.append((f"{base}.{field}", pt))

    curve = el.get("curve")
    if isinstance(curve, dict):
        pts.extend(_iter_curve_points_m(curve, f"{base}.curve", scale))

    for loop_field in ("boundary", "profile"):
        if isinstance(el.get(loop_field), list):
            pts.extend(_iter_loop_points_m(el[loop_field], f"{base}.{loop_field}", scale))

    for multi_loop_field in ("openings", "sub_divisions"):
        loops = el.get(multi_loop_field)
        if isinstance(loops, list):
            for oi, sub in enumerate(loops):
                pts.extend(_iter_loop_points_m(sub, f"{base}.{multi_loop_field}[{oi}]", scale))

    for pts_field in ("adaptive_points", "points", "polyline"):
        arr = el.get(pts_field)
        if isinstance(arr, list):
            for pi, p in enumerate(arr):
                pt = _as_point3_m(p, scale)
                if pt is not None:
                    pts.append((f"{base}.{pts_field}[{pi}]", pt))

    mesh = el.get("mesh")
    if isinstance(mesh, dict) and isinstance(mesh.get("vertices"), list):
        for vi, v in enumerate(mesh["vertices"]):
            pt = _as_point3_m(v, scale)
            if pt is not None:
                pts.append((f"{base}.mesh.vertices[{vi}]", pt))

    geom_ref = el.get("geometry_ref")
    if isinstance(geom_ref, dict):
        fb = geom_ref.get("fallback_mesh")
        if isinstance(fb, dict) and isinstance(fb.get("vertices"), list):
            for vi, v in enumerate(fb["vertices"]):
                pt = _as_point3_m(v, scale)
                if pt is not None:
                    pts.append((f"{base}.geometry_ref.fallback_mesh.vertices[{vi}]", pt))

    bbox = el.get("bbox")
    if isinstance(bbox, dict):
        for bk in ("min", "max"):
            pt = _as_point3_m(bbox.get(bk), scale)
            if pt is not None:
                pts.append((f"{base}.bbox.{bk}", pt))
    elif isinstance(bbox, list):
        for bi, bv in enumerate(bbox):
            pt = _as_point3_m(bv, scale)
            if pt is not None:
                pts.append((f"{base}.bbox[{bi}]", pt))

    connectors = el.get("connectors")
    if isinstance(connectors, list):
        for ci, conn in enumerate(connectors):
            if isinstance(conn, dict):
                pt = _as_point3_m(conn.get("point"), scale)
                if pt is not None:
                    pts.append((f"{base}.connectors[{ci}].point", pt))

    return pts


def _arc_length_m(p0: np.ndarray, pm: np.ndarray, p1: np.ndarray) -> float:
    d1 = float(np.linalg.norm(pm - p0))
    d2 = float(np.linalg.norm(p1 - pm))
    chord = float(np.linalg.norm(p1 - p0))
    area2 = float(np.linalg.norm(np.cross(pm - p0, p1 - p0)))
    if area2 <= 1e-12 or d1 <= 1e-12 or d2 <= 1e-12 or chord <= 1e-12:
        return d1 + d2
    radius = (d1 * d2 * chord) / (2.0 * area2)
    a1 = 2.0 * math.asin(min(1.0, d1 / (2.0 * radius)))
    a2 = 2.0 * math.asin(min(1.0, d2 / (2.0 * radius)))
    return radius * (a1 + a2)


def _check_curve_short_segments(curve: dict[str, Any], path: str, scale: float) -> list[tuple[str, float, np.ndarray]]:
    out: list[tuple[str, float, np.ndarray]] = []
    ct = str(curve.get("type") or "").lower()
    if ct == "line":
        p0 = _as_point3_m(curve.get("start"), scale)
        p1 = _as_point3_m(curve.get("end"), scale)
        if p0 is not None and p1 is not None:
            length_m = float(np.linalg.norm(p1 - p0))
            if length_m < MIN_SEGMENT_LENGTH_M - _FLOAT_EPS_M:
                out.append((path, length_m, (p0 + p1) * 0.5))
    elif ct == "arc":
        p0 = _as_point3_m(curve.get("start"), scale)
        pm = _as_point3_m(curve.get("mid"), scale)
        p1 = _as_point3_m(curve.get("end"), scale)
        if p0 is not None and p1 is not None:
            chord = float(np.linalg.norm(p1 - p0))
            arc_len = _arc_length_m(p0, pm, p1) if pm is not None else chord
            eff_len = min(arc_len, chord)
            if eff_len < MIN_SEGMENT_LENGTH_M - _FLOAT_EPS_M:
                loc = pm if pm is not None else (p0 + p1) * 0.5
                out.append((path, eff_len, loc))
    elif ct == "nurbs":
        raw_cps = curve.get("control_points") or []
        cps = [pt for pt in (_as_point3_m(p, scale) for p in raw_cps) if pt is not None]
        if len(cps) >= 2:
            poly_len = sum(float(np.linalg.norm(cps[k + 1] - cps[k])) for k in range(len(cps) - 1))
            if poly_len < MIN_SEGMENT_LENGTH_M - _FLOAT_EPS_M:
                out.append((path, poly_len, (cps[0] + cps[-1]) * 0.5))
    return out


def _check_loop_short_segments(loop: Any, loop_path: str, scale: float) -> list[tuple[str, float, np.ndarray]]:
    out: list[tuple[str, float, np.ndarray]] = []
    if not isinstance(loop, list) or not loop:
        return out
    if isinstance(loop[0], dict):
        for si, seg in enumerate(loop):
            if isinstance(seg, dict):
                out.extend(_check_curve_short_segments(seg, f"{loop_path}[{si}]", scale))
        return out

    pts = [_as_point3_m(p, scale) for p in loop]
    if len(pts) < 2 or any(p is None for p in pts):
        return out
    valid_pts: list[np.ndarray] = [p for p in pts if p is not None]
    explicit_close = len(valid_pts) >= 3 and bool(np.allclose(valid_pts[0], valid_pts[-1], atol=1e-9))
    edge_count = len(valid_pts) - 1 if explicit_close else len(valid_pts)
    for ei in range(edge_count):
        pa = valid_pts[ei]
        pb = valid_pts[(ei + 1) % len(valid_pts)]
        length_m = float(np.linalg.norm(pb - pa))
        if length_m < MIN_SEGMENT_LENGTH_M - _FLOAT_EPS_M:
            out.append((f"{loop_path}[{ei}]", length_m, (pa + pb) * 0.5))
    return out


def _classify_non_deterministic_key(sync_key: str) -> str | None:
    sk = sync_key.strip()
    if not sk:
        return "empty_sync_key"
    if _UUID_RE.search(sk) or _HEX32_RE.search(sk):
        return "uuid_or_hex_guid"
    if _GENERIC_AUTONAME_RE.match(sk):
        return "generic_auto_name"
    # Also inspect the leaf segment after '/' or ':' (e.g. 'blender:Scene/Cube.001')
    leaf = re.split(r"[/:]", sk)[-1]
    if leaf and _GENERIC_AUTONAME_RE.match(leaf):
        return "generic_auto_name"
    return None


def _looks_like_hosted_insert(el: dict[str, Any]) -> bool:
    raw_cat = el.get("category") or (el.get("revit") or {}).get("category") or ""
    if isinstance(raw_cat, str) and raw_cat.strip().lower() in _HOSTED_INSERT_CATS:
        return True
    candidates = [
        raw_cat,
        el.get("family_name") or "",
        el.get("type_name") or "",
        el.get("sync_key") or "",
        el.get("name") or "",
    ]
    for raw in candidates:
        if not isinstance(raw, str) or not raw.strip():
            continue
        if (
            _HOSTED_INSERT_WORD_RE.search(raw)
            or _HOSTED_INSERT_CAMEL_RE.search(raw)
            or _HOSTED_INSERT_RU_RE.search(raw)
        ):
            return True
    return False


def levels_map_m(elements: list[dict[str, Any]], scale: float) -> dict[str, float]:
    out: dict[str, float] = {}
    for el in elements:
        if el.get("kind") == "level":
            z = float(el.get("elevation", 0.0)) * scale
            if el.get("name"):
                out[str(el["name"]).lower()] = z
            if el.get("sync_key"):
                out[str(el["sync_key"]).lower()] = z
    return out


def curve_pts_m(curve: dict[str, Any], scale: float) -> list[np.ndarray]:
    if not isinstance(curve, dict):
        return []
    ct = (curve.get("type") or "").lower()
    if ct == "line":
        return [np.array(curve["start"], dtype=float) * scale, np.array(curve["end"], dtype=float) * scale]
    if ct == "arc":
        return [
            np.array(curve["start"], dtype=float) * scale,
            np.array(curve["mid"], dtype=float) * scale,
            np.array(curve["end"], dtype=float) * scale,
        ]
    if ct == "nurbs":
        return [np.array(p, dtype=float) * scale for p in curve.get("control_points", [])]
    return []


def element_bbox_m(el: dict[str, Any], levels_z: dict[str, float], scale: float, units: str) -> tuple[np.ndarray, np.ndarray] | None:
    kind = (el.get("kind") or "").lower()
    pts: list[np.ndarray] = []

    if kind == "wall":
        cpts = curve_pts_m(el.get("curve") or {}, scale)
        if len(cpts) < 2:
            return None
        z_curve = float(cpts[0][2])
        z0 = levels_z.get(str(el.get("level", "")).lower(), z_curve)
        # Preserve actual curve Z if offset/floating intentionally/accidentally
        if abs(z_curve - z0) > 0.005 and el.get("base_offset") is None:
            z0 = z_curve
        z0 += float(el.get("base_offset", 0.0)) * scale
        tk = str(el.get("top_level") or "").lower()
        if tk in levels_z and el.get("height") is None:
            z1 = levels_z[tk] + float(el.get("top_offset", 0.0)) * scale
        else:
            default_wall_h = WALL_DEFAULT_HEIGHT_MM if units == "mm" else (WALL_DEFAULT_HEIGHT_MM / 1000.0)
            h_m = float(el.get("height", default_wall_h)) * scale
            z1 = z0 + h_m
        half_w = WALL_THICKNESS_M * 0.5
        for p in cpts:
            pts.append(np.array([p[0] - half_w, p[1] - half_w, z0]))
            pts.append(np.array([p[0] + half_w, p[1] + half_w, z1]))

    elif kind in ("floor", "roof", "ceiling"):
        for seg in el.get("boundary") or []:
            pts.extend(curve_pts_m(seg, scale))
        if not pts:
            return None
        z_lvl = levels_z.get(str(el.get("level", "")).lower(), float(pts[0][2])) + float(el.get("offset", 0.0)) * scale
        slab_thick_m = {
            "floor": FLOOR_THICKNESS_M,
            "roof": ROOF_THICKNESS_M,
            "ceiling": CEILING_THICKNESS_M,
        }.get(kind, FLOOR_THICKNESS_M)
        arr = np.vstack(pts)
        return np.array([arr[:, 0].min(), arr[:, 1].min(), z_lvl - slab_thick_m]), np.array([arr[:, 0].max(), arr[:, 1].max(), z_lvl])

    elif kind == "column":
        raw_base = el.get("base_point") if el.get("base_point") is not None else el.get("base")
        p0 = _as_point3_m(raw_base, scale)
        if p0 is None:
            return None
        tk = str(el.get("top_level") or "").lower()
        raw_top = el.get("top_point") if el.get("top_point") is not None else el.get("top")
        p1_explicit = _as_point3_m(raw_top, scale)
        if p1_explicit is not None:
            p1 = p1_explicit
        elif tk in levels_z:
            p1 = np.array([p0[0], p0[1], levels_z[tk]], dtype=float)
        else:
            default_col_h = COLUMN_DEFAULT_HEIGHT_MM if units == "mm" else (COLUMN_DEFAULT_HEIGHT_MM / 1000.0)
            p1 = np.array([p0[0], p0[1], p0[2] + float(el.get("height", default_col_h)) * scale])
        half_w = COLUMN_WIDTH_M * 0.5
        half_d = COLUMN_DEPTH_M * 0.5
        return np.array([min(p0[0], p1[0]) - half_w, min(p0[1], p1[1]) - half_d, min(p0[2], p1[2])]), np.array(
            [max(p0[0], p1[0]) + half_w, max(p0[1], p1[1]) + half_d, max(p0[2], p1[2])]
        )

    elif kind == "beam":
        cpts = curve_pts_m(el.get("curve") or {}, scale)
        if len(cpts) < 2:
            return None
        arr = np.vstack(cpts)
        half_w = BEAM_WIDTH_M * 0.5
        return arr.min(axis=0) - np.array([half_w, half_w, BEAM_HEIGHT_M]), arr.max(axis=0) + np.array([half_w, half_w, 0.0])

    elif kind in MEP_LINEAR_KINDS:
        cpts = curve_pts_m(el.get("curve") or {}, scale)
        if len(cpts) < 2:
            p0 = _as_point3_m(el.get("start"), scale)
            p1 = _as_point3_m(el.get("end"), scale)
            if p0 is not None and p1 is not None:
                cpts = [p0, p1]
        if len(cpts) < 2:
            return None
        arr = np.vstack(cpts)
        insul_m = float(el.get("insulation_mm") or 0.0) / 1000.0
        if kind == "pipe":
            r_m = (float(el.get("diameter_mm")) / 1000.0 if el.get("diameter_mm") is not None else PIPE_DIAMETER_M) * 0.5 + insul_m
            pad = np.array([r_m, r_m, r_m])
        elif kind == "conduit":
            r_m = (float(el.get("diameter_mm")) / 1000.0 if el.get("diameter_mm") is not None else CONDUIT_DIAMETER_M) * 0.5
            pad = np.array([r_m, r_m, r_m])
        elif kind == "duct":
            shape = str(el.get("shape") or "rectangular").lower()
            if shape == "round":
                r_m = (float(el.get("diameter_mm")) / 1000.0 if el.get("diameter_mm") is not None else DUCT_DIAMETER_M) * 0.5 + insul_m
                pad = np.array([r_m, r_m, r_m])
            else:
                hw = (float(el.get("width_mm")) / 1000.0 if el.get("width_mm") is not None else DUCT_WIDTH_M) * 0.5 + insul_m
                hh = (float(el.get("height_mm")) / 1000.0 if el.get("height_mm") is not None else DUCT_HEIGHT_M) * 0.5 + insul_m
                pad = np.array([hw, hw, hh])
        else:  # cable_tray
            hw = (float(el.get("width_mm")) / 1000.0 if el.get("width_mm") is not None else CABLE_TRAY_WIDTH_M) * 0.5
            hh = (float(el.get("height_mm")) / 1000.0 if el.get("height_mm") is not None else CABLE_TRAY_HEIGHT_M) * 0.5
            pad = np.array([hw, hw, hh])
        return arr.min(axis=0) - pad, arr.max(axis=0) + pad

    elif kind == "mep_equipment":
        p = _as_point3_m(el.get("location"), scale)
        if p is None:
            return None
        def_w, def_d, def_h = MEP_EQUIPMENT_SIZE_M
        w_m = float(el.get("width_mm")) / 1000.0 if el.get("width_mm") is not None else def_w
        d_m = float(el.get("depth_mm")) / 1000.0 if el.get("depth_mm") is not None else def_d
        h_m = float(el.get("height_mm")) / 1000.0 if el.get("height_mm") is not None else def_h
        return np.array([p[0] - w_m * 0.5, p[1] - d_m * 0.5, p[2]]), np.array(
            [p[0] + w_m * 0.5, p[1] + d_m * 0.5, p[2] + h_m]
        )

    elif kind == "direct_shape":
        m = el.get("mesh") or (el.get("geometry_ref") or {}).get("fallback_mesh")
        if m and m.get("vertices"):
            arr = np.array(m["vertices"], dtype=float) * scale
            return arr.min(axis=0), arr.max(axis=0)
        return None

    elif kind == "family_instance":
        if el.get("adaptive_points"):
            arr = np.array(el["adaptive_points"], dtype=float) * scale
            return arr.min(axis=0), arr.max(axis=0)
        if el.get("location"):
            p = np.array(el["location"], dtype=float) * scale
            return p - 0.25, p + 0.25
        return None

    else:
        return None

    arr = np.vstack(pts)
    return arr.min(axis=0), arr.max(axis=0)


def loop_to_polygon_2d(loop: list[dict[str, Any]], scale: float) -> tuple[sg.Polygon | None, float]:
    """Return (shapely Polygon, endpoint closure gap in meters)."""
    pts: list[tuple[float, float]] = []
    segs = [curve_pts_m(seg, scale) for seg in loop]
    segs = [s for s in segs if len(s) >= 2]
    if not segs:
        return None, 0.0
    max_gap = 0.0
    for i, s in enumerate(segs):
        nxt = segs[(i + 1) % len(segs)]
        gap = float(np.linalg.norm(s[-1][:2] - nxt[0][:2]))
        max_gap = max(max_gap, gap)
        for p in s[:-1]:
            pts.append((float(p[0]), float(p[1])))
    if len(pts) < 3:
        return None, max_gap
    return sg.Polygon(pts), max_gap


def point_near_segment_2d(p: np.ndarray, a: np.ndarray, b: np.ndarray, tol: float) -> bool:
    ab = b[:2] - a[:2]
    L2 = float(np.dot(ab, ab))
    if L2 < 1e-9:
        return float(np.linalg.norm(p[:2] - a[:2])) <= tol
    t = max(0.0, min(1.0, float(np.dot(p[:2] - a[:2], ab)) / L2))
    proj = a[:2] + t * ab
    return float(np.linalg.norm(p[:2] - proj)) <= tol


def audit_scene(
    doc: dict[str, Any],
    prev_doc: dict[str, Any] | None = None,
    profile: str = "standard",
) -> dict[str, Any]:
    if profile not in VALID_PROFILES:
        raise ValueError(f"Unsupported profile '{profile}'; expected one of {VALID_PROFILES}.")

    units = (doc.get("units") or "mm").lower()
    scale = 1.0 if units == "m" else 0.001
    inv_scale = 1.0 / scale
    elements = doc.get("elements") or []
    levels_z = levels_map_m(elements, scale)
    sorted_level_zs = sorted(set(levels_z.values()))
    el_idx_by_id: dict[int, int] = {id(el): idx for idx, el in enumerate(elements)}

    def to_doc_pt(pt_m: np.ndarray) -> list[float]:
        return [round(float(v) * inv_scale, 2) for v in pt_m]

    defects: list[dict[str, Any]] = []
    bboxes: dict[str, tuple[np.ndarray, np.ndarray]] = {}

    def default_loc_m(el: dict[str, Any]) -> np.ndarray | None:
        sk_ = str(el.get("sync_key", ""))
        if sk_ in bboxes:
            return (bboxes[sk_][0] + bboxes[sk_][1]) * 0.5
        for field in ("location", "base_point", "base", "start", "center"):
            pt = _as_point3_m(el.get(field), scale)
            if pt is not None:
                return pt
        curve = el.get("curve")
        if isinstance(curve, dict):
            pt = _as_point3_m(curve.get("start"), scale)
            if pt is not None:
                return pt
        return None

    def record(
        el: dict[str, Any],
        code: str,
        severity: str,
        loc_m: np.ndarray | None,
        message: str,
        metrics: dict[str, Any] | None = None,
        *,
        path: str | None = None,
        hint: str | None = None,
    ) -> None:
        sk_ = str(el.get("sync_key", ""))
        el_idx = el_idx_by_id.get(id(el))
        resolved_path = path if path is not None else (f"$.elements[{el_idx}]" if el_idx is not None else "$.elements")
        resolved_hint = hint if hint is not None else _DEFAULT_HINTS.get(code, "")
        resolved_loc_m = loc_m if loc_m is not None else default_loc_m(el)
        loc_doc = to_doc_pt(resolved_loc_m) if resolved_loc_m is not None else None

        item = {
            "sync_key": sk_,
            "kind": el.get("kind", ""),
            "code": code,
            "status": severity,
            "path": resolved_path,
            "hint": resolved_hint,
            "location": loc_doc,
            "message": message,
            "metrics": metrics or {},
        }
        defects.append(item)

        vis: dict[str, Any] = {
            "defect_code": code,
            "label_text": f"{code}",
        }
        if loc_doc is not None:
            vis["location"] = loc_doc
            vis["label_point"] = loc_doc

        el.setdefault("annotations", []).append(
            {
                "filter": "bimpipe-audit",
                "domain": "clash",
                "status": severity,
                "code": code,
                "path": resolved_path,
                "hint": resolved_hint,
                "metrics": metrics or {},
                "message": f"[{code}] {message}",
                "color_rgb": STATUS_RGB[severity],
                "visualization": vis,
            }
        )

    # Collect geometry summaries
    walls: list[dict[str, Any]] = []
    slabs: list[dict[str, Any]] = []
    columns: list[dict[str, Any]] = []
    beams: list[dict[str, Any]] = []
    total_wall_len_m = 0.0
    total_floor_area_m2 = 0.0

    for el in elements:
        sk = el.get("sync_key", "")
        kind = (el.get("kind") or "").lower()
        bb = element_bbox_m(el, levels_z, scale, units)
        if bb is not None:
            bboxes[sk] = bb

        if kind == "wall":
            cpts = curve_pts_m(el.get("curve") or {}, scale)
            if len(cpts) >= 2:
                p0, p1 = cpts[0], cpts[-1]
                L = float(np.linalg.norm(p1[:2] - p0[:2]))
                total_wall_len_m += L
                lvl_key = str(el.get("level", "")).lower()
                lvl_z = levels_z.get(lvl_key)
                base_z = float(p0[2]) + float(el.get("base_offset", 0.0)) * scale
                tk = str(el.get("top_level") or "").lower()
                if tk in levels_z and el.get("height") is None:
                    top_z = levels_z[tk] + float(el.get("top_offset", 0.0)) * scale
                else:
                    default_wall_h = WALL_DEFAULT_HEIGHT_MM if units == "mm" else (WALL_DEFAULT_HEIGHT_MM / 1000.0)
                    h_m = float(el.get("height", default_wall_h)) * scale
                    top_z = (lvl_z if lvl_z is not None else base_z) + float(el.get("base_offset", 0.0)) * scale + h_m

                walls.append({"el": el, "p0": p0, "p1": p1, "L": L, "base_z": base_z, "top_z": top_z, "lvl_z": lvl_z})

                # Check tiny wall
                if L < 0.10:
                    record(el, "TINY_ELEMENT", "warn", (p0 + p1) * 0.5, f"Wall length {L*1000:.0f}mm is below 100mm minimum.", {"length_mm": round(L * 1000, 1)})

                # Check floating wall base vs declared level
                if lvl_z is not None and abs(float(p0[2]) - lvl_z) > 0.05 and float(el.get("base_offset", 0.0)) == 0.0:
                    dz_mm = round((float(p0[2]) - lvl_z) * 1000.0, 1)
                    record(
                        el,
                        "FLOATING_ELEMENT",
                        "fail",
                        np.array([(p0[0] + p1[0]) * 0.5, (p0[1] + p1[1]) * 0.5, float(p0[2])]),
                        f"Wall curve Z={p0[2]*1000:.0f}mm differs from level '{el.get('level')}' (Z={lvl_z*1000:.0f}mm) by {dz_mm:+.0f}mm.",
                        {"z_delta_mm": dz_mm},
                    )

                # Clear height check
                wall_h = top_z - (lvl_z if lvl_z is not None else base_z)
                if 0.0 < wall_h < 2.4:
                    record(
                        el,
                        "CLEAR_HEIGHT",
                        "warn",
                        np.array([(p0[0] + p1[0]) * 0.5, (p0[1] + p1[1]) * 0.5, top_z]),
                        f"Wall height {wall_h*1000:.0f}mm is below 2400mm architectural clear height.",
                        {"height_mm": round(wall_h * 1000, 1)},
                    )

        elif kind in ("floor", "roof", "ceiling"):
            poly, gap = loop_to_polygon_2d(el.get("boundary") or [], scale)
            z_lvl = levels_z.get(str(el.get("level", "")).lower(), 0.0) + float(el.get("offset", 0.0)) * scale
            ctr = np.array([poly.centroid.x, poly.centroid.y, z_lvl]) if poly is not None else np.array([0.0, 0.0, z_lvl])
            if gap > LOOP_CLOSURE_MAX_GAP_M + _FLOAT_EPS_M:
                record(el, "SLAB_GEOMETRY", "fail", ctr, f"Slab boundary loop has open gap of {gap*1000:.1f}mm.", {"gap_mm": round(gap * 1000, 1)})
            if poly is not None:
                if not poly.is_valid:
                    record(el, "SLAB_GEOMETRY", "fail", ctr, "Slab boundary polygon is self-intersecting / invalid.", {})
                else:
                    area_m2 = float(poly.area)
                    if kind == "floor":
                        total_floor_area_m2 += area_m2
                    # Validate inner openings
                    for oi, op in enumerate(el.get("openings") or []):
                        op_poly, op_gap = loop_to_polygon_2d(op, scale)
                        if op_poly is not None:
                            if op_gap > LOOP_CLOSURE_MAX_GAP_M + _FLOAT_EPS_M or not op_poly.is_valid:
                                record(el, "SLAB_GEOMETRY", "fail", ctr, f"Opening #{oi} loop is invalid or unclosed (gap={op_gap*1000:.1f}mm).", {})
                            elif not poly.contains(op_poly.buffer(-0.01)):
                                record(el, "SLAB_GEOMETRY", "fail", np.array([op_poly.centroid.x, op_poly.centroid.y, z_lvl]), f"Opening #{oi} lies outside parent slab boundary.", {})
                            elif kind == "floor":
                                total_floor_area_m2 -= float(op_poly.area)
                    slabs.append({"el": el, "poly": poly, "z": z_lvl, "kind": kind})

        elif kind == "column":
            raw_base = el.get("base_point") if el.get("base_point") is not None else el.get("base")
            p0 = _as_point3_m(raw_base, scale)
            if p0 is not None:
                lvl_z = levels_z.get(str(el.get("level", "")).lower())
                tk = str(el.get("top_level") or "").lower()
                raw_top = el.get("top_point") if el.get("top_point") is not None else el.get("top")
                p1_explicit = _as_point3_m(raw_top, scale)
                if p1_explicit is not None:
                    p1 = p1_explicit
                else:
                    default_col_h = COLUMN_DEFAULT_HEIGHT_MM if units == "mm" else (COLUMN_DEFAULT_HEIGHT_MM / 1000.0)
                    z_top = levels_z[tk] if tk in levels_z else (p0[2] + float(el.get("height", default_col_h)) * scale)
                    p1 = np.array([p0[0], p0[1], z_top], dtype=float)
                columns.append({"el": el, "p0": p0, "p1": p1})
                if lvl_z is not None and abs(p0[2] - lvl_z) > 0.05:
                    dz_mm = round((p0[2] - lvl_z) * 1000.0, 1)
                    record(
                        el,
                        "FLOATING_ELEMENT",
                        "fail",
                        p0,
                        f"Column base Z={p0[2]*1000:.0f}mm floats {dz_mm:+.0f}mm off level '{el.get('level')}' (Z={lvl_z*1000:.0f}mm).",
                        {"z_delta_mm": dz_mm},
                    )

        elif kind == "beam":
            cpts = curve_pts_m(el.get("curve") or {}, scale)
            if len(cpts) >= 2:
                beams.append({"el": el, "p0": cpts[0], "p1": cpts[-1]})

    # 1. Check Z-gaps between wall tops and overhead floor/roof slabs
    for w in walls:
        mid_xy = sg.Point((w["p0"][0] + w["p1"][0]) * 0.5, (w["p0"][1] + w["p1"][1]) * 0.5)
        for s in slabs:
            if s["z"] <= w["base_z"] + 0.5:
                continue
            if s["poly"].buffer(0.25).contains(mid_xy):
                gap_m = s["z"] - w["top_z"]
                if 0.02 <= gap_m <= 1.2:
                    record(
                        w["el"],
                        "Z_GAP_TO_SLAB",
                        "warn",
                        np.array([mid_xy.x, mid_xy.y, w["top_z"]]),
                        f"Wall top (Z={w['top_z']*1000:.0f}mm) stops {gap_m*1000:.0f}mm short of overhead {s['kind']} '{s['el']['sync_key']}' (Z={s['z']*1000:.0f}mm).",
                        {"z_gap_mm": round(gap_m * 1000, 1), "slab_sync_key": s["el"]["sync_key"]},
                    )
                elif gap_m < -0.15:
                    record(
                        w["el"],
                        "CLASH_3D",
                        "warn",
                        np.array([mid_xy.x, mid_xy.y, s["z"]]),
                        f"Wall top (Z={w['top_z']*1000:.0f}mm) protrudes {-gap_m*1000:.0f}mm above overhead {s['kind']} '{s['el']['sync_key']}' (Z={s['z']*1000:.0f}mm).",
                        {"protrusion_mm": round(-gap_m * 1000, 1)},
                    )
                break

    # 2. Check wall corner micro-gaps (15mm .. 450mm) and exact/near duplicates
    for i in range(len(walls)):
        wi = walls[i]
        for j in range(i + 1, len(walls)):
            wj = walls[j]
            if abs(wi["base_z"] - wj["base_z"]) > 0.5:
                continue
            # Duplicate overlap check
            d_same = max(float(np.linalg.norm(wi["p0"][:2] - wj["p0"][:2])), float(np.linalg.norm(wi["p1"][:2] - wj["p1"][:2])))
            d_rev = max(float(np.linalg.norm(wi["p0"][:2] - wj["p1"][:2])), float(np.linalg.norm(wi["p1"][:2] - wj["p0"][:2])))
            if min(d_same, d_rev) < 0.15:
                mid = (wi["p0"] + wi["p1"]) * 0.5
                mid[2] = (wi["base_z"] + wi["top_z"]) * 0.5
                record(
                    wj["el"],
                    "DUPLICATE_OVERLAP",
                    "fail",
                    mid,
                    f"Wall overlaps almost identically with '{wi['el']['sync_key']}' (offset {min(d_same, d_rev)*1000:.0f}mm).",
                    {"other_sync_key": wi["el"]["sync_key"], "offset_mm": round(min(d_same, d_rev) * 1000, 1)},
                )
                continue

            # Corner gap check between any pair of endpoints
            for pa in (wi["p0"], wi["p1"]):
                for pb in (wj["p0"], wj["p1"]):
                    dist = float(np.linalg.norm(pa[:2] - pb[:2]))
                    if 0.015 < dist <= 0.45:
                        # Ensure neither endpoint already cleanly meets the other wall along its body
                        if not point_near_segment_2d(pa, wj["p0"], wj["p1"], 0.015) and not point_near_segment_2d(pb, wi["p0"], wi["p1"], 0.015):
                            gap_pt = (pa + pb) * 0.5
                            gap_pt[2] = wi["base_z"] + 1.5
                            record(
                                wi["el"],
                                "WALL_CORNER_GAP",
                                "warn",
                                gap_pt,
                                f"Unclosed corner gap of {dist*1000:.0f}mm between '{wi['el']['sync_key']}' and '{wj['el']['sync_key']}'.",
                                {"gap_mm": round(dist * 1000, 1), "other_sync_key": wj["el"]["sync_key"]},
                            )

    # 3. Check unsupported / floating beams (neither end supported by a column, wall, or another beam)
    for bi, b in enumerate(beams):
        supported = [False, False]
        for end_idx, pt in enumerate((b["p0"], b["p1"])):
            for c in columns:
                if float(np.linalg.norm(pt[:2] - c["p1"][:2])) <= 0.25 and abs(pt[2] - c["p1"][2]) <= 0.30:
                    supported[end_idx] = True
                    break
            if not supported[end_idx]:
                for w in walls:
                    if w["base_z"] - 0.2 <= pt[2] <= w["top_z"] + 0.3 and point_near_segment_2d(pt, w["p0"], w["p1"], 0.25):
                        supported[end_idx] = True
                        break
            if not supported[end_idx]:
                for bj, ob in enumerate(beams):
                    if bi == bj:
                        continue
                    if abs(pt[2] - ob["p0"][2]) <= 0.25 and point_near_segment_2d(pt, ob["p0"], ob["p1"], 0.25):
                        supported[end_idx] = True
                        break

        if not supported[0] and not supported[1]:
            mid = (b["p0"] + b["p1"]) * 0.5
            record(
                b["el"],
                "FLOATING_ELEMENT",
                "fail",
                mid,
                f"Beam '{b['el']['sync_key']}' has neither end supported by a column, structural wall, or girder (Z={mid[2]*1000:.0f}mm).",
                {"z_mm": round(mid[2] * 1000, 1)},
            )

    # 4. Check duplicate columns
    for i in range(len(columns)):
        for j in range(i + 1, len(columns)):
            d = float(np.linalg.norm(columns[i]["p0"] - columns[j]["p0"]))
            if d < 0.20:
                record(
                    columns[j]["el"],
                    "DUPLICATE_OVERLAP",
                    "fail",
                    columns[j]["p0"],
                    f"Column overlaps with '{columns[i]['el']['sync_key']}' (distance {d*1000:.0f}mm).",
                    {"other_sync_key": columns[i]["el"]["sync_key"], "distance_mm": round(d * 1000, 1)},
                )

    # 5. BIM-Ready profile checks (Universal CAD-to-BIM Modeling Contract)
    if profile == "bim-ready":
        declared_levels: set[str] = set()
        all_sync_keys: set[str] = set()
        for el in elements:
            sk_raw = el.get("sync_key")
            if _non_empty_str(sk_raw):
                all_sync_keys.add(str(sk_raw).strip())
            if (el.get("kind") or "").lower() == "level":
                for cand in (
                    el.get("name"),
                    el.get("sync_key"),
                    (el.get("parameters") or {}).get("name") if isinstance(el.get("parameters"), dict) else None,
                    (el.get("params") or {}).get("name") if isinstance(el.get("params"), dict) else None,
                ):
                    if _non_empty_str(cand):
                        declared_levels.add(str(cand).strip().lower())

        for idx, el in enumerate(elements):
            base = f"$.elements[{idx}]"
            sk = str(el.get("sync_key", ""))
            kind = (el.get("kind") or "").lower()

            # 5.1 LARGE_COORDINATES (fail): any coordinate/point > 500.0 m from origin
            worst_dist_3d = 0.0
            worst_dist_xy = 0.0
            worst_path: str | None = None
            worst_pt: np.ndarray | None = None
            for pt_path, pt_m in _iter_element_points_m(el, idx, scale):
                dist_xy = float(math.hypot(pt_m[0], pt_m[1]))
                dist_3d = float(np.linalg.norm(pt_m))
                if (
                    dist_xy > MAX_ORIGIN_DISTANCE_M + _FLOAT_EPS_M
                    or dist_3d > MAX_ORIGIN_DISTANCE_M + _FLOAT_EPS_M
                ) and dist_3d > worst_dist_3d:
                    worst_dist_3d = dist_3d
                    worst_dist_xy = dist_xy
                    worst_path = pt_path
                    worst_pt = pt_m
            if worst_path is not None and worst_pt is not None:
                record(
                    el,
                    "LARGE_COORDINATES",
                    "fail",
                    worst_pt,
                    f"Element '{sk}' has coordinates {worst_dist_3d:.1f}m from origin (XY={worst_dist_xy:.1f}m), exceeding {MAX_ORIGIN_DISTANCE_M:.0f}m limit.",
                    {
                        "distance_m": round(worst_dist_3d, 3),
                        "xy_distance_m": round(worst_dist_xy, 3),
                        "max_allowed_m": MAX_ORIGIN_DISTANCE_M,
                    },
                    path=worst_path,
                    hint="Translate geometry near Project Base Point (0, 0, 0) within 500 m; store any real-world survey/GIS shift in coord_system.offset.",
                )

            # 5.2 NON_DETERMINISTIC_KEY (warn): UUID/32-hex or generic CAD auto-name
            key_issue = _classify_non_deterministic_key(sk)
            if key_issue is not None:
                record(
                    el,
                    "NON_DETERMINISTIC_KEY",
                    "warn",
                    None,
                    f"Element sync_key '{sk}' looks non-deterministic or auto-generated ({key_issue}).",
                    {"sync_key": sk, "reason": key_issue},
                    path=f"{base}.sync_key",
                    hint="Use a deterministic, hierarchical sync_key (e.g. 'arch/L1/wall/north_01') so Revit ExtensibleStorage tracking stays idempotent.",
                )

            # 5.3 SHORT_SEGMENT (fail): any curve/axis/polygon/opening/profile segment < short_segment_min_mm
            short_hits: list[tuple[str, float, np.ndarray]] = []
            curve = el.get("curve")
            if isinstance(curve, dict):
                short_hits.extend(_check_curve_short_segments(curve, f"{base}.curve", scale))
            elif kind in ("wall", "beam", "grid") or kind in MEP_LINEAR_KINDS:
                p0 = _as_point3_m(el.get("start"), scale)
                p1 = _as_point3_m(el.get("end"), scale)
                if p0 is not None and p1 is not None:
                    seg_len = float(np.linalg.norm(p1 - p0))
                    if seg_len < MIN_SEGMENT_LENGTH_M - _FLOAT_EPS_M:
                        short_hits.append((base, seg_len, (p0 + p1) * 0.5))

            if kind == "column":
                p0 = _as_point3_m(el.get("base_point") if el.get("base_point") is not None else el.get("base"), scale)
                p1 = _as_point3_m(el.get("top_point") if el.get("top_point") is not None else el.get("top"), scale)
                if p0 is not None and p1 is not None:
                    seg_len = float(np.linalg.norm(p1 - p0))
                    if seg_len < MIN_SEGMENT_LENGTH_M - _FLOAT_EPS_M:
                        short_hits.append((base, seg_len, (p0 + p1) * 0.5))
                elif p0 is not None:
                    tk = str(el.get("top_level") or "").strip().lower()
                    if tk in levels_z:
                        seg_len = abs(levels_z[tk] - float(p0[2]))
                        if seg_len < MIN_SEGMENT_LENGTH_M - _FLOAT_EPS_M:
                            short_hits.append((f"{base}.top_level", seg_len, p0))
                    elif el.get("height") is not None:
                        seg_len = abs(float(el["height"]) * scale)
                        if seg_len < MIN_SEGMENT_LENGTH_M - _FLOAT_EPS_M:
                            short_hits.append((f"{base}.height", seg_len, p0))

            for loop_field in ("boundary", "profile"):
                if isinstance(el.get(loop_field), list):
                    short_hits.extend(_check_loop_short_segments(el[loop_field], f"{base}.{loop_field}", scale))

            for multi_loop_field in ("openings", "sub_divisions"):
                loops = el.get(multi_loop_field)
                if isinstance(loops, list):
                    for oi, sub_loop in enumerate(loops):
                        short_hits.extend(
                            _check_loop_short_segments(sub_loop, f"{base}.{multi_loop_field}[{oi}]", scale)
                        )

            for poly_field in ("polyline", "points"):
                if poly_field == "points" and kind == "toposolid":
                    continue
                raw_pts = el.get(poly_field)
                if isinstance(raw_pts, list) and len(raw_pts) >= 2:
                    parsed_pts = [_as_point3_m(p, scale) for p in raw_pts]
                    if all(p is not None for p in parsed_pts):
                        valid_pts = [p for p in parsed_pts if p is not None]
                        for pi in range(len(valid_pts) - 1):
                            seg_len = float(np.linalg.norm(valid_pts[pi + 1] - valid_pts[pi]))
                            if seg_len < MIN_SEGMENT_LENGTH_M - _FLOAT_EPS_M:
                                short_hits.append(
                                    (f"{base}.{poly_field}[{pi}]", seg_len, (valid_pts[pi] + valid_pts[pi + 1]) * 0.5)
                                )

            for seg_path, seg_len_m, seg_loc_m in short_hits:
                len_mm = round(seg_len_m * 1000.0, 3)
                record(
                    el,
                    "SHORT_SEGMENT",
                    "fail",
                    seg_loc_m,
                    f"Segment at {seg_path} has length {len_mm:.3f}mm (< {MIN_SEGMENT_LENGTH_MM:.1f}mm BIM-ready minimum).",
                    {"length_mm": len_mm, "min_mm": MIN_SEGMENT_LENGTH_MM},
                    path=seg_path,
                    hint=f"Remove degenerate micro-segments or increase segment length to >= {MIN_SEGMENT_LENGTH_MM:g} mm ({MIN_SEGMENT_LENGTH_M:g} m), comfortably above Revit's ShortCurveTolerance (~0.8 mm).",
                )

            # 5.4 MISSING_LEVEL_DECLARATION (warn): referenced level/top_level not declared as kind='level'
            if kind != "level":
                for lvl_field in ("level", "top_level"):
                    lvl_val = el.get(lvl_field)
                    if _non_empty_str(lvl_val):
                        if str(lvl_val).strip().lower() not in declared_levels:
                            record(
                                el,
                                "MISSING_LEVEL_DECLARATION",
                                "warn",
                                None,
                                f"Element '{sk}' references undeclared {lvl_field} '{lvl_val}' (no kind='level' element declares it).",
                                {"field": lvl_field, "referenced_level": str(lvl_val).strip()},
                                path=f"{base}.{lvl_field}",
                                hint=f"Declare a kind='level' element for '{lvl_val}' before referencing it in '{lvl_field}', or use a level name from 'bimpipe pull --catalog'.",
                            )

            # 5.5 DIRECT_SHAPE_OVERUSE (warn): direct_shape used for native architectural/structural category
            if kind == "direct_shape":
                cat_raw = str(el.get("category") or "").strip()
                suggested_kind = NATIVE_DIRECT_SHAPE_CATEGORIES.get(cat_raw.lower())
                if suggested_kind is not None:
                    record(
                        el,
                        "DIRECT_SHAPE_OVERUSE",
                        "warn",
                        None,
                        f"DirectShape '{sk}' uses native category '{cat_raw}'; use parametric kind='{suggested_kind}' instead.",
                        {"category": cat_raw, "suggested_kind": suggested_kind},
                        path=f"{base}.category",
                        hint=f"Replace direct_shape with native parametric kind='{suggested_kind}' (centerline, structural axis, or closed boundary loop); reserve direct_shape for sculptural/freeform geometry only.",
                    )

            # 5.6 UNHOSTED_INSERT (fail on broken host_sync_key; warn on unhosted door/window family_instance)
            host_key = el.get("host_sync_key")
            if _non_empty_str(host_key):
                hk = str(host_key).strip()
                if hk not in all_sync_keys:
                    record(
                        el,
                        "UNHOSTED_INSERT",
                        "fail",
                        None,
                        f"Element '{sk}' references host_sync_key '{hk}' which does not exist in elements[].",
                        {"host_sync_key": hk, "reason": "missing_host"},
                        path=f"{base}.host_sync_key",
                        hint=f"Declare the host element with sync_key='{hk}' in elements[] or fix host_sync_key to match an existing host wall/slab.",
                    )
            elif kind == "family_instance" and _looks_like_hosted_insert(el):
                record(
                    el,
                    "UNHOSTED_INSERT",
                    "warn",
                    None,
                    f"Hosted architectural insert '{sk}' ({el.get('family_name') or el.get('category') or 'family_instance'}) is missing host_sync_key.",
                    {"reason": "missing_host_sync_key"},
                    path=f"{base}.host_sync_key",
                    hint="Specify host_sync_key pointing to the host wall so Revit hosts the door/window automatically instead of floating or requiring manual boolean wall cuts.",
                )

            # 5.7 MISSING_TYPE_NAME (warn): missing concrete type_name / family_name on native BIM elements
            if kind in TYPE_NAME_REQUIRED_KINDS and not _non_empty_str(el.get("type_name")):
                record(
                    el,
                    "MISSING_TYPE_NAME",
                    "warn",
                    None,
                    f"Native '{kind}' element '{sk}' is missing a concrete type_name.",
                    {"missing_field": "type_name", "kind": kind},
                    path=f"{base}.type_name",
                    hint="Query 'bimpipe pull --catalog' and bind a real Revit type_name from the target template instead of leaving type_name empty.",
                )
            if kind in FAMILY_NAME_REQUIRED_KINDS and not _non_empty_str(el.get("family_name")):
                record(
                    el,
                    "MISSING_TYPE_NAME",
                    "warn",
                    None,
                    f"Native '{kind}' element '{sk}' is missing a concrete family_name.",
                    {"missing_field": "family_name", "kind": kind},
                    path=f"{base}.family_name",
                    hint="Query 'bimpipe pull --catalog' and bind a real Revit family_name from the target template instead of leaving family_name empty.",
                )

    # Global bounding box
    if bboxes:
        mins = np.min([b[0] for b in bboxes.values()], axis=0)
        maxs = np.max([b[1] for b in bboxes.values()], axis=0)
        scene_bbox_m = {
            "min": [round(float(v), 3) for v in mins],
            "max": [round(float(v), 3) for v in maxs],
            "size": [round(float(v), 3) for v in (maxs - mins)],
        }
    else:
        scene_bbox_m = None

    # Optional geometric delta against --prev IR
    diff_summary: dict[str, Any] | None = None
    if prev_doc is not None:
        prev_units = (prev_doc.get("units") or "mm").lower()
        prev_scale = 1.0 if prev_units == "m" else 0.001
        prev_lvls = levels_map_m(prev_doc.get("elements") or [], prev_scale)
        prev_bboxes: dict[str, tuple[np.ndarray, np.ndarray]] = {}
        prev_keys: set[str] = set()
        for pel in prev_doc.get("elements") or []:
            psk = pel.get("sync_key", "")
            prev_keys.add(psk)
            pbb = element_bbox_m(pel, prev_lvls, prev_scale, prev_units)
            if pbb is not None:
                prev_bboxes[psk] = pbb

        cur_keys = {e.get("sync_key", "") for e in elements}
        added = sorted(cur_keys - prev_keys)
        removed = sorted(prev_keys - cur_keys)
        moved: list[dict[str, Any]] = []
        for k in sorted(cur_keys & prev_keys):
            if k in bboxes and k in prev_bboxes:
                c_cur = (bboxes[k][0] + bboxes[k][1]) * 0.5
                c_prev = (prev_bboxes[k][0] + prev_bboxes[k][1]) * 0.5
                delta = (c_cur - c_prev) * 1000.0
                if float(np.linalg.norm(delta)) > 5.0 or float(np.linalg.norm((bboxes[k][1] - bboxes[k][0]) - (prev_bboxes[k][1] - prev_bboxes[k][0]))) * 1000.0 > 5.0:
                    moved.append({"sync_key": k, "centroid_shift_mm": [round(float(v), 1) for v in delta]})
        diff_summary = {"added": added, "removed": removed, "moved": moved}

    fails = sum(1 for d in defects if d["status"] == "fail")
    warns = sum(1 for d in defects if d["status"] == "warn")
    by_code: dict[str, int] = {}
    for d in defects:
        by_code[d["code"]] = by_code.get(d["code"], 0) + 1

    return {
        "ok": fails == 0,
        "profile": profile,
        "summary": {
            "profile": profile,
            "elements_checked": len(elements),
            "fail": fails,
            "warn": warns,
            "by_code": by_code,
            "total_wall_length_m": round(total_wall_len_m, 2),
            "total_floor_area_m2": round(total_floor_area_m2, 2),
            "scene_bbox_m": scene_bbox_m,
            "level_count": len(sorted_level_zs),
        },
        "diff": diff_summary,
        "defects": defects,
    }


def main() -> int:
    parser = argparse.ArgumentParser(
        prog="bimpipe-audit",
        description="Deterministic 3D geometry & topology audit filter ('calipers' for AI agents).",
    )
    parser.add_argument("input", nargs="?", default="-", help="Input Scene/BIM IR JSON file or '-' for stdin")
    parser.add_argument("--prev", help="Optional previous IR JSON file to compute exact 3D geometric diff")
    parser.add_argument("--report", help="Optional path to write standalone compact audit JSON report")
    parser.add_argument("-o", "--out", help="Write enriched Scene/BIM IR to file instead of stdout")
    parser.add_argument(
        "--profile",
        choices=list(VALID_PROFILES),
        default="standard",
        help="Audit rule profile: 'standard' (default) or 'bim-ready' (strict CAD-to-BIM contract)",
    )
    parser.add_argument("--fail-on", choices=["none", "fail", "warn"], default="none", help="Exit code 2 if threshold reached")
    args = parser.parse_args()

    if args.input and args.input != "-":
        raw = Path(args.input).read_text(encoding="utf-8")
    else:
        sys.stdin.reconfigure(encoding="utf-8")
        raw = sys.stdin.read()

    doc = json.loads(raw)
    prev_doc = json.loads(Path(args.prev).read_text(encoding="utf-8")) if args.prev else None

    report = audit_scene(doc, prev_doc, profile=args.profile)
    s = report["summary"]
    level = "error" if s["fail"] > 0 else ("warn" if s["warn"] > 0 else "info")
    doc.setdefault("diagnostics", []).append(
        {
            "filter": "bimpipe-audit",
            "level": level,
            "code": "AUDIT_3D_SUMMARY",
            "message": f"3D audit [{args.profile}] ({s['elements_checked']} elements): {s['fail']} fail, {s['warn']} warn {s['by_code']}",
            "metrics": {
                "profile": args.profile,
                "fail": s["fail"],
                "warn": s["warn"],
                "total_wall_length_m": s["total_wall_length_m"],
                "total_floor_area_m2": s["total_floor_area_m2"],
            },
        }
    )

    if args.report:
        rp = Path(args.report)
        rp.parent.mkdir(parents=True, exist_ok=True)
        rp.write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding="utf-8")

    print(
        f"[bimpipe-audit] profile={args.profile} checked={s['elements_checked']} fail={s['fail']} warn={s['warn']} "
        f"codes={s['by_code']} walls={s['total_wall_length_m']}m area={s['total_floor_area_m2']}m2",
        file=sys.stderr,
    )
    for d in report["defects"]:
        print(f"  [{d['status'].upper()}] {d['code']} ({d['sync_key']} @ {d['path']}): {d['message']}", file=sys.stderr)

    out_text = json.dumps(doc, ensure_ascii=False, indent=2 if args.out else None)
    if args.out:
        Path(args.out).write_text(out_text, encoding="utf-8")
    else:
        sys.stdout.reconfigure(encoding="utf-8")
        print(out_text)

    if args.fail_on == "fail" and s["fail"] > 0:
        return 2
    if args.fail_on == "warn" and (s["fail"] > 0 or s["warn"] > 0):
        return 2
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
