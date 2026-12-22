"""Headless .3dm -> Scene/BIM IR extraction and Revit catalog mapping generator."""

from __future__ import annotations

import argparse
import fnmatch
import json
import math
import subprocess
import sys
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

try:
    import rhino3dm as r
except ImportError:
    r = None  # type: ignore[assignment]

try:
    import yaml
except ImportError:
    yaml = None  # type: ignore[assignment]

from .geometry import (
    bbox_contains,
    brep_to_blob_and_fallback,
    curve_to_ir_segments,
    extract_user_text,
    geom_category_tag,
    loop_bbox_xy,
    mesh_to_ir,
    pt3,
    slugify,
    unit_scale_factor,
)

MEP_LINEAR_KINDS = ("pipe", "duct", "cable_tray", "conduit")
BIMMUX_VERSION = "0.8.6"


def _bimmux_version() -> str:
    root = Path(__file__).resolve().parents[3]
    ver_file = root / "VERSION"
    if ver_file.is_file():
        txt = ver_file.read_text(encoding="utf-8").strip().lstrip("vV")
        if txt:
            return txt
    return BIMMUX_VERSION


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


def _float_or_none(val: Any) -> float | None:
    if val is None or val == "":
        return None
    try:
        return float(val)
    except (TypeError, ValueError):
        return None


