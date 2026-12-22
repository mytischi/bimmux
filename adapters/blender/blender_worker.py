"""Headless bpy worker executed inside Blender (`blender --background --python blender_worker.py -- ...`).

Compatible with Blender 4.x and 5.x LTS (tested on Blender 5.2 LTS).
"""

from __future__ import annotations

import argparse
import datetime as _dt
import fnmatch
import json
import math
import re
import sys
from pathlib import Path
from typing import Any

import bmesh  # type: ignore
import bpy  # type: ignore
from mathutils import Matrix, Vector  # type: ignore


BIMMUX_VERSION = "0.8.5"


def _bimmux_version() -> str:
    root = Path(__file__).resolve().parents[2]
    ver_file = root / "VERSION"
    if ver_file.is_file():
        txt = ver_file.read_text(encoding="utf-8").strip().lstrip("vV")
        if txt:
            return txt
    return BIMMUX_VERSION


def _num(v: float) -> float:
    r = round(float(v), 4)
    return 0.0 if r == 0.0 else r


def _sanitize_key(raw: str) -> str:
    s = raw.strip().replace("\\", "/")
    s = re.sub(r"\s+", "_", s)
    s = re.sub(r"[^A-Za-z0-9._:/-]", "_", s)
    s = re.sub(r"_+", "_", s).strip("_/")
    return (s or "item")[:200]


def _infer_category(collection_name: str, default_cat: str) -> str:
    low = collection_name.lower()
    if any(k in low for k in ("wall", "стен")):
        return "OST_Walls"
    if any(k in low for k in ("floor", "slab", "перекрыт")):
        return "OST_Floors"
    if any(k in low for k in ("roof", "кровл")):
        return "OST_Roofs"
    if any(k in low for k in ("column", "колон")):
        return "OST_Columns"
    if any(k in low for k in ("beam", "frame", "балк")):
        return "OST_StructuralFraming"
    if any(k in low for k in ("site", "terrain", "topo", "рельеф")):
        return "OST_Site"
    if any(k in low for k in ("furn", "мебел")):
        return "OST_Furniture"
    if any(k in low for k in ("mass", "форм")):
        return "OST_Mass"
    if any(k in low for k in ("facade", "panel", "фасад")):
        return "OST_CurtainWallPanels"
    return default_cat


def _load_mapping(path: str | None) -> list[dict[str, Any]]:
    if not path:
        return []
    p = Path(path)
    if not p.exists():
        return []
    raw = p.read_text(encoding="utf-8")
    data: Any
    try:
        data = json.loads(raw)
    except json.JSONDecodeError:
        try:
            import yaml  # type: ignore
            data = yaml.safe_load(raw)
        except Exception:
            return []
    if isinstance(data, dict) and isinstance(data.get("rules"), list):
        return data["rules"]
    if isinstance(data, list):
        return data
    return []


def _match_rule(rules: list[dict[str, Any]], col_name: str, obj_name: str) -> dict[str, Any]:
    for r in rules:
        pat = str(r.get("collection") or r.get("layer") or r.get("match") or "*")
        if fnmatch.fnmatch(col_name.lower(), pat.lower()) or fnmatch.fnmatch(obj_name.lower(), pat.lower()):
            return r
    return {}


def _get_custom_props(obj: Any) -> dict[str, Any]:
    out: dict[str, Any] = {}
    for k in obj.keys():
        if k.startswith("_") or k.startswith("bimmux_"):
            continue
        v = obj[k]
        if isinstance(v, (str, int, float, bool)):
            out[str(k)] = v
    return out


def _obj_collection_name(obj: Any) -> str:
    cols = list(obj.users_collection)
    if not cols:
        return "Scene"
    for c in cols:
        if c.name != "Scene Collection":
            return c.name
    return cols[0].name


