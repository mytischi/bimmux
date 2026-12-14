#!/usr/bin/env python3
"""bimpipe-rhino: Headless (.3dm via rhino3dm) & crash-isolated Live Rhino 8 UNIX adapter for bimpipe."""

from __future__ import annotations

import argparse
import fnmatch
import hashlib
import json
import math
import os
import re
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

import rhino3dm as r
import yaml

UNIT_TO_MM: dict[str, float] = {
    "UnitSystem.Millimeters": 1.0,
    "UnitSystem.Centimeters": 10.0,
    "UnitSystem.Decimeters": 100.0,
    "UnitSystem.Meters": 1000.0,
    "UnitSystem.Inches": 25.4,
    "UnitSystem.Feet": 304.8,
    "UnitSystem.None": 1.0,
}

LAYER_COLORS: dict[str, tuple[int, int, int, int]] = {
    "BIMPIPE::Levels": (130, 130, 130, 255),
    "BIMPIPE::Grids": (180, 70, 70, 255),
    "BIMPIPE::Walls": (40, 40, 40, 255),
    "BIMPIPE::Floors": (70, 110, 160, 255),
    "BIMPIPE::Roofs": (150, 90, 60, 255),
    "BIMPIPE::Ceilings": (120, 150, 170, 255),
    "BIMPIPE::Columns": (234, 67, 53, 255),
    "BIMPIPE::Beams": (210, 120, 40, 255),
    "BIMPIPE::FamilyInstances": (76, 183, 130, 255),
    "BIMPIPE::DirectShapes": (130, 95, 220, 255),
    "BIMPIPE::Rooms": (80, 170, 210, 255),
    "BIMPIPE::Analysis::Deformed": (234, 67, 53, 255),
    "BIMPIPE::Analysis::Insolation": (76, 183, 130, 255),
    "BIMPIPE::Analysis::SunPath": (245, 175, 45, 255),
    "BIMPIPE::Analysis::SunBlocked": (180, 80, 80, 255),
    "BIMPIPE::Analysis::Labels": (20, 20, 20, 255),
}


def slugify(text: str) -> str:
    cleaned = re.sub(r"[^A-Za-z0-9._:/-]+", "_", text.strip())
    cleaned = re.sub(r"_+", "_", cleaned).strip("_")
    return cleaned or "obj"


def unit_scale_factor(model_units: Any, target_units: str) -> float:
    mm_per_src = UNIT_TO_MM.get(str(model_units), 1.0)
    mm_per_dst = 1000.0 if target_units == "m" else 1.0
    return mm_per_src / mm_per_dst


def pt3(p: Any, scale: float) -> list[float]:
    return [round(p.X * scale, 4), round(p.Y * scale, 4), round(p.Z * scale, 4)]


def geom_category_tag(geom: Any) -> str:
    if isinstance(geom, r.LineCurve):
        return "line"
    if isinstance(geom, r.ArcCurve):
        return "arc"
    if isinstance(geom, r.PolylineCurve):
        return "polyline"
    if isinstance(geom, r.PolyCurve):
        return "polycurve"
    if isinstance(geom, r.NurbsCurve):
        return "nurbs"
    if isinstance(geom, r.Curve):
        return "curve"
    if isinstance(geom, r.Point):
        return "point"
    if isinstance(geom, r.InstanceReferenceGeometry):
        return "block"
    if isinstance(geom, (r.Brep, r.Extrusion, r.SubD, r.Surface)):
        return "brep"
    if isinstance(geom, r.Mesh):
        return "mesh"
    return type(geom).__name__.lower()


def extract_user_text(attrs: Any) -> dict[str, str]:
    out: dict[str, str] = {}
    pairs = attrs.GetUserStrings()
    if pairs:
        for pair in pairs:
            if len(pair) >= 2:
                out[str(pair[0])] = str(pair[1])
    return out


def curve_to_ir_segments(curve: Any, scale: float) -> list[dict[str, Any]]:
    """Convert any rhino3dm Curve into one or more Scene/BIM IR v0.1 curve dicts."""
    if isinstance(curve, r.LineCurve):
        return [{"type": "line", "start": pt3(curve.PointAtStart, scale), "end": pt3(curve.PointAtEnd, scale)}]

    if isinstance(curve, r.ArcCurve):
        arc = curve.Arc
        return [
            {
                "type": "arc",
                "start": pt3(arc.StartPoint, scale),
                "mid": pt3(arc.MidPoint, scale),
                "end": pt3(arc.EndPoint, scale),
            }
        ]

    if isinstance(curve, r.PolylineCurve):
        segs: list[dict[str, Any]] = []
        n = curve.PointCount
        for i in range(n - 1):
            p0 = curve.Point(i)
            p1 = curve.Point(i + 1)
            if p0.DistanceTo(p1) > 1e-6:
                segs.append({"type": "line", "start": pt3(p0, scale), "end": pt3(p1, scale)})
        return segs

    if isinstance(curve, r.PolyCurve):
        segs = []
        for i in range(curve.SegmentCount):
            seg = curve.SegmentCurve(i)
            if seg is not None:
                segs.extend(curve_to_ir_segments(seg, scale))
        return segs

    nc = curve if isinstance(curve, r.NurbsCurve) else curve.ToNurbsCurve()
    if nc is None:
        return [{"type": "line", "start": pt3(curve.PointAtStart, scale), "end": pt3(curve.PointAtEnd, scale)}]

    # Linear degree-1 NURBS -> clean line/polyline segments
    if nc.Degree == 1:
        segs = []
        pts = [nc.Points[i].Location for i in range(len(nc.Points))]
        for i in range(len(pts) - 1):
            if pts[i].DistanceTo(pts[i + 1]) > 1e-6:
                segs.append({"type": "line", "start": pt3(pts[i], scale), "end": pt3(pts[i + 1], scale)})
        return segs

    ctrl_pts = []
    weights = []
    for i in range(len(nc.Points)):
        cp = nc.Points[i]
        ctrl_pts.append(pt3(cp.Location, scale))
        weights.append(round(float(cp.Weight), 6))

    raw_knots = [round(float(nc.Knots[i]), 6) for i in range(len(nc.Knots))]
    # Rhino uses N + degree - 1 knots; Revit NurbSpline.CreateCurve expects N + degree + 1 clamped knots
    expected_revit = len(ctrl_pts) + nc.Degree + 1
    if len(raw_knots) == expected_revit - 2 and len(raw_knots) >= 2:
        knots = [raw_knots[0], *raw_knots, raw_knots[-1]]
    else:
        knots = raw_knots

    return [
        {
            "type": "nurbs",
            "degree": int(nc.Degree),
            "control_points": ctrl_pts,
            "weights": weights,
            "knots": knots,
        }
    ]


def mesh_to_ir(mesh: r.Mesh, scale: float) -> dict[str, Any]:
    verts = [pt3(mesh.Vertices[i], scale) for i in range(len(mesh.Vertices))]
    faces: list[list[int]] = []
    for i in range(len(mesh.Faces)):
        f = mesh.Faces[i]
        a, b, c, d = int(f[0]), int(f[1]), int(f[2]), int(f[3])
        if c == d:
            faces.append([a, b, c])
        else:
            faces.append([a, b, c, d])
    return {"vertices": verts, "faces": faces}


