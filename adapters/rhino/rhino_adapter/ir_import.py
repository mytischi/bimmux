"""Headless Scene/BIM IR v0.1/v0.2 -> .3dm writing logic (including BIMPIPE::MEP & analysis overlays)."""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path
from typing import Any

try:
    import rhino3dm as r
except ImportError:
    r = None  # type: ignore[assignment]

from .geometry import (
    GEOMETRY_DEFAULTS,
    LAYER_COLORS,
    MEP_KIND_COLORS,
    box_mesh_rhino,
    ir_curve_to_rhino,
)

KIND_LAYER_MAP: dict[str, str] = {
    "level": "BIMPIPE::Levels",
    "grid": "BIMPIPE::Grids",
    "wall": "BIMPIPE::Walls",
    "floor": "BIMPIPE::Floors",
    "roof": "BIMPIPE::Roofs",
    "ceiling": "BIMPIPE::Ceilings",
    "column": "BIMPIPE::Columns",
    "beam": "BIMPIPE::Beams",
    "family_instance": "BIMPIPE::FamilyInstances",
    "component_family": "BIMPIPE::FamilyInstances",
    "direct_shape": "BIMPIPE::DirectShapes",
    "toposolid": "BIMPIPE::Floors",
    "room": "BIMPIPE::Rooms",
    "area": "BIMPIPE::Rooms",
    "pipe": "BIMPIPE::MEP",
    "duct": "BIMPIPE::MEP",
    "cable_tray": "BIMPIPE::MEP",
    "conduit": "BIMPIPE::MEP",
    "mep_equipment": "BIMPIPE::MEP",
}


def write_ir_to_3dm(doc: dict[str, Any], out_path: Path, include_analysis: bool = True) -> int:
    """Write a Scene/BIM IR v0.1/v0.2 document into a Rhino .3dm file and return objects written."""
    if r is None:
        raise ImportError("rhino3dm is required to write .3dm files (pip install rhino3dm).")

    units = (doc.get("units") or "mm").lower()
    mm_to_doc = 0.001 if units == "m" else 1.0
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

    written = 0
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
        return max(
            eng,
            key=lambda a: (
                1 if a.get("domain") in ("structural", "insolation") else 0,
                severity_rank.get(a.get("status", "info"), 0),
            ),
        )

    def apply_rgb(attr: Any, rgb: list[int] | tuple[int, int, int]) -> None:
        attr.ColorSource = r.ObjectColorSource.ColorFromObject
        attr.ObjectColor = (int(rgb[0]), int(rgb[1]), int(rgb[2]), 255)

    default_wall_h = float(GEOMETRY_DEFAULTS["wall_default_height_mm"]) * mm_to_doc
    default_eq_size_mm = GEOMETRY_DEFAULTS.get("mep_equipment_size_mm") or [800.0, 600.0, 800.0]

    for el in doc.get("elements") or []:
        kind = (el.get("kind") or "").lower()
        layer_name = KIND_LAYER_MAP.get(kind, "BIMPIPE::Other")
        l_idx = ensure_layer(layer_name)

        attrs = r.ObjectAttributes()
        attrs.LayerIndex = l_idx
        attrs.Name = str(el.get("name") or el.get("sync_key") or kind)
        attrs.SetUserString("bimpipe_sync_key", str(el.get("sync_key", "")))
        attrs.SetUserString("bimpipe_kind", kind)
        if el.get("type_name"):
            attrs.SetUserString("bimpipe_type", str(el["type_name"]))
        if el.get("family_name"):
            attrs.SetUserString("bimpipe_family", str(el["family_name"]))
        if el.get("level"):
            attrs.SetUserString("bimpipe_level", str(el["level"]))
        if el.get("top_level"):
            attrs.SetUserString("bimpipe_top_level", str(el["top_level"]))
        if el.get("height") is not None:
            attrs.SetUserString("bimpipe_height", str(el["height"]))
        if el.get("category"):
            attrs.SetUserString("bimpipe_category", str(el["category"]))

        # Preserve IR v0.2 MEP metadata on UserStrings for roundtrip fidelity
        for mep_field in ("system_type", "shape", "diameter_mm", "width_mm", "depth_mm", "height_mm", "insulation_mm"):
            if el.get(mep_field) is not None:
                attrs.SetUserString(f"bimpipe_{mep_field}", str(el[mep_field]))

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
        applied_ann_color = False
        if include_analysis and anns:
            primary = pick_primary_annotation(anns)
            if primary and primary.get("color_rgb"):
                apply_rgb(attrs, primary["color_rgb"])
                applied_ann_color = True
            for ann in anns:
                dom = ann.get("domain", "custom")
                attrs.SetUserString(f"bimpipe_analysis:{dom}:status", str(ann.get("status", "")))
                if ann.get("message"):
                    attrs.SetUserString(f"bimpipe_analysis:{dom}:message", str(ann["message"]))

        if not applied_ann_color and kind in MEP_KIND_COLORS:
            apply_rgb(attrs, MEP_KIND_COLORS[kind])

        if kind == "level":
            z = float(el.get("elevation", 0.0))
            span = 1.0 if units == "m" else 1000.0
            model.Objects.AddCurve(r.LineCurve(r.Point3d(0, 0, z), r.Point3d(span, 0, z)), attrs)
            written += 1

        elif kind in ("grid", "wall", "beam"):
            if el.get("curve"):
                c = ir_curve_to_rhino(el["curve"])
                if c is not None:
                    model.Objects.AddCurve(c, attrs)
                    written += 1

        elif kind in ("pipe", "duct", "cable_tray", "conduit"):
            if el.get("curve"):
                c = ir_curve_to_rhino(el["curve"])
                if c is not None:
                    model.Objects.AddCurve(c, attrs)
                    written += 1

        elif kind == "mep_equipment":
            loc = el.get("location")
            if isinstance(loc, (list, tuple)) and len(loc) >= 3:
                w = float(el.get("width_mm") or default_eq_size_mm[0]) * mm_to_doc
                d = float(el.get("depth_mm") or default_eq_size_mm[1]) * mm_to_doc
                h = float(el.get("height_mm") or default_eq_size_mm[2]) * mm_to_doc
                rot = float(el.get("rotation_deg") or 0.0)
                eq_mesh = box_mesh_rhino([float(loc[0]), float(loc[1]), float(loc[2])], (w, d, h), rotation_deg=rot)
                model.Objects.AddMesh(eq_mesh, attrs)
                written += 1

        elif kind in ("floor", "roof", "ceiling", "toposolid"):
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

        elif kind in ("direct_shape", "component_family"):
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
                        z1 = levels_z[top_k] if top_k in levels_z else (z0 + float(el.get("height", default_wall_h)))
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

    out_resolved = out_path.resolve()
    out_resolved.parent.mkdir(parents=True, exist_ok=True)
    ok = model.Write(str(out_resolved), 7)
    if not ok:
        raise RuntimeError(f"failed writing Rhino 3dm file '{out_resolved}'")
    return written


def cmd_write(args: argparse.Namespace) -> int:
    if args.input and args.input != "-":
        raw = Path(args.input).read_text(encoding="utf-8")
    else:
        sys.stdin.reconfigure(encoding="utf-8")
        raw = sys.stdin.read()

    doc = json.loads(raw)
    out_path = Path(args.out).resolve()
    try:
        written = write_ir_to_3dm(doc, out_path, include_analysis=not getattr(args, "no_analysis", False))
    except Exception as ex:
        print(f"error: {ex}", file=sys.stderr)
        return 1
    print(f"Wrote {written} Rhino objects -> {out_path}", file=sys.stderr)
    return 0