def _extract_mesh_dict(obj: Any, depsgraph: Any, scale: float) -> dict[str, Any] | None:
    eval_obj = obj.evaluated_get(depsgraph)
    mesh = eval_obj.to_mesh()
    if mesh is None:
        return None
    try:
        mesh.calc_loop_triangles()
        if len(mesh.vertices) < 3 or len(mesh.loop_triangles) < 1:
            return None
        mw = obj.matrix_world
        verts: list[list[float]] = []
        for v in mesh.vertices:
            wp = mw @ v.co
            verts.append([_num(wp.x * scale), _num(wp.y * scale), _num(wp.z * scale)])
        faces: list[list[int]] = []
        for tri in mesh.loop_triangles:
            i0, i1, i2 = int(tri.vertices[0]), int(tri.vertices[1]), int(tri.vertices[2])
            if i0 != i1 and i1 != i2 and i0 != i2:
                faces.append([i0, i1, i2])
        if not faces:
            return None
        return {"vertices": verts, "faces": faces}
    finally:
        eval_obj.to_mesh_clear()


def _extract_curve_polylines(obj: Any, scale: float) -> list[tuple[list[list[float]], bool]]:
    """Return list of (points_3d, is_closed) for each spline in a Blender CURVE object."""
    out: list[tuple[list[list[float]], bool]] = []
    mw = obj.matrix_world
    curve_data = obj.data
    for spline in curve_data.splines:
        pts: list[list[float]] = []
        if spline.type == "BEZIER":
            for bp in spline.bezier_points:
                wp = mw @ bp.co
                pts.append([_num(wp.x * scale), _num(wp.y * scale), _num(wp.z * scale)])
        else:
            for p in spline.points:
                wp = mw @ Vector((p.co[0], p.co[1], p.co[2]))
                pts.append([_num(wp.x * scale), _num(wp.y * scale), _num(wp.z * scale)])
        is_closed = bool(spline.use_cyclic_u)
        if len(pts) >= 2:
            if not is_closed and len(pts) >= 3:
                d = math.dist(pts[0], pts[-1])
                if d <= 1.5:
                    pts.pop()
                    is_closed = True
            out.append((pts, is_closed))
    return out