def brep_to_blob_and_fallback(
    geom: Any,
    model_units: Any,
    target_units: str,
    scale: float,
    blobs_dir: Path,
    obj_id: str,
) -> dict[str, Any]:
    """Export a single Brep/Extrusion/SubD into a content-addressed .3dm blob for Revit ShapeImporter."""
    blobs_dir.mkdir(parents=True, exist_ok=True)
    sub = r.File3dm()
    sub.Settings.ModelUnitSystem = r.UnitSystem.Meters if target_units == "m" else r.UnitSystem.Millimeters

    scaled_geom = geom.Duplicate()
    if abs(scale - 1.0) > 1e-9:
        scaled_geom.Transform(r.Transform.Scale(r.Point3d(0, 0, 0), scale))

    if isinstance(scaled_geom, r.Brep):
        sub.Objects.AddBrep(scaled_geom)
    elif isinstance(scaled_geom, r.Extrusion):
        sub.Objects.AddExtrusion(scaled_geom)
    elif isinstance(scaled_geom, r.SubD):
        sub.Objects.AddSubD(scaled_geom)
    elif isinstance(scaled_geom, r.Surface):
        sub.Objects.AddSurface(scaled_geom)

    tmp_path = blobs_dir / f".tmp_{obj_id}.3dm"
    sub.Write(str(tmp_path), 7)
    raw = tmp_path.read_bytes()
    digest = hashlib.sha256(raw).hexdigest()
    final_path = blobs_dir / f"{digest}.3dm"
    if not final_path.exists():
        tmp_path.replace(final_path)
    else:
        tmp_path.unlink(missing_ok=True)

    geom_ref: dict[str, Any] = {
        "format": "3dm",
        "path": str(final_path.resolve()),
        "sha256": digest,
        "object_id": obj_id,
    }

    # Try extracting any cached display/render mesh from Brep faces as automatic fallback_mesh
    brep = geom if isinstance(geom, r.Brep) else (geom.ToBrep(True) if hasattr(geom, "ToBrep") else None)
    if brep is not None and hasattr(brep, "Faces"):
        all_verts: list[list[float]] = []
        all_faces: list[list[int]] = []
        for i in range(len(brep.Faces)):
            try:
                m = brep.Faces[i].GetMesh(r.MeshType.Any)
            except Exception:
                m = None
            if m is None or len(m.Vertices) == 0 or len(m.Faces) == 0:
                continue
            base = len(all_verts)
            for vi in range(len(m.Vertices)):
                all_verts.append(pt3(m.Vertices[vi], scale))
            for fi in range(len(m.Faces)):
                f = m.Faces[fi]
                a, b, c, d = int(f[0]), int(f[1]), int(f[2]), int(f[3])
                if c == d:
                    all_faces.append([base + a, base + b, base + c])
                else:
                    all_faces.append([base + a, base + b, base + c, base + d])
        if len(all_verts) >= 3 and len(all_faces) >= 1:
            geom_ref["fallback_mesh"] = {"vertices": all_verts, "faces": all_faces}

    return geom_ref


def match_rule(
    rules: list[dict[str, Any]],
    layer: str,
    name: str,
    gtype: str,
    user_text: dict[str, str],
) -> dict[str, Any] | None:
    for rule in rules:
        m = rule.get("match") or {}
        if "layer" in m and not fnmatch.fnmatchcase(layer.upper(), str(m["layer"]).upper()):
            continue
        if "name" in m and not fnmatch.fnmatchcase(name.upper(), str(m["name"]).upper()):
            continue
        if "geometry_type" in m:
            req = str(m["geometry_type"]).lower()
            is_curve = gtype in ("line", "arc", "polyline", "polycurve", "nurbs", "curve")
            if req == "curve" and not is_curve:
                continue
            if req != "curve" and gtype != req:
                continue
        if "user_text" in m and isinstance(m["user_text"], dict):
            ok = True
            for uk, uv in m["user_text"].items():
                if uk not in user_text or not fnmatch.fnmatchcase(user_text[uk].upper(), str(uv).upper()):
                    ok = False
                    break
            if not ok:
                continue
        return rule
    return None


def infer_default_rule(layer: str, gtype: str, is_closed_curve: bool) -> dict[str, Any] | None:
    u = layer.upper()
    if "LEVEL" in u:
        return {"kind": "level"}
    if "GRID" in u or "AXIS" in u:
        return {"kind": "grid"}
    if "WALL" in u:
        return {"kind": "wall", "height": 3600}
    if "FLOOR" in u or "SLAB" in u:
        return {"kind": "floor"}
    if "ROOF" in u:
        return {"kind": "roof"}
    if "CEIL" in u:
        return {"kind": "ceiling"}
    if "COL" in u:
        return {"kind": "column", "structural": True}
    if "BEAM" in u:
        return {"kind": "beam"}
    if "ADAPTIVE" in u or "PANEL" in u:
        return {"kind": "family_instance", "adaptive": True}
    if gtype in ("brep", "mesh"):
        return {"kind": "direct_shape", "category": "OST_GenericModel"}
    if is_closed_curve:
        return {"kind": "floor"}
    if gtype in ("line", "arc", "polyline", "polycurve", "nurbs", "curve"):
        return {"kind": "wall", "height": 3600}
    return None


def nearest_level_name(z: float, levels: list[tuple[str, float]]) -> str:
    if not levels:
        return "L01"
    # Prefer the highest level at or below z (within 50mm tolerance), else closest overall
    below = [lvl for lvl in levels if lvl[1] <= z + 50.0]
    pool = below if below else levels
    return min(pool, key=lambda lvl: abs(lvl[1] - z))[0]


def loop_bbox_xy(loop: list[dict[str, Any]]) -> tuple[float, float, float, float, float]:
    xs, ys, zs = [], [], []
    for seg in loop:
        for k in ("start", "mid", "end"):
            if k in seg:
                xs.append(seg[k][0])
                ys.append(seg[k][1])
                zs.append(seg[k][2])
        for cp in seg.get("control_points", []):
            xs.append(cp[0])
            ys.append(cp[1])
            zs.append(cp[2])
    return min(xs), min(ys), max(xs), max(ys), (sum(zs) / len(zs) if zs else 0.0)


def bbox_contains(outer: tuple[float, float, float, float, float], inner: tuple[float, float, float, float, float]) -> bool:
    return (
        abs(outer[4] - inner[4]) < 150.0
        and outer[0] < inner[0]
        and outer[1] < inner[1]
        and outer[2] > inner[2]
        and outer[3] > inner[3]
    )


