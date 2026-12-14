#!/usr/bin/env python3
"""bimpipe-audit: Deterministic 3D spatial & topology sanity checker ('calipers' for AI agents).

Reads Scene/BIM IR v0.1 JSON from stdin (or file), checks for common 3D modeling defects
(floating elements, Z-gaps to slabs, unclosed wall corners, duplicates, 3D clashes, invalid
slab/opening loops, clear height violations, and geometric deltas vs --prev), appends structured
annotations[] with exact 3D defect coordinates, and writes enriched IR to stdout (or --report).
"""

from __future__ import annotations

import argparse
import json
import math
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
            h_m = float(el.get("height", 3600.0 if units == "mm" else 3.6)) * scale
            z1 = z0 + h_m
        for p in cpts:
            pts.append(np.array([p[0] - 0.1, p[1] - 0.1, z0]))
            pts.append(np.array([p[0] + 0.1, p[1] + 0.1, z1]))

    elif kind in ("floor", "roof", "ceiling"):
        for seg in el.get("boundary") or []:
            pts.extend(curve_pts_m(seg, scale))
        if not pts:
            return None
        z_lvl = levels_z.get(str(el.get("level", "")).lower(), float(pts[0][2])) + float(el.get("offset", 0.0)) * scale
        arr = np.vstack(pts)
        return np.array([arr[:, 0].min(), arr[:, 1].min(), z_lvl - 0.25]), np.array([arr[:, 0].max(), arr[:, 1].max(), z_lvl])

    elif kind == "column":
        p0 = np.array(el["base_point"], dtype=float) * scale
        tk = str(el.get("top_level") or "").lower()
        if el.get("top_point"):
            p1 = np.array(el["top_point"], dtype=float) * scale
        elif tk in levels_z:
            p1 = np.array([p0[0], p0[1], levels_z[tk]], dtype=float)
        else:
            p1 = np.array([p0[0], p0[1], p0[2] + float(el.get("height", 3600.0 if units == "mm" else 3.6)) * scale])
        return np.array([min(p0[0], p1[0]) - 0.2, min(p0[1], p1[1]) - 0.2, min(p0[2], p1[2])]), np.array(
            [max(p0[0], p1[0]) + 0.2, max(p0[1], p1[1]) + 0.2, max(p0[2], p1[2])]
        )

    elif kind == "beam":
        cpts = curve_pts_m(el.get("curve") or {}, scale)
        if len(cpts) < 2:
            return None
        arr = np.vstack(cpts)
        return arr.min(axis=0) - np.array([0.15, 0.15, 0.35]), arr.max(axis=0) + np.array([0.15, 0.15, 0.05])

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


def audit_scene(doc: dict[str, Any], prev_doc: dict[str, Any] | None = None) -> dict[str, Any]:
    units = (doc.get("units") or "mm").lower()
    scale = 1.0 if units == "m" else 0.001
    inv_scale = 1.0 / scale
    elements = doc.get("elements") or []
    levels_z = levels_map_m(elements, scale)
    sorted_level_zs = sorted(set(levels_z.values()))

    def to_doc_pt(pt_m: np.ndarray) -> list[float]:
        return [round(float(v) * inv_scale, 2) for v in pt_m]

    defects: list[dict[str, Any]] = []
    bboxes: dict[str, tuple[np.ndarray, np.ndarray]] = {}

    def record(el: dict[str, Any], code: str, severity: str, loc_m: np.ndarray, message: str, metrics: dict[str, Any] | None = None) -> None:
        item = {
            "sync_key": el["sync_key"],
            "kind": el.get("kind", ""),
            "code": code,
            "status": severity,
            "location": to_doc_pt(loc_m),
            "message": message,
            "metrics": metrics or {},
        }
        defects.append(item)
        el.setdefault("annotations", []).append(
            {
                "filter": "bimpipe-audit",
                "domain": "clash",
                "status": severity,
                "code": code,
                "metrics": metrics or {},
                "message": f"[{code}] {message}",
                "color_rgb": STATUS_RGB[severity],
                "visualization": {
                    "defect_code": code,
                    "location": to_doc_pt(loc_m),
                    "label_point": to_doc_pt(loc_m),
                    "label_text": f"{code}",
                },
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
                    h_m = float(el.get("height", 3600.0 if units == "mm" else 3.6)) * scale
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
            if gap > 0.005:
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
                            if op_gap > 0.005 or not op_poly.is_valid:
                                record(el, "SLAB_GEOMETRY", "fail", ctr, f"Opening #{oi} loop is invalid or unclosed (gap={op_gap*1000:.1f}mm).", {})
                            elif not poly.contains(op_poly.buffer(-0.01)):
                                record(el, "SLAB_GEOMETRY", "fail", np.array([op_poly.centroid.x, op_poly.centroid.y, z_lvl]), f"Opening #{oi} lies outside parent slab boundary.", {})
                            elif kind == "floor":
                                total_floor_area_m2 -= float(op_poly.area)
                    slabs.append({"el": el, "poly": poly, "z": z_lvl, "kind": kind})

        elif kind == "column":
            p0 = np.array(el["base_point"], dtype=float) * scale
            lvl_z = levels_z.get(str(el.get("level", "")).lower())
            tk = str(el.get("top_level") or "").lower()
            z_top = levels_z[tk] if tk in levels_z else (p0[2] + float(el.get("height", 3600.0 if units == "mm" else 3.6)) * scale)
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
        "summary": {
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
    parser.add_argument("--fail-on", choices=["none", "fail", "warn"], default="none", help="Exit code 2 if threshold reached")
    args = parser.parse_args()

    if args.input and args.input != "-":
        raw = Path(args.input).read_text(encoding="utf-8")
    else:
        sys.stdin.reconfigure(encoding="utf-8")
        raw = sys.stdin.read()

    doc = json.loads(raw)
    prev_doc = json.loads(Path(args.prev).read_text(encoding="utf-8")) if args.prev else None

    report = audit_scene(doc, prev_doc)
    s = report["summary"]
    level = "error" if s["fail"] > 0 else ("warn" if s["warn"] > 0 else "info")
    doc.setdefault("diagnostics", []).append(
        {
            "filter": "bimpipe-audit",
            "level": level,
            "code": "AUDIT_3D_SUMMARY",
            "message": f"3D audit ({s['elements_checked']} elements): {s['fail']} fail, {s['warn']} warn {s['by_code']}",
            "metrics": {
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
        f"[bimpipe-audit] checked={s['elements_checked']} fail={s['fail']} warn={s['warn']} "
        f"codes={s['by_code']} walls={s['total_wall_length_m']}m area={s['total_floor_area_m2']}m2",
        file=sys.stderr,
    )
    for d in report["defects"]:
        print(f"  [{d['status'].upper()}] {d['code']} ({d['sync_key']}): {d['message']}", file=sys.stderr)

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