def do_read(args: argparse.Namespace) -> None:
    scene = bpy.context.scene
    unit_scale_m = float(scene.unit_settings.scale_length or 1.0)
    scale = unit_scale_m * (1000.0 if args.units == "mm" else 1.0)
    rules = _load_mapping(args.map)
    depsgraph = bpy.context.evaluated_depsgraph_get()

    elements: list[dict[str, Any]] = []
    seen: set[str] = set()

    def unique_key(base: str) -> str:
        k = _sanitize_key(base)
        if k not in seen:
            seen.add(k)
            return k
        idx = 2
        while f"{k}_{idx}" in seen:
            idx += 1
        k2 = f"{k}_{idx}"
        seen.add(k2)
        return k2

    objects = sorted(scene.objects, key=lambda o: o.name)
    for obj in objects:
        if obj.type not in ("MESH", "CURVE"):
            continue
        col_name = _obj_collection_name(obj)
        if args.collection and col_name.lower() != args.collection.lower():
            continue

        rule = _match_rule(rules, col_name, obj.name)
        explicit_key = obj.get("bimmux_sync_key")
        base_key = str(explicit_key) if explicit_key else f"blender:{col_name}/{obj.name}"
        kind = str(obj.get("bimmux_kind") or rule.get("kind") or "").strip().lower()
        level = str(obj.get("bimmux_level") or rule.get("level") or args.level)
        type_name = obj.get("bimmux_type") or rule.get("type_name")
        category = str(
            obj.get("bimmux_category")
            or rule.get("category")
            or _infer_category(col_name, args.category)
        )
        height = float(obj.get("bimmux_height") or rule.get("height") or (3000.0 if args.units == "mm" else 3.0))
        mat_name = obj.active_material.name if obj.active_material else None
        params = _get_custom_props(obj)

        if obj.type == "CURVE":
            splines = _extract_curve_polylines(obj, scale)
            for s_idx, (pts, is_closed) in enumerate(splines):
                suffix = "" if len(splines) == 1 else f"/s{s_idx}"
                if kind in ("floor", "roof", "ceiling", "toposolid") or (not kind and is_closed and any(k in col_name.lower() for k in ("floor", "slab", "roof", "topo"))):
                    if not is_closed or len(pts) < 3:
                        continue
                    segs = [
                        {"type": "line", "start": pts[i], "end": pts[(i + 1) % len(pts)]}
                        for i in range(len(pts))
                    ]
                    el: dict[str, Any] = {
                        "sync_key": unique_key(base_key + suffix),
                        "kind": kind if kind in ("floor", "roof", "ceiling", "toposolid") else "floor",
                        "name": obj.name,
                        "layer": col_name,
                        "level": level,
                        "boundary": segs,
                    }
                    if type_name:
                        el["type_name"] = str(type_name)
                    if params:
                        el["parameters"] = params
                    elements.append(el)
                else:
                    target_kind = kind if kind in ("wall", "beam", "grid") else "wall"
                    seg_pairs = [(pts[i], pts[i + 1]) for i in range(len(pts) - 1)]
                    if is_closed and len(pts) >= 3:
                        seg_pairs.append((pts[-1], pts[0]))
                    for p_idx, (p0, p1) in enumerate(seg_pairs):
                        if math.dist(p0, p1) < (1.0 if args.units == "mm" else 0.001):
                            continue
                        seg_suf = "" if len(seg_pairs) == 1 else f"/seg{p_idx}"
                        el = {
                            "sync_key": unique_key(base_key + suffix + seg_suf),
                            "kind": target_kind,
                            "name": obj.name,
                            "layer": col_name,
                            "curve": {"type": "line", "start": p0, "end": p1},
                        }
                        if target_kind != "grid":
                            el["level"] = level
                        if target_kind == "wall":
                            el["height"] = _num(height)
                        if type_name:
                            el["type_name"] = str(type_name)
                        if params:
                            el["parameters"] = params
                        elements.append(el)

        elif obj.type == "MESH":
            mesh_dict = _extract_mesh_dict(obj, depsgraph, scale)
            if not mesh_dict:
                continue
            if kind == "component_family":
                el = {
                    "sync_key": unique_key(base_key),
                    "kind": "component_family",
                    "name": obj.name,
                    "layer": col_name,
                    "family_name": str(obj.get("bimmux_family") or obj.name),
                    "category": category,
                    "mesh": mesh_dict,
                }
            else:
                el = {
                    "sync_key": unique_key(base_key),
                    "kind": "direct_shape",
                    "name": obj.name,
                    "layer": col_name,
                    "category": category,
                    "mesh": mesh_dict,
                }
            if mat_name:
                el["material"] = mat_name
            if params:
                el["parameters"] = params
            elements.append(el)

    ir_doc: dict[str, Any] = {
        "schema_version": "0.1",
        "units": args.units,
        "coord_system": {"origin": "project_base"},
        "source": {
            "id": args.source_id,
            "tool": f"bimmux-blender ({bpy.app.version_string})",
            "version": _bimmux_version(),
            "file": args.source_file,
            "generated_at": _dt.datetime.now(_dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        },
        "elements": elements,
    }
    Path(args.out).write_text(json.dumps(ir_doc, ensure_ascii=False), encoding="utf-8")


# ---------------------------------------------------------------------------
# WRITE MODE (Scene IR -> native .blend)
# ---------------------------------------------------------------------------


def _ensure_collection(parent: Any, name: str) -> Any:
    if name in bpy.data.collections:
        col = bpy.data.collections[name]
    else:
        col = bpy.data.collections.new(name)
        parent.children.link(col)
    return col


def _get_or_create_color_material(rgb: list[int]) -> Any:
    r, g, b = int(rgb[0]), int(rgb[1]), int(rgb[2])
    name = f"BIMMUX_RGB_{r:03d}_{g:03d}_{b:03d}"
    if name in bpy.data.materials:
        return bpy.data.materials[name]
    mat = bpy.data.materials.new(name=name)
    mat.use_nodes = True
    bsdf = mat.node_tree.nodes.get("Principled BSDF")
    if bsdf is not None:
        bsdf.inputs["Base Color"].default_value = (r / 255.0, g / 255.0, b / 255.0, 1.0)
        bsdf.inputs["Roughness"].default_value = 0.65
    mat.diffuse_color = (r / 255.0, g / 255.0, b / 255.0, 1.0)
    return mat


def _apply_element_meta(obj: Any, el: dict[str, Any]) -> None:
    obj["bimmux_sync_key"] = str(el.get("sync_key", ""))
    obj["bimmux_kind"] = str(el.get("kind", ""))
    if el.get("level"):
        obj["bimmux_level"] = str(el["level"])
    if el.get("type_name"):
        obj["bimmux_type"] = str(el["type_name"])
    if el.get("category"):
        obj["bimmux_category"] = str(el["category"])
    for k, v in (el.get("parameters") or {}).items():
        if isinstance(v, (str, int, float, bool)):
            obj[str(k)] = v
    # Apply last annotation color_rgb if present
    for ann in reversed(el.get("annotations") or []):
        rgb = ann.get("color_rgb")
        if isinstance(rgb, list) and len(rgb) == 3 and obj.type == "MESH":
            mat = _get_or_create_color_material(rgb)
            if obj.data.materials:
                obj.data.materials[0] = mat
            else:
                obj.data.materials.append(mat)
            break


def _link_mesh_object(name: str, verts: list[tuple[float, float, float]], faces: list[list[int]], col: Any) -> Any:
    mesh = bpy.data.meshes.new(name)
    mesh.from_pydata(verts, [], faces)
    mesh.update()
    obj = bpy.data.objects.new(name, mesh)
    col.objects.link(obj)
    return obj


def _make_box_along_segment(
    p0: Vector, p1: Vector, width: float, height: float, z_center: bool = False
) -> tuple[list[tuple[float, float, float]], list[list[int]]]:
    vec = p1 - p0
    length = vec.length
    if length < 1e-6:
        return [], []
    tangent = vec.normalized()
    up = Vector((0.0, 0.0, 1.0))
    side = tangent.cross(up)
    if side.length < 1e-6:
        side = Vector((1.0, 0.0, 0.0))
    else:
        side.normalize()
    hw = width * 0.5
    z0 = -height * 0.5 if z_center else 0.0
    z1 = height * 0.5 if z_center else height
    pts = [
        p0 - side * hw + Vector((0, 0, z0)),
        p1 - side * hw + Vector((0, 0, z0)),
        p1 + side * hw + Vector((0, 0, z0)),
        p0 + side * hw + Vector((0, 0, z0)),
        p0 - side * hw + Vector((0, 0, z1)),
        p1 - side * hw + Vector((0, 0, z1)),
        p1 + side * hw + Vector((0, 0, z1)),
        p0 + side * hw + Vector((0, 0, z1)),
    ]
    verts = [(p.x, p.y, p.z) for p in pts]
    faces = [
        [0, 3, 2, 1],
        [4, 5, 6, 7],
        [0, 1, 5, 4],
        [2, 3, 7, 6],
        [1, 2, 6, 5],
        [3, 0, 4, 7],
    ]
    return verts, faces


def _curve_endpoints(curve: dict[str, Any], scale: float) -> tuple[Vector, Vector] | None:
    ct = curve.get("type")
    if ct == "line":
        s, e = curve["start"], curve["end"]
        return Vector((s[0] * scale, s[1] * scale, s[2] * scale)), Vector((e[0] * scale, e[1] * scale, e[2] * scale))
    if ct == "arc":
        s, e = curve["start"], curve["end"]
        return Vector((s[0] * scale, s[1] * scale, s[2] * scale)), Vector((e[0] * scale, e[1] * scale, e[2] * scale))
    if ct == "nurbs":
        cps = curve.get("control_points") or []
        if len(cps) >= 2:
            s, e = cps[0], cps[-1]
            return Vector((s[0] * scale, s[1] * scale, s[2] * scale)), Vector((e[0] * scale, e[1] * scale, e[2] * scale))
    return None


def _make_extruded_loop(name: str, loop: list[dict[str, Any]], scale: float, thickness: float, col: Any) -> Any | None:
    pts: list[Vector] = []
    for seg in loop:
        ep = _curve_endpoints(seg, scale)
        if ep:
            pts.append(ep[0])
    if len(pts) < 3:
        return None
    bm = bmesh.new()
    try:
        bm_verts = [bm.verts.new(p) for p in pts]
        face = bm.faces.new(bm_verts)
        geom = bmesh.ops.extrude_face_region(bm, geom=[face])
        extruded_verts = [g for g in geom["geom"] if isinstance(g, bmesh.types.BMVert)]
        bmesh.ops.translate(bm, verts=extruded_verts, vec=Vector((0.0, 0.0, thickness)))
        bmesh.ops.recalc_face_normals(bm, faces=bm.faces)
        mesh = bpy.data.meshes.new(name)
        bm.to_mesh(mesh)
        mesh.update()
        obj = bpy.data.objects.new(name, mesh)
        col.objects.link(obj)
        return obj
    finally:
        bm.free()


def do_write(args: argparse.Namespace) -> None:
    ir_doc = json.loads(Path(args.input).read_text(encoding="utf-8"))
    units = str(ir_doc.get("units") or "mm")
    scale = 0.001 if units == "mm" else 1.0

    scene = bpy.context.scene
    if not args.keep_existing:
        for obj in list(bpy.data.objects):
            bpy.data.objects.remove(obj, do_unlink=True)

    scene.unit_settings.system = "METRIC"
    scene.unit_settings.scale_length = 1.0
    scene.unit_settings.length_unit = "MILLIMETERS" if units == "mm" else "METERS"

    root_col = _ensure_collection(scene.collection, "BIMMUX")
    level_z: dict[str, float] = {}
    for el in ir_doc.get("elements") or []:
        if el.get("kind") == "level":
            elev = float(el.get("elevation", 0.0)) * scale
            if el.get("name"):
                level_z[str(el["name"])] = elev
            level_z[str(el["sync_key"])] = elev

    created = 0
    col_names: set[str] = set()

    for el in ir_doc.get("elements") or []:
        kind = str(el.get("kind") or "other")
        sk = str(el.get("sync_key") or f"el_{created}")
        name = str(el.get("name") or sk)
        sub_name = str(el.get("layer") or f"BIMMUX_{kind}")
        col = _ensure_collection(root_col, sub_name)
        col_names.add(sub_name)
        obj = None

        if kind in ("direct_shape", "component_family"):
            mesh_data = el.get("mesh") or (el.get("geometry_ref") or {}).get("fallback_mesh")
            if mesh_data and mesh_data.get("vertices") and mesh_data.get("faces"):
                verts = [(v[0] * scale, v[1] * scale, v[2] * scale) for v in mesh_data["vertices"]]
                faces = [[int(i) for i in f] for f in mesh_data["faces"]]
                obj = _link_mesh_object(name, verts, faces, col)

        elif kind == "wall":
            if el.get("curve"):
                ep = _curve_endpoints(el["curve"], scale)
                if ep:
                    p0, p1 = ep
                    lz = level_z.get(str(el.get("level", "")), 0.0)
                    if abs(p0.z) < 1e-6 and abs(p1.z) < 1e-6:
                        p0.z = lz
                        p1.z = lz
                    h = float(el.get("height") or (3000.0 if units == "mm" else 3.0)) * scale
                    verts, faces = _make_box_along_segment(p0, p1, width=0.2, height=h, z_center=False)
                    if verts:
                        obj = _link_mesh_object(name, verts, faces, col)
            elif el.get("profile"):
                obj = _make_extruded_loop(name, el["profile"], scale, thickness=0.2, col=col)

        elif kind in ("floor", "roof", "ceiling", "toposolid"):
            if el.get("boundary"):
                thick = 0.25 if kind == "roof" else -0.25
                obj = _make_extruded_loop(name, el["boundary"], scale, thickness=thick, col=col)

        elif kind == "column":
            bp = el.get("base_point")
            if bp:
                p0 = Vector((bp[0] * scale, bp[1] * scale, bp[2] * scale))
                h = float(el.get("height") or (3000.0 if units == "mm" else 3.0)) * scale
                hw = 0.2
                verts = [
                    (p0.x - hw, p0.y - hw, p0.z),
                    (p0.x + hw, p0.y - hw, p0.z),
                    (p0.x + hw, p0.y + hw, p0.z),
                    (p0.x - hw, p0.y + hw, p0.z),
                    (p0.x - hw, p0.y - hw, p0.z + h),
                    (p0.x + hw, p0.y - hw, p0.z + h),
                    (p0.x + hw, p0.y + hw, p0.z + h),
                    (p0.x - hw, p0.y + hw, p0.z + h),
                ]
                faces = [[0, 3, 2, 1], [4, 5, 6, 7], [0, 1, 5, 4], [2, 3, 7, 6], [1, 2, 6, 5], [3, 0, 4, 7]]
                obj = _link_mesh_object(name, verts, faces, col)

        elif kind == "beam":
            if el.get("curve"):
                ep = _curve_endpoints(el["curve"], scale)
                if ep:
                    verts, faces = _make_box_along_segment(ep[0], ep[1], width=0.25, height=0.35, z_center=True)
                    if verts:
                        obj = _link_mesh_object(name, verts, faces, col)

        elif kind == "grid":
            if el.get("curve"):
                ep = _curve_endpoints(el["curve"], scale)
                if ep:
                    cdata = bpy.data.curves.new(name, type="CURVE")
                    cdata.dimensions = "3D"
                    sp = cdata.splines.new("POLY")
                    sp.points.add(1)
                    sp.points[0].co = (ep[0].x, ep[0].y, ep[0].z, 1.0)
                    sp.points[1].co = (ep[1].x, ep[1].y, ep[1].z, 1.0)
                    obj = bpy.data.objects.new(name, cdata)
                    col.objects.link(obj)

        if obj is not None:
            _apply_element_meta(obj, el)
            created += 1

    bpy.ops.wm.save_as_mainfile(filepath=str(Path(args.out).resolve()))
    res = {
        "ok": True,
        "blender_version": bpy.app.version_string,
        "out_blend": str(Path(args.out).resolve()),
        "objects_created": created,
        "collections": sorted(col_names),
    }
    Path(args.result).write_text(json.dumps(res, ensure_ascii=False), encoding="utf-8")


def main() -> int:
    argv = sys.argv
    if "--" in argv:
        argv = argv[argv.index("--") + 1 :]
    else:
        argv = []

    ap = argparse.ArgumentParser()
    sub = ap.add_subparsers(dest="mode", required=True)

    p_r = sub.add_parser("read")
    p_r.add_argument("--out", required=True)
    p_r.add_argument("--units", default="mm")
    p_r.add_argument("--level", default="Level 1")
    p_r.add_argument("--category", default="OST_GenericModel")
    p_r.add_argument("--collection", default=None)
    p_r.add_argument("--map", default=None)
    p_r.add_argument("--source-id", required=True)
    p_r.add_argument("--source-file", required=True)

    p_w = sub.add_parser("write")
    p_w.add_argument("--in", dest="input", required=True)
    p_w.add_argument("--out", required=True)
    p_w.add_argument("--result", required=True)
    p_w.add_argument("--keep-existing", action="store_true")

    args = ap.parse_args(argv)
    if args.mode == "read":
        do_read(args)
    else:
        do_write(args)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