def cmd_read(args: argparse.Namespace) -> int:
    src_path = Path(args.file).resolve()
    if not src_path.exists():
        print(f"error: .3dm file not found: {src_path}", file=sys.stderr)
        return 2

    mapping: dict[str, Any] = {}
    if args.map:
        map_path = Path(args.map)
        if not map_path.exists():
            print(f"error: mapping file not found: {map_path}", file=sys.stderr)
            return 2
        mapping = yaml.safe_load(map_path.read_text(encoding="utf-8")) or {}

    model = r.File3dm.Read(str(src_path))
    if model is None:
        print(f"error: rhino3dm failed to read {src_path}", file=sys.stderr)
        return 2

    target_units = args.units or mapping.get("units") or "mm"
    scale = unit_scale_factor(model.Settings.ModelUnitSystem, target_units)
    source_id = args.source_id or mapping.get("source_id") or f"rhino:{src_path.name}"
    coord_system = mapping.get("coord_system") or {"origin": "project_base", "offset": [0, 0, 0], "rotation_deg": 0}
    rules: list[dict[str, Any]] = mapping.get("rules") or []

    blobs_dir = Path(args.blobs_dir) if args.blobs_dir else (src_path.parent / ".bimpipe" / "blobs")

    # Layer index -> (full_path, visible)
    layers_by_idx: dict[int, tuple[str, bool]] = {}
    for layer in model.Layers:
        layers_by_idx[layer.Index] = (layer.FullPath or layer.Name or "Default", bool(getattr(layer, "IsVisible", True)))

    # Block definition lookup by Id
    idefs_by_id: dict[str, str] = {}
    for idef in model.InstanceDefinitions:
        idefs_by_id[str(idef.Id)] = idef.Name or "Block"

    elements: list[dict[str, Any]] = []
    levels_catalog: list[tuple[str, float]] = []

    # 1. Explicit levels from mapping.yaml
    for lvl_cfg in mapping.get("levels") or []:
        lname = str(lvl_cfg["name"])
        lelev = round(float(lvl_cfg["elevation"]), 4)
        levels_catalog.append((lname, lelev))
        elements.append(
            {
                "sync_key": f"level/{slugify(lname)}",
                "kind": "level",
                "name": lname,
                "elevation": lelev,
            }
        )

    pending_slabs: list[dict[str, Any]] = []
    seen_keys: set[str] = {e["sync_key"] for e in elements}

    def unique_key(base: str) -> str:
        k = base
        idx = 1
        while k in seen_keys:
            k = f"{base}_{idx}"
            idx += 1
        seen_keys.add(k)
        return k

    # 2. First scan objects on LEVEL layers so levels are available for Z-matching
    raw_objects = list(model.Objects)
    for obj in raw_objects:
        attrs = obj.Attributes
        layer_path, visible = layers_by_idx.get(attrs.LayerIndex, ("Default", True))
        if not visible and not args.include_hidden:
            continue
        user_text = extract_user_text(attrs)
        gtype = geom_category_tag(obj.Geometry)
        rule = match_rule(rules, layer_path, attrs.Name or "", gtype, user_text)
        kind = user_text.get("bimpipe_kind") or (rule.get("kind") if rule else None)
        if not kind and "LEVEL" in layer_path.upper():
            kind = "level"
        if kind == "level":
            bb = obj.Geometry.GetBoundingBox(True)
            z = round(bb.Min.Z * scale, 4)
            lname = attrs.Name or user_text.get("bimpipe_level") or f"L_{int(round(z))}"
            if not any(existing[0].lower() == lname.lower() for existing in levels_catalog):
                levels_catalog.append((lname, z))
                sk = unique_key(user_text.get("bimpipe_sync_key") or f"level/{slugify(lname)}")
                elements.append({"sync_key": sk, "kind": "level", "name": lname, "elevation": z, "layer": layer_path})

    # 3. Convert all remaining Rhino objects
    for obj in raw_objects:
        geom = obj.Geometry
        attrs = obj.Attributes
        layer_path, visible = layers_by_idx.get(attrs.LayerIndex, ("Default", True))
        if not visible and not args.include_hidden:
            continue

        obj_id = str(attrs.ObjectId)
        name = attrs.Name or ""
        user_text = extract_user_text(attrs)
        gtype = geom_category_tag(geom)
        is_closed = bool(isinstance(geom, r.Curve) and geom.IsClosed)

        rule = match_rule(rules, layer_path, name, gtype, user_text)
        if rule is None and "bimpipe_kind" not in user_text:
            rule = infer_default_rule(layer_path, gtype, is_closed)

        kind = (user_text.get("bimpipe_kind") or (rule.get("kind") if rule else "") or "").lower()
        if not kind or kind == "level" or kind == "ignore":
            continue

        rule = rule or {}
        base_sync_key = user_text.get("bimpipe_sync_key") or f"{slugify(layer_path)}/{slugify(name) if name else obj_id[:8]}"

        # Collect parameters from rule + UserText (bimpipe_param:<Name>)
        params: dict[str, Any] = dict(rule.get("parameters") or {})
        for uk, uv in user_text.items():
            if uk.startswith("bimpipe_param:"):
                params[uk[len("bimpipe_param:") :]] = uv
        if "Mark" not in params and name:
            params["Mark"] = name

        bb = geom.GetBoundingBox(True)
        min_z = round(bb.Min.Z * scale, 4)
        lvl_name = user_text.get("bimpipe_level") or rule.get("level") or nearest_level_name(min_z, levels_catalog)
        top_lvl = user_text.get("bimpipe_top_level") or rule.get("top_level")
        type_name = user_text.get("bimpipe_type") or rule.get("type_name")
        family_name = user_text.get("bimpipe_family") or rule.get("family_name")

        if kind in ("wall", "beam", "grid"):
            if not isinstance(geom, r.Curve):
                continue
            segs = curve_to_ir_segments(geom, scale)
            for si, seg in enumerate(segs):
                sk = unique_key(base_sync_key if len(segs) == 1 else f"{base_sync_key}/seg_{si}")
                item: dict[str, Any] = {"sync_key": sk, "kind": kind, "layer": layer_path, "curve": seg}
                if name:
                    item["name"] = name if len(segs) == 1 else f"{name}_{si}"
                if kind == "wall":
                    item["level"] = lvl_name
                    if top_lvl:
                        item["top_level"] = top_lvl
                    if "bimpipe_height" in user_text:
                        item["height"] = float(user_text["bimpipe_height"])
                    elif "height" in rule:
                        item["height"] = float(rule["height"])
                    if type_name:
                        item["type_name"] = type_name
                    if "structural" in rule:
                        item["structural"] = bool(rule["structural"])
                    if "location_line" in rule:
                        item["location_line"] = str(rule["location_line"])
                elif kind == "beam":
                    item["level"] = lvl_name
                    if family_name:
                        item["family_name"] = family_name
                    if type_name:
                        item["type_name"] = type_name
                if params:
                    item["parameters"] = dict(params)
                elements.append(item)

        elif kind in ("floor", "roof", "ceiling"):
            if not isinstance(geom, r.Curve):
                continue
            segs = curve_to_ir_segments(geom, scale)
            if not segs:
                continue
            slab_item: dict[str, Any] = {
                "sync_key": unique_key(base_sync_key),
                "kind": kind,
                "layer": layer_path,
                "level": lvl_name,
                "boundary": segs,
            }
            if name:
                slab_item["name"] = name
            if type_name:
                slab_item["type_name"] = type_name
            if "structural" in rule:
                slab_item["structural"] = bool(rule["structural"])
            if "offset" in rule:
                slab_item["offset"] = float(rule["offset"])
            if params:
                slab_item["parameters"] = dict(params)
            pending_slabs.append(slab_item)

        elif kind == "column":
            if isinstance(geom, r.Point):
                base_pt = pt3(geom.Location, scale)
                rot_deg = 0.0
            elif isinstance(geom, r.InstanceReferenceGeometry):
                xf = geom.Xform
                base_pt = [round(xf.M03 * scale, 4), round(xf.M13 * scale, 4), round(xf.M23 * scale, 4)]
                rot_deg = round(math.degrees(math.atan2(xf.M10, xf.M00)), 4)
            elif isinstance(geom, r.Curve):
                base_pt = pt3(geom.PointAtStart, scale)
                rot_deg = 0.0
            else:
                base_pt = [
                    round((bb.Min.X + bb.Max.X) * 0.5 * scale, 4),
                    round((bb.Min.Y + bb.Max.Y) * 0.5 * scale, 4),
                    min_z,
                ]
                rot_deg = 0.0

            col: dict[str, Any] = {
                "sync_key": unique_key(base_sync_key),
                "kind": "column",
                "layer": layer_path,
                "level": lvl_name,
                "base_point": base_pt,
                "rotation_deg": rot_deg,
                "structural": bool(rule.get("structural", True)),
            }
            if top_lvl:
                col["top_level"] = top_lvl
            if family_name:
                col["family_name"] = family_name
            if type_name:
                col["type_name"] = type_name
            if params:
                col["parameters"] = dict(params)
            elements.append(col)

        elif kind == "family_instance":
            fi: dict[str, Any] = {
                "sync_key": unique_key(base_sync_key),
                "kind": "family_instance",
                "layer": layer_path,
                "family_name": family_name or (idefs_by_id.get(str(geom.ParentIdefId), "Generic") if isinstance(geom, r.InstanceReferenceGeometry) else "Generic"),
                "type_name": type_name or "Standard",
            }
            if rule.get("adaptive") and isinstance(geom, r.PolylineCurve):
                pts = [pt3(geom.Point(i), scale) for i in range(geom.PointCount)]
                if len(pts) >= 2 and pts[0] == pts[-1]:
                    pts = pts[:-1]
                fi["adaptive_points"] = pts
            elif isinstance(geom, r.Point):
                fi["location"] = pt3(geom.Location, scale)
                fi["level"] = lvl_name
            elif isinstance(geom, r.InstanceReferenceGeometry):
                xf = geom.Xform
                fi["location"] = [round(xf.M03 * scale, 4), round(xf.M13 * scale, 4), round(xf.M23 * scale, 4)]
                fi["rotation_deg"] = round(math.degrees(math.atan2(xf.M10, xf.M00)), 4)
                fi["level"] = lvl_name
            else:
                fi["location"] = [
                    round((bb.Min.X + bb.Max.X) * 0.5 * scale, 4),
                    round((bb.Min.Y + bb.Max.Y) * 0.5 * scale, 4),
                    min_z,
                ]
                fi["level"] = lvl_name
            if params:
                fi["parameters"] = dict(params)
            elements.append(fi)

        elif kind == "direct_shape":
            ds: dict[str, Any] = {
                "sync_key": unique_key(base_sync_key),
                "kind": "direct_shape",
                "layer": layer_path,
                "name": name or base_sync_key,
                "category": user_text.get("bimpipe_category") or rule.get("category") or "OST_GenericModel",
            }
            if rule.get("material"):
                ds["material"] = str(rule["material"])
            if isinstance(geom, r.Mesh):
                ds["mesh"] = mesh_to_ir(geom, scale)
            elif isinstance(geom, (r.Brep, r.Extrusion, r.SubD, r.Surface)):
                ds["geometry_ref"] = brep_to_blob_and_fallback(
                    geom, model.Settings.ModelUnitSystem, target_units, scale, blobs_dir, obj_id
                )
            else:
                continue
            if params:
                ds["parameters"] = dict(params)
            elements.append(ds)

    # 4. Pair nested slab curves on the same layer/level as floor openings automatically
    if pending_slabs:
        bboxes = [loop_bbox_xy(s["boundary"]) for s in pending_slabs]
        absorbed: set[int] = set()
        for i, inner in enumerate(pending_slabs):
            for j, outer in enumerate(pending_slabs):
                if i == j or i in absorbed:
                    continue
                if inner["kind"] == outer["kind"] and inner["layer"] == outer["layer"] and bbox_contains(bboxes[j], bboxes[i]):
                    outer.setdefault("openings", []).append(inner["boundary"])
                    absorbed.add(i)
                    break
        for i, slab in enumerate(pending_slabs):
            if i not in absorbed:
                elements.append(slab)

    ir_doc = {
        "schema_version": "0.1",
        "units": target_units,
        "coord_system": coord_system,
        "source": {
            "id": source_id,
            "tool": "bimpipe-rhino",
            "file": str(src_path),
            "generated_at": datetime.now(timezone.utc).isoformat().replace("+00:00", "Z"),
        },
        "elements": elements,
    }

    payload = json.dumps(ir_doc, ensure_ascii=False, indent=2 if args.out else None)
    if args.out:
        out_path = Path(args.out)
        out_path.parent.mkdir(parents=True, exist_ok=True)
        out_path.write_text(payload, encoding="utf-8")
        print(f"Read {len(elements)} elements from {src_path.name} -> {out_path}", file=sys.stderr)
    else:
        sys.stdout.reconfigure(encoding="utf-8")
        print(payload)
    return 0