def cmd_read(args: argparse.Namespace) -> int:
    if r is None:
        print("error: rhino3dm is required to read .3dm files (pip install rhino3dm)", file=sys.stderr)
        return 2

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
        if yaml is None:
            print("error: pyyaml is required to read mapping files (pip install pyyaml)", file=sys.stderr)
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

    blobs_dir = Path(args.blobs_dir) if args.blobs_dir else (src_path.parent / ".bimmux" / "blobs")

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
    has_mep_elements = False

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
        kind = user_text.get("bimmux_kind") or (rule.get("kind") if rule else None)
        if not kind and "LEVEL" in layer_path.upper():
            kind = "level"
        if kind == "level":
            bb = obj.Geometry.GetBoundingBox(True)
            z = round(bb.Min.Z * scale, 4)
            lname = attrs.Name or user_text.get("bimmux_level") or f"L_{int(round(z))}"
            if not any(existing[0].lower() == lname.lower() for existing in levels_catalog):
                levels_catalog.append((lname, z))
                sk = unique_key(user_text.get("bimmux_sync_key") or f"level/{slugify(lname)}")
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
        if rule is None and "bimmux_kind" not in user_text:
            rule = infer_default_rule(layer_path, gtype, is_closed)

        kind = (user_text.get("bimmux_kind") or (rule.get("kind") if rule else "") or "").lower()
        if not kind or kind == "level" or kind == "ignore":
            continue

        rule = rule or {}
        base_sync_key = user_text.get("bimmux_sync_key") or f"{slugify(layer_path)}/{slugify(name) if name else obj_id[:8]}"

        # Collect parameters from rule + UserText (bimmux_param:<Name>)
        params: dict[str, Any] = dict(rule.get("parameters") or {})
        for uk, uv in user_text.items():
            if uk.startswith("bimmux_param:"):
                params[uk[len("bimmux_param:") :]] = uv
        if "Mark" not in params and name:
            params["Mark"] = name

        bb = geom.GetBoundingBox(True)
        min_z = round(bb.Min.Z * scale, 4)
        lvl_name = user_text.get("bimmux_level") or rule.get("level") or nearest_level_name(min_z, levels_catalog)
        top_lvl = user_text.get("bimmux_top_level") or rule.get("top_level")
        type_name = user_text.get("bimmux_type") or rule.get("type_name")
        family_name = user_text.get("bimmux_family") or rule.get("family_name")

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
                    if "bimmux_height" in user_text:
                        item["height"] = float(user_text["bimmux_height"])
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

        elif kind in MEP_LINEAR_KINDS:
            if not isinstance(geom, r.Curve):
                continue
            has_mep_elements = True
            segs = curve_to_ir_segments(geom, scale)
            for si, seg in enumerate(segs):
                if seg.get("type") != "line":
                    seg = {"type": "line", "start": pt3(geom.PointAtStart, scale), "end": pt3(geom.PointAtEnd, scale)}
                sk = unique_key(base_sync_key if len(segs) == 1 else f"{base_sync_key}/seg_{si}")
                mep_item: dict[str, Any] = {
                    "sync_key": sk,
                    "kind": kind,
                    "layer": layer_path,
                    "level": lvl_name,
                    "curve": seg,
                }
                if name:
                    mep_item["name"] = name if len(segs) == 1 else f"{name}_{si}"
                if type_name:
                    mep_item["type_name"] = type_name
                sys_type = user_text.get("bimmux_system_type") or rule.get("system_type")
                if sys_type:
                    mep_item["system_type"] = str(sys_type)
                shape = user_text.get("bimmux_shape") or rule.get("shape")
                if shape and kind == "duct":
                    mep_item["shape"] = str(shape)
                for dim_field in ("diameter_mm", "width_mm", "height_mm", "insulation_mm"):
                    val = _float_or_none(user_text.get(f"bimmux_{dim_field}") or rule.get(dim_field))
                    if val is not None and val > 0:
                        mep_item[dim_field] = val
                if params:
                    mep_item["parameters"] = dict(params)
                elements.append(mep_item)

        elif kind == "mep_equipment":
            has_mep_elements = True
            if isinstance(geom, r.Point):
                loc = pt3(geom.Location, scale)
            else:
                loc = [
                    round((bb.Min.X + bb.Max.X) * 0.5 * scale, 4),
                    round((bb.Min.Y + bb.Max.Y) * 0.5 * scale, 4),
                    min_z,
                ]
            eq_item: dict[str, Any] = {
                "sync_key": unique_key(base_sync_key),
                "kind": "mep_equipment",
                "layer": layer_path,
                "level": lvl_name,
                "location": loc,
            }
            if name:
                eq_item["name"] = name
            if family_name:
                eq_item["family_name"] = family_name
            if type_name:
                eq_item["type_name"] = type_name
            cat = user_text.get("bimmux_category") or rule.get("category")
            if cat:
                eq_item["category"] = str(cat)
            sys_type = user_text.get("bimmux_system_type") or rule.get("system_type")
            if sys_type:
                eq_item["system_type"] = str(sys_type)
            for dim_field in ("width_mm", "depth_mm", "height_mm"):
                val = _float_or_none(user_text.get(f"bimmux_{dim_field}") or rule.get(dim_field))
                if val is not None and val > 0:
                    eq_item[dim_field] = val
            if params:
                eq_item["parameters"] = dict(params)
            elements.append(eq_item)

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
                "family_name": family_name
                or (
                    idefs_by_id.get(str(geom.ParentIdefId), "Generic")
                    if isinstance(geom, r.InstanceReferenceGeometry)
                    else "Generic"
                ),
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
                "category": user_text.get("bimmux_category") or rule.get("category") or "OST_GenericModel",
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
        "schema_version": "0.2" if has_mep_elements else "0.1",
        "units": target_units,
        "coord_system": coord_system,
        "source": {
            "id": source_id,
            "tool": "bimmux-rhino",
            "version": _bimmux_version(),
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


def cmd_init_map(args: argparse.Namespace) -> int:
    if yaml is None:
        print("error: pyyaml is required for init-map (pip install pyyaml)", file=sys.stderr)
        return 2

    if args.from_catalog:
        catalog = json.loads(Path(args.from_catalog).read_text(encoding="utf-8"))
    else:
        cmd = ["bimmux"]
        if args.target:
            cmd.extend(["--target", args.target])
        cmd.extend(["pull", "--catalog"])
        proc = subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8")
        if proc.returncode != 0:
            print(f"error: bimmux pull --catalog failed: {proc.stderr.strip()}", file=sys.stderr)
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