def ir_curve_to_rhino(seg: dict[str, Any]) -> Any:
    ctype = (seg.get("type") or "").lower()
    if ctype == "line":
        s, e = seg["start"], seg["end"]
        return r.LineCurve(r.Point3d(s[0], s[1], s[2]), r.Point3d(e[0], e[1], e[2]))
    if ctype == "arc":
        s, m, e = seg["start"], seg["mid"], seg["end"]
        return r.ArcCurve(r.Arc(r.Point3d(s[0], s[1], s[2]), r.Point3d(m[0], m[1], m[2]), r.Point3d(e[0], e[1], e[2])))
    if ctype == "nurbs":
        pts = [r.Point3d(p[0], p[1], p[2]) for p in seg["control_points"]]
        return r.NurbsCurve.Create(False, int(seg.get("degree", 3)), pts)
    return None


def cmd_write(args: argparse.Namespace) -> int:
    if args.input and args.input != "-":
        raw = Path(args.input).read_text(encoding="utf-8")
    else:
        sys.stdin.reconfigure(encoding="utf-8")
        raw = sys.stdin.read()

    doc = json.loads(raw)
    units = (doc.get("units") or "mm").lower()
    model = r.File3dm()
    model.Settings.ModelUnitSystem = r.UnitSystem.Meters if units == "m" else r.UnitSystem.Millimeters

    layer_indices: dict[str, int] = {}

    def ensure_layer(full_path: str) -> int:
        if full_path in layer_indices:
            return layer_indices[full_path]
        parts = full_path.split("::")
        parent_id = None
        acc = ""
        last_idx = 0
        for part in parts:
            acc = f"{acc}::{part}" if acc else part
            if acc in layer_indices:
                for lyr in model.Layers:
                    if lyr.Index == layer_indices[acc]:
                        parent_id = lyr.Id
                        last_idx = lyr.Index
                        break
                continue
            lyr = r.Layer()
            lyr.Name = part
            if parent_id is not None:
                lyr.ParentLayerId = parent_id
            if acc in LAYER_COLORS:
                lyr.Color = LAYER_COLORS[acc]
            model.Layers.Add(lyr)
            created = list(model.Layers)[-1]
            layer_indices[acc] = created.Index
            parent_id = created.Id
            last_idx = created.Index
        return last_idx

    kind_layer_map = {
        "level": "BIMPIPE::Levels",
        "grid": "BIMPIPE::Grids",
        "wall": "BIMPIPE::Walls",
        "floor": "BIMPIPE::Floors",
        "roof": "BIMPIPE::Roofs",
        "ceiling": "BIMPIPE::Ceilings",
        "column": "BIMPIPE::Columns",
        "beam": "BIMPIPE::Beams",
        "family_instance": "BIMPIPE::FamilyInstances",
        "direct_shape": "BIMPIPE::DirectShapes",
        "room": "BIMPIPE::Rooms",
        "area": "BIMPIPE::Rooms",
    }

    written = 0
    include_analysis = not getattr(args, "no_analysis", False)
    levels_z: dict[str, float] = {}
    for el in doc.get("elements") or []:
        if el.get("kind") == "level":
            z_val = float(el.get("elevation", 0.0))
            if el.get("name"):
                levels_z[str(el["name"]).lower()] = z_val
            if el.get("sync_key"):
                levels_z[str(el["sync_key"]).lower()] = z_val

    severity_rank = {"fail": 3, "warn": 2, "ok": 1, "info": 0}

    def pick_primary_annotation(anns: list[dict[str, Any]]) -> dict[str, Any] | None:
        eng = [a for a in anns if a.get("domain") in ("structural", "insolation", "daylight", "agr") and a.get("color_rgb")]
        if not eng:
            return None
        return max(eng, key=lambda a: (1 if a.get("domain") in ("structural", "insolation") else 0, severity_rank.get(a.get("status", "info"), 0)))

    def apply_rgb(attr: r.ObjectAttributes, rgb: list[int] | tuple[int, int, int]) -> None:
        attr.ColorSource = r.ObjectColorSource.ColorFromObject
        attr.ObjectColor = (int(rgb[0]), int(rgb[1]), int(rgb[2]), 255)

    for el in doc.get("elements") or []:
        kind = (el.get("kind") or "").lower()
        layer_name = kind_layer_map.get(kind, "BIMPIPE::Other")
        l_idx = ensure_layer(layer_name)

        attrs = r.ObjectAttributes()
        attrs.LayerIndex = l_idx
        attrs.Name = str(el.get("name") or el.get("sync_key") or kind)
        attrs.SetUserString("bimpipe_sync_key", str(el.get("sync_key", "")))
        attrs.SetUserString("bimpipe_kind", kind)
        if el.get("type_name"):
            attrs.SetUserString("bimpipe_type", str(el["type_name"]))
        if el.get("level"):
            attrs.SetUserString("bimpipe_level", str(el["level"]))
        if el.get("top_level"):
            attrs.SetUserString("bimpipe_top_level", str(el["top_level"]))
        if el.get("height") is not None:
            attrs.SetUserString("bimpipe_height", str(el["height"]))

        revit_meta = el.get("revit") or {}
        if revit_meta.get("unique_id"):
            attrs.SetUserString("revit_unique_id", str(revit_meta["unique_id"]))
        if revit_meta.get("element_id") is not None:
            attrs.SetUserString("revit_element_id", str(revit_meta["element_id"]))
        if revit_meta.get("category"):
            attrs.SetUserString("revit_category", str(revit_meta["category"]))

        for pk, pv in (el.get("parameters") or {}).items():
            attrs.SetUserString(f"bimpipe_param:{pk}", str(pv))

        anns = el.get("annotations") or []
        if include_analysis and anns:
            primary = pick_primary_annotation(anns)
            if primary and primary.get("color_rgb"):
                apply_rgb(attrs, primary["color_rgb"])
            for ann in anns:
                dom = ann.get("domain", "custom")
                attrs.SetUserString(f"bimpipe_analysis:{dom}:status", str(ann.get("status", "")))
                if ann.get("message"):
                    attrs.SetUserString(f"bimpipe_analysis:{dom}:message", str(ann["message"]))

        if kind == "level":
            z = float(el.get("elevation", 0.0))
            span = 1.0 if units == "m" else 1000.0
            model.Objects.AddCurve(r.LineCurve(r.Point3d(0, 0, z), r.Point3d(span, 0, z)), attrs)
            written += 1

        elif kind in ("grid", "wall", "beam"):
            c = ir_curve_to_rhino(el["curve"])
            if c is not None:
                model.Objects.AddCurve(c, attrs)
                written += 1

        elif kind in ("floor", "roof", "ceiling"):
            for loop in [el.get("boundary") or [], *(el.get("openings") or [])]:
                pc = r.PolyCurve()
                for seg in loop:
                    c = ir_curve_to_rhino(seg)
                    if c is not None:
                        pc.Append(c)
                if pc.SegmentCount > 0:
                    model.Objects.AddCurve(pc, attrs)
                    written += 1

        elif kind == "column":
            p = el["base_point"]
            model.Objects.AddPoint(r.Point3d(p[0], p[1], p[2]), attrs)
            written += 1

        elif kind == "family_instance":
            if el.get("adaptive_points"):
                pts = [r.Point3d(p[0], p[1], p[2]) for p in el["adaptive_points"]]
                pts.append(pts[0])
                model.Objects.AddCurve(r.PolylineCurve(pts), attrs)
                written += 1
            elif el.get("location"):
                p = el["location"]
                model.Objects.AddPoint(r.Point3d(p[0], p[1], p[2]), attrs)
                written += 1

        elif kind == "direct_shape":
            mesh_dict = el.get("mesh") or (el.get("geometry_ref") or {}).get("fallback_mesh")
            if mesh_dict:
                m = r.Mesh()
                for v in mesh_dict["vertices"]:
                    m.Vertices.Add(float(v[0]), float(v[1]), float(v[2]))
                for f in mesh_dict["faces"]:
                    if len(f) == 3:
                        m.Faces.AddFace(int(f[0]), int(f[1]), int(f[2]))
                    elif len(f) >= 4:
                        m.Faces.AddFace(int(f[0]), int(f[1]), int(f[2]), int(f[3]))
                m.Normals.ComputeNormals()
                model.Objects.AddMesh(m, attrs)
                written += 1
            elif (el.get("geometry_ref") or {}).get("format") == "3dm":
                ref_path = Path(el["geometry_ref"]["path"])
                if ref_path.exists():
                    ref_doc = r.File3dm.Read(str(ref_path))
                    if ref_doc is not None:
                        for robj in ref_doc.Objects:
                            if isinstance(robj.Geometry, r.Brep):
                                model.Objects.AddBrep(robj.Geometry, attrs)
                                written += 1
                            elif isinstance(robj.Geometry, r.Extrusion):
                                model.Objects.AddExtrusion(robj.Geometry, attrs)
                                written += 1
                            elif isinstance(robj.Geometry, r.Mesh):
                                model.Objects.AddMesh(robj.Geometry, attrs)
                                written += 1

        elif kind in ("room", "area") and el.get("location"):
            p = el["location"]
            model.Objects.AddPoint(r.Point3d(p[0], p[1], p[2]), attrs)
            written += 1

        # Emit 3D analysis overlays for Rhino Shaded/Arctic inspection (deformed curves, facade meshes, rays, TextDots)
        if include_analysis and anns:
            for ann in anns:
                vis = ann.get("visualization") or {}
                dom = ann.get("domain", "")
                rgb = ann.get("color_rgb") or [80, 80, 80]

                # 1. Deformed structural centerline + deflection ticks
                if dom == "structural" and vis.get("deformed_points"):
                    def_l = ensure_layer("BIMPIPE::Analysis::Deformed")
                    def_attrs = r.ObjectAttributes()
                    def_attrs.LayerIndex = def_l
                    def_attrs.Name = f"{attrs.Name}_deformed"
                    apply_rgb(def_attrs, rgb)
                    def_attrs.SetUserString("bimpipe_sync_key", str(el.get("sync_key", "")))
                    dpts = [r.Point3d(p[0], p[1], p[2]) for p in vis["deformed_points"]]
                    if len(dpts) >= 2:
                        model.Objects.AddCurve(r.PolylineCurve(dpts), def_attrs)
                        written += 1
                    opts = [r.Point3d(p[0], p[1], p[2]) for p in (vis.get("original_points") or [])]
                    for op, dp in zip(opts, dpts):
                        if op.DistanceTo(dp) > (0.005 if units == "m" else 5.0):
                            model.Objects.AddCurve(r.LineCurve(op, dp), def_attrs)
                            written += 1

                # 2. Colored vertical facade surface mesh + 3D solar ray fan for insolation
                if dom == "insolation":
                    if kind == "wall" and (el.get("curve") or {}).get("type") == "line":
                        c = el["curve"]
                        z0 = levels_z.get(str(el.get("level", "")).lower(), float(c["start"][2]))
                        top_k = str(el.get("top_level") or "").lower()
                        z1 = levels_z[top_k] if top_k in levels_z else (z0 + float(el.get("height", 3.6 if units == "m" else 3600.0)))
                        fm = r.Mesh()
                        fm.Vertices.Add(c["start"][0], c["start"][1], z0)
                        fm.Vertices.Add(c["end"][0], c["end"][1], z0)
                        fm.Vertices.Add(c["end"][0], c["end"][1], z1)
                        fm.Vertices.Add(c["start"][0], c["start"][1], z1)
                        fm.Faces.AddFace(0, 1, 2, 3)
                        fm.Normals.ComputeNormals()
                        ins_attrs = r.ObjectAttributes()
                        ins_attrs.LayerIndex = ensure_layer("BIMPIPE::Analysis::Insolation")
                        ins_attrs.Name = f"{attrs.Name}_insolation"
                        apply_rgb(ins_attrs, rgb)
                        ins_attrs.SetUserString("bimpipe_sync_key", str(el.get("sync_key", "")))
                        model.Objects.AddMesh(fm, ins_attrs)
                        written += 1

                    tp = vis.get("test_point")
                    if tp:
                        tp3 = r.Point3d(tp[0], tp[1], tp[2])
                        lit_l = ensure_layer("BIMPIPE::Analysis::SunPath")
                        blk_l = ensure_layer("BIMPIPE::Analysis::SunBlocked")
                        for tip in vis.get("rays_lit") or []:
                            ra = r.ObjectAttributes()
                            ra.LayerIndex = lit_l
                            apply_rgb(ra, [245, 185, 45])
                            model.Objects.AddCurve(r.LineCurve(tp3, r.Point3d(tip[0], tip[1], tip[2])), ra)
                            written += 1
                        for tip in vis.get("rays_blocked") or []:
                            ra = r.ObjectAttributes()
                            ra.LayerIndex = blk_l
                            apply_rgb(ra, [195, 85, 80])
                            model.Objects.AddCurve(r.LineCurve(tp3, r.Point3d(tip[0], tip[1], tip[2])), ra)
                            written += 1

                # 3. 3D TextDot label
                if vis.get("label_point") and vis.get("label_text") and dom in ("structural", "insolation"):
                    lp = vis["label_point"]
                    la = r.ObjectAttributes()
                    la.LayerIndex = ensure_layer("BIMPIPE::Analysis::Labels")
                    la.Name = f"{attrs.Name}_{dom}_label"
                    apply_rgb(la, rgb)
                    td = r.TextDot(str(vis["label_text"]), r.Point3d(lp[0], lp[1], lp[2]))
                    model.Objects.AddTextDot(td, la)
                    written += 1

    # Emit global 3D solar path arc & hourly markers from diagnostics[]
    if include_analysis:
        for diag in doc.get("diagnostics") or []:
            svis = diag.get("visualization") or {}
            arc_pts = svis.get("sun_arc_points") or []
            if len(arc_pts) >= 2:
                sp_l = ensure_layer("BIMPIPE::Analysis::SunPath")
                sa = r.ObjectAttributes()
                sa.LayerIndex = sp_l
                sa.Name = "SunPath_Arc"
                apply_rgb(sa, [245, 175, 45])
                model.Objects.AddCurve(r.PolylineCurve([r.Point3d(p[0], p[1], p[2]) for p in arc_pts]), sa)
                written += 1
                for hm in svis.get("sun_hour_markers") or []:
                    mp = hm["point"]
                    ha = r.ObjectAttributes()
                    ha.LayerIndex = sp_l
                    ha.Name = f"Sun_{hm['hour']}"
                    apply_rgb(ha, [245, 175, 45])
                    model.Objects.AddTextDot(r.TextDot(str(hm["hour"]), r.Point3d(mp[0], mp[1], mp[2])), ha)
                    written += 1

    out_path = Path(args.out).resolve()
    out_path.parent.mkdir(parents=True, exist_ok=True)
    ok = model.Write(str(out_path), 7)
    if not ok:
        print(f"error: failed writing Rhino 3dm file '{out_path}'", file=sys.stderr)
        return 1
    print(f"Wrote {written} Rhino objects -> {out_path}", file=sys.stderr)
    return 0


def cmd_init_map(args: argparse.Namespace) -> int:
    if args.from_catalog:
        catalog = json.loads(Path(args.from_catalog).read_text(encoding="utf-8"))
    else:
        cmd = ["bimpipe"]
        if args.target:
            cmd.extend(["--target", args.target])
        cmd.extend(["pull", "--catalog"])
        proc = subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8")
        if proc.returncode != 0:
            print(f"error: bimpipe pull --catalog failed: {proc.stderr.strip()}", file=sys.stderr)
            return proc.returncode
        catalog = json.loads(proc.stdout)

    levels = [
        {"name": lvl["name"], "elevation": lvl["elevation_mm"]}
        for lvl in (catalog.get("levels") or [])
    ]
    wall_type = (catalog.get("wall_types") or [{}])[0].get("name", "Generic - 200mm")
    floor_type = (catalog.get("floor_types") or [{}])[0].get("name", "Generic - 250mm")
    fam_syms = catalog.get("family_symbols") or []
    col_sym = next((s for s in fam_syms if "col" in s.get("category", "").lower() or "колон" in s.get("category", "").lower()), {})
    beam_sym = next((s for s in fam_syms if "fram" in s.get("category", "").lower() or "каркас" in s.get("category", "").lower()), {})

    mapping = {
        "schema_version": "0.1",
        "units": "mm",
        "source_id": f"rhino:{slugify(catalog.get('document', 'project'))}",
        "coord_system": {"origin": "project_base", "offset": [0, 0, 0], "rotation_deg": 0},
        "levels": levels,
        "rules": [
            {"match": {"layer": "*GRID*"}, "kind": "grid"},
            {"match": {"layer": "*WALL*"}, "kind": "wall", "type_name": wall_type, "height": 3600},
            {"match": {"layer": "*FLOOR*"}, "kind": "floor", "type_name": floor_type},
            {"match": {"layer": "*SLAB*"}, "kind": "floor", "type_name": floor_type},
            {
                "match": {"layer": "*COL*"},
                "kind": "column",
                "family_name": col_sym.get("family", ""),
                "type_name": col_sym.get("name", ""),
                "structural": True,
            },
            {
                "match": {"layer": "*BEAM*"},
                "kind": "beam",
                "family_name": beam_sym.get("family", ""),
                "type_name": beam_sym.get("name", ""),
            },
            {"match": {"geometry_type": "brep"}, "kind": "direct_shape", "category": "OST_GenericModel"},
            {"match": {"geometry_type": "mesh"}, "kind": "direct_shape", "category": "OST_GenericModel"},
        ],
    }

    yaml_text = yaml.safe_dump(mapping, sort_keys=False, allow_unicode=True)
    if args.out:
        Path(args.out).write_text(yaml_text, encoding="utf-8")
        print(f"Generated mapping from Revit '{catalog.get('document')}' -> {args.out}", file=sys.stderr)
    else:
        sys.stdout.reconfigure(encoding="utf-8")
        print(yaml_text)
    return 0


def find_rhinocode_exe() -> Path | None:
    env_exe = os.environ.get("BIMPIPE_RHINOCODE_EXE")
    if env_exe and Path(env_exe).exists():
        return Path(env_exe)
    for ver in ("Rhino 9", "Rhino 9 WIP", "Rhino 8"):
        p = Path(f"C:/Program Files/{ver}/System/rhinocode.exe")
        if p.exists():
            return p
    return None


def rhinocode_list_instances(exe: Path) -> list[dict[str, Any]]:
    proc = subprocess.run([str(exe), "list"], capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=10)
    if proc.returncode != 0:
        return []
    instances: list[dict[str, Any]] = []
    for line in proc.stdout.splitlines():
        s = line.strip()
        if not s or s.startswith("PID"):
            continue
        parts = s.split(None, 3)
        if len(parts) >= 2 and parts[0].isdigit():
            instances.append(
                {
                    "pid": int(parts[0]),
                    "id": parts[1],
                    "doc": parts[2] if len(parts) >= 3 else "",
                    "path": parts[3] if len(parts) >= 4 else "",
                }
            )
    return instances


def rhinocode_run_python(
    exe: Path,
    script_body: str,
    status_path: Path,
    rhino_id: str | None = None,
    timeout: float = 30.0,
) -> tuple[int, str, str, dict[str, Any] | None]:
    """Run a CPython 3 script inside live Rhino via rhinocode.exe and wait for atomic status_path."""
    tmp_py = Path(tempfile.gettempdir()) / f"bimpipe_rc_{os.getpid()}_{hashlib.sha1(script_body.encode()).hexdigest()[:8]}.py"
    if status_path.exists():
        status_path.unlink()
    tmp_py.write_text("#! python3\n" + script_body, encoding="utf-8")
    try:
        cmd = [str(exe)]
        if rhino_id:
            cmd.extend(["-r", rhino_id])
        cmd.extend(["script", str(tmp_py)])
        proc = subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=timeout)
        if proc.returncode != 0:
            return proc.returncode, proc.stdout, proc.stderr, None

        # rhinocode.exe dispatches asynchronously over Rhino's pipe; poll until script writes status_path
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if status_path.exists():
                try:
                    data = json.loads(status_path.read_text(encoding="utf-8"))
                    return 0, proc.stdout, proc.stderr, data
                except Exception:
                    pass
            time.sleep(0.05)
        return 0, proc.stdout, proc.stderr, None
    finally:
        try:
            tmp_py.unlink(missing_ok=True)
        except Exception:
            pass


def rhino_http_get(endpoint: str, path: str, timeout: float = 3.0) -> str:
    req = urllib.request.Request(f"{endpoint.rstrip('/')}{path}", method="GET")
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        return resp.read().decode("utf-8", errors="replace")


def rhino_http_post_script(endpoint: str, script: str, timeout: float = 30.0) -> str:
    data = script.encode("utf-8")
    req = urllib.request.Request(
        f"{endpoint.rstrip('/')}/run-script",
        data=data,
        headers={"Content-Type": "text/plain; charset=utf-8"},
        method="POST",
    )
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        return resp.read().decode("utf-8", errors="replace")


def resolve_live_transport(args: argparse.Namespace) -> tuple[str, Path | None, list[dict[str, Any]], str]:
    endpoint = args.endpoint or os.environ.get("BIMPIPE_RHINO_ENDPOINT") or "http://localhost:9000"
    transport = getattr(args, "transport", "auto") or "auto"
    rc_exe = find_rhinocode_exe()
    rc_instances = rhinocode_list_instances(rc_exe) if rc_exe else []

    if transport == "rhinocode":
        return "rhinocode", rc_exe, rc_instances, endpoint
    if transport == "http":
        return "http", rc_exe, rc_instances, endpoint

    # Auto mode: prefer official zero-click rhinocode.exe when an active Rhino 8/9 instance is discovered
    if rc_exe and rc_instances:
        return "rhinocode", rc_exe, rc_instances, endpoint
    return "http", rc_exe, rc_instances, endpoint


def pick_rhino_id(instances: list[dict[str, Any]], selector: str | None) -> str | None:
    if not instances:
        return None
    if not selector:
        return instances[0]["id"]
    for inst in instances:
        if selector == str(inst["pid"]) or selector == inst["id"] or selector.lower() in (inst.get("doc") or "").lower():
            return inst["id"]
    return selector


def cmd_live(args: argparse.Namespace) -> int:
    transport, rc_exe, rc_instances, endpoint = resolve_live_transport(args)
    rhino_id = pick_rhino_id(rc_instances, getattr(args, "rhino", None))

    if args.live_cmd == "status":
        http_ok = False
        http_preview = ""
        try:
            ctx = rhino_http_get(endpoint, "/get-context", timeout=1.5)
            http_ok = True
            http_preview = ctx[:200]
        except Exception:
            http_ok = False

        ok = (len(rc_instances) > 0) or http_ok
        payload = {
            "ok": ok,
            "preferred_transport": "rhinocode" if rc_instances else ("http" if http_ok else "none"),
            "rhinocode_exe": str(rc_exe) if rc_exe else None,
            "rhinocode_instances": rc_instances,
            "http_endpoint": endpoint,
            "http_bridge_ok": http_ok,
        }
        if http_preview:
            payload["http_preview"] = http_preview
        print(json.dumps(payload, ensure_ascii=False))
        return 0 if ok else 3

    if args.live_cmd == "exec":
        script_path = Path(args.script).resolve()
        if not script_path.exists():
            print(f"error: script not found: {script_path}", file=sys.stderr)
            return 2
        if transport == "rhinocode" and rc_exe and rc_instances:
            cmd = [str(rc_exe)]
            if rhino_id:
                cmd.extend(["-r", rhino_id])
            cmd.extend(["script", str(script_path)])
            proc = subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=60)
            if proc.stdout:
                print(proc.stdout, end="")
            if proc.stderr:
                print(proc.stderr, end="", file=sys.stderr)
            return proc.returncode
        print("error: live exec requires a running Rhino 8.25+/9 instance reachable via rhinocode.exe", file=sys.stderr)
        return 3

    if args.live_cmd == "pull":
        tmp_3dm = Path(tempfile.gettempdir()) / f"bimpipe_live_rhino_{os.getpid()}.3dm"
        tmp_status = Path(tempfile.gettempdir()) / f"bimpipe_live_status_{os.getpid()}.json"
        if tmp_3dm.exists():
            tmp_3dm.unlink()
        if tmp_status.exists():
            tmp_status.unlink()

        if transport == "rhinocode" and rc_exe and rc_instances:
            py_script = f"""
import json, os, Rhino
doc = Rhino.RhinoDoc.ActiveDoc
out_path = {json.dumps(str(tmp_3dm))}
status_path = {json.dumps(str(tmp_status))}
err_msg = ""
ok = False
count = 0
doc_name = ""
try:
    if doc is not None:
        doc_name = doc.Name or ""
        count = doc.Objects.Count
        opts = Rhino.FileIO.FileWriteOptions()
        opts.WriteSelectedObjectsOnly = {str(bool(args.selected))}
        ok = bool(doc.WriteFile(out_path, opts))
        if not ok and count == 0:
            empty = Rhino.FileIO.File3dm()
            empty.Settings.ModelUnitSystem = doc.ModelUnitSystem
            ok = bool(empty.Write(out_path, 7))
except Exception as ex:
    err_msg = str(ex)
tmp_s = status_path + ".tmp"
with open(tmp_s, "w", encoding="utf-8") as f:
    json.dump({{"ok": ok, "doc_name": doc_name, "objects": count, "error": err_msg}}, f)
os.replace(tmp_s, status_path)
"""
            rc, out, err, st = rhinocode_run_python(rc_exe, py_script, tmp_status, rhino_id=rhino_id)
            if rc != 0 or not st or not st.get("ok") or not tmp_3dm.exists():
                detail = (st.get("error") if st else "") or (err or out).strip() or "timed out waiting for Rhino script"
                print(f"error: rhinocode live pull failed (rc={rc}): {detail}", file=sys.stderr)
                return 3
        else:
            escaped = str(tmp_3dm).replace("\\", "\\\\")
            selected_only = "true" if args.selected else "false"
            cs = f"""
var opts = new Rhino.FileIO.FileWriteOptions();
opts.WriteSelectedObjectsOnly = {selected_only};
bool ok = doc.WriteFile("{escaped}", opts);
if (!ok) throw new System.Exception("Rhino doc.WriteFile failed.");
"""
            try:
                rhino_http_post_script(endpoint, cs, timeout=30.0)
            except Exception as ex:
                print(f"error: live Rhino bridge unreachable (rhinocode + {endpoint}): {ex}", file=sys.stderr)
                return 3

        read_args = argparse.Namespace(
            file=str(tmp_3dm),
            map=args.map,
            units=args.units,
            source_id=args.source_id or "rhino:live",
            blobs_dir=args.blobs_dir,
            out=args.out,
            include_hidden=False,
        )
        return cmd_read(read_args)

    if args.live_cmd == "push":
        tmp_3dm = Path(tempfile.gettempdir()) / f"bimpipe_live_push_{os.getpid()}.3dm"
        tmp_status = Path(tempfile.gettempdir()) / f"bimpipe_live_push_status_{os.getpid()}.json"
        if tmp_status.exists():
            tmp_status.unlink()

        write_args = argparse.Namespace(out=str(tmp_3dm), input=args.input, no_analysis=getattr(args, "no_analysis", False))
        rc = cmd_write(write_args)
        if rc != 0:
            return rc

        prefix = (args.layer_prefix or "BIMPIPE").replace('"', "")
        if transport == "rhinocode" and rc_exe and rc_instances:
            py_script = f"""
import json, os, System, Rhino
doc = Rhino.RhinoDoc.ActiveDoc
prefix = {json.dumps(prefix)}
do_replace = {str(bool(args.replace))}
src_path = {json.dumps(str(tmp_3dm))}
status_path = {json.dumps(str(tmp_status))}
err_msg = ""
added = 0
doc_name = ""
ok = False
try:
    if doc is None:
        raise RuntimeError("No active Rhino document")
    doc_name = doc.Name or ""
    if do_replace:
        for obj in list(doc.Objects):
            lyr = doc.Layers.FindIndex(obj.Attributes.LayerIndex)
            if lyr is not None and (lyr.FullPath == prefix or lyr.FullPath.startswith(prefix + "::")):
                doc.Objects.Delete(obj, True)

    src = Rhino.FileIO.File3dm.Read(src_path)
    if src is None:
        raise RuntimeError("Failed reading temp 3dm: " + src_path)

    layer_map = {{}}
    id_map = {{}}
    for l in src.Layers:
        idx = doc.Layers.FindByFullPath(l.FullPath, -1)
        if idx < 0:
            nl = Rhino.DocObjects.Layer()
            nl.Name = l.Name
            nl.Color = l.Color
            if l.ParentLayerId != System.Guid.Empty and l.ParentLayerId in id_map:
                nl.ParentLayerId = id_map[l.ParentLayerId]
            idx = doc.Layers.Add(nl)
        layer_map[l.Index] = idx
        doc_lyr = doc.Layers.FindIndex(idx)
        if doc_lyr is not None:
            id_map[l.Id] = doc_lyr.Id

    for obj in src.Objects:
        a = obj.Attributes.Duplicate()
        if a.LayerIndex in layer_map:
            a.LayerIndex = layer_map[a.LayerIndex]
        doc.Objects.Add(obj.Geometry, a)
        added += 1

    doc.Views.Redraw()
    ok = True
except Exception as ex:
    err_msg = str(ex)

tmp_s = status_path + ".tmp"
with open(tmp_s, "w", encoding="utf-8") as f:
    json.dump({{"ok": ok, "added": added, "doc_name": doc_name, "error": err_msg}}, f)
os.replace(tmp_s, status_path)
"""
            code, out, err, st = rhinocode_run_python(rc_exe, py_script, tmp_status, rhino_id=rhino_id)
            if code != 0 or not st or not st.get("ok"):
                detail = (st.get("error") if st else "") or (err or out).strip() or "timed out waiting for Rhino script"
                print(f"error: rhinocode live push failed (rc={code}): {detail}", file=sys.stderr)
                return 3
            print(f"Pushed {st.get('added', 0)} objects into live Rhino via rhinocode ({rhino_id})", file=sys.stderr)
            return 0

        escaped = str(tmp_3dm).replace("\\", "\\\\")
        clear_block = ""
        if args.replace:
            clear_block = f"""
foreach (var obj in doc.Objects.ToArray()) {{
    var lyr = doc.Layers.FindIndex(obj.Attributes.LayerIndex);
    if (lyr != null && (lyr.FullPath == "{prefix}" || lyr.FullPath.StartsWith("{prefix}::"))) {{
        doc.Objects.Delete(obj, true);
    }}
}}
"""
        cs = f"""
{clear_block}
var src = Rhino.FileIO.File3dm.Read("{escaped}");
if (src == null) throw new System.Exception("Failed reading temp 3dm.");
var layerMap = new System.Collections.Generic.Dictionary<int, int>();
var idMap = new System.Collections.Generic.Dictionary<System.Guid, System.Guid>();
foreach (var l in src.Layers) {{
    int idx = doc.Layers.FindByFullPath(l.FullPath, -1);
    if (idx < 0) {{
        var nl = new Rhino.DocObjects.Layer {{ Name = l.Name, Color = l.Color }};
        if (l.ParentLayerId != System.Guid.Empty && idMap.ContainsKey(l.ParentLayerId))
            nl.ParentLayerId = idMap[l.ParentLayerId];
        idx = doc.Layers.Add(nl);
    }}
    layerMap[l.Index] = idx;
    var docLyr = doc.Layers.FindIndex(idx);
    if (docLyr != null) idMap[l.Id] = docLyr.Id;
}}
foreach (var obj in src.Objects) {{
    var a = obj.Attributes.Duplicate();
    if (layerMap.ContainsKey(a.LayerIndex)) a.LayerIndex = layerMap[a.LayerIndex];
    doc.Objects.Add(obj.Geometry, a);
}}
doc.Views.Redraw();
"""
        try:
            rhino_http_post_script(endpoint, cs, timeout=30.0)
            print(f"Pushed context into live Rhino 8 ({endpoint})", file=sys.stderr)
            return 0
        except Exception as ex:
            print(f"error: live Rhino push failed (rhinocode + {endpoint}): {ex}", file=sys.stderr)
            return 3

    return 2


def build_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(prog="bimpipe-rhino", description="Headless .3dm & live Rhino 8 adapter for bimpipe.")
    sub = p.add_subparsers(dest="command", required=True)

    p_read = sub.add_parser("read", help="Read a .3dm file headlessly into Scene/BIM IR v0.1 JSON.")
    p_read.add_argument("file", help="Path to input .3dm file")
    p_read.add_argument("--map", help="Optional mapping.yaml file")
    p_read.add_argument("--units", choices=["mm", "m"], help="Target linear units (default: mm)")
    p_read.add_argument("--source-id", help="Override source.id namespace for Element Tracking")
    p_read.add_argument("--blobs-dir", help="Directory for out-of-band .3dm Brep blobs")
    p_read.add_argument("--include-hidden", action="store_true", help="Include objects on hidden Rhino layers")
    p_read.add_argument("-o", "--out", help="Write IR JSON to file instead of stdout")

    p_write = sub.add_parser("write", help="Write Scene/BIM IR v0.1 (from stdin or file) into a .3dm file.")
    p_write.add_argument("out", help="Output .3dm file path")
    p_write.add_argument("input", nargs="?", default="-", help="Input IR JSON file or '-' for stdin")
    p_write.add_argument("--no-analysis", action="store_true", help="Skip 3D analysis overlays (deformed curves, sun rays, TextDots)")

    p_init = sub.add_parser("init-map", help="Generate starter mapping.yaml from live Revit catalog.")
    p_init.add_argument("--target", help="Revit target selector (2024, 2026, pid:<n>)")
    p_init.add_argument("--from-catalog", help="Read catalog JSON from file instead of calling bimpipe")
    p_init.add_argument("-o", "--out", help="Write mapping.yaml to file instead of stdout")

    p_live = sub.add_parser("live", help="Crash-isolated live Rhino 8/9 connector (official rhinocode.exe CLI + RhinoAiMCP HTTP fallback).")
    p_live.add_argument("--transport", choices=["auto", "rhinocode", "http"], default="auto", help="Live transport (default: auto prefers rhinocode.exe)")
    p_live.add_argument("--rhino", help="Target Rhino PID, rhinocode ID, or document substring")
    p_live.add_argument("--endpoint", help="Rhino HTTP bridge fallback URL (default: http://localhost:9000)")
    live_sub = p_live.add_subparsers(dest="live_cmd", required=True)

    live_sub.add_parser("status", help="Check live Rhino 8/9 instances (rhinocode.exe + HTTP fallback)")

    p_lexec = live_sub.add_parser("exec", help="Execute a Python/C# RhinoCommon script inside live Rhino via rhinocode.exe")
    p_lexec.add_argument("script", help="Path to .py or .cs script to execute in Rhino")

    p_lp = live_sub.add_parser("pull", help="Export live Rhino model/selection into Scene/BIM IR v0.1")
    p_lp.add_argument("--selected", action="store_true", help="Export only selected objects")
    p_lp.add_argument("--map", help="Optional mapping.yaml")
    p_lp.add_argument("--units", choices=["mm", "m"])
    p_lp.add_argument("--source-id")
    p_lp.add_argument("--blobs-dir")
    p_lp.add_argument("-o", "--out")

    p_lpush = live_sub.add_parser("push", help="Push Scene/BIM IR v0.1 from stdin/file into live Rhino")
    p_lpush.add_argument("input", nargs="?", default="-")
    p_lpush.add_argument("--layer-prefix", default="BIMPIPE")
    p_lpush.add_argument("--replace", action="store_true", help="Clear existing BIMPIPE:: context objects first")
    p_lpush.add_argument("--no-analysis", action="store_true", help="Skip 3D analysis overlays")

    return p


def main() -> int:
    parser = build_parser()
    args = parser.parse_args()
    if args.command == "read":
        return cmd_read(args)
    if args.command == "write":
        return cmd_write(args)
    if args.command == "init-map":
        return cmd_init_map(args)
    if args.command == "live":
        return cmd_live(args)
    return 2


if __name__ == "__main__":
    raise SystemExit(main())
