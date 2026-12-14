"""bimpipe-import: Universal OBJ / STL / GLB / glTF / IFC -> Scene/BIM IR v0.1 UNIX producer.

Subcommands:
  bimpipe-import read <file.{obj,stl,glb,gltf,ifc}> [options]   -> Scene/BIM IR v0.1 on stdout (or --out)
  bimpipe-import inspect <file.{obj,stl,glb,gltf,ifc}>          -> Compact JSON metadata/bbox/class summary

Zero external dependencies for OBJ, STL (binary & ASCII), and glTF 2.0 / GLB.
Uses `ifcopenshell` for semantic + tessellated IFC2x3 / IFC4 import.
"""

from __future__ import annotations

import argparse
import base64
import datetime as _dt
import json
import math
import re
import struct
import sys
from pathlib import Path
from typing import Any

_UNIT_TO_MM: dict[str, float] = {
    "mm": 1.0,
    "cm": 10.0,
    "m": 1000.0,
    "in": 25.4,
    "ft": 304.8,
}

_IFC_CATEGORY_MAP: dict[str, str] = {
    "IfcWall": "OST_Walls",
    "IfcWallStandardCase": "OST_Walls",
    "IfcCurtainWall": "OST_Walls",
    "IfcSlab": "OST_Floors",
    "IfcRoof": "OST_Roofs",
    "IfcColumn": "OST_Columns",
    "IfcBeam": "OST_StructuralFraming",
    "IfcMember": "OST_StructuralFraming",
    "IfcPlate": "OST_StructuralFraming",
    "IfcFooting": "OST_StructuralFoundation",
    "IfcPile": "OST_StructuralFoundation",
    "IfcWindow": "OST_Windows",
    "IfcDoor": "OST_Doors",
    "IfcStair": "OST_Stairs",
    "IfcStairFlight": "OST_Stairs",
    "IfcRamp": "OST_Ramps",
    "IfcRailing": "OST_StairsRailing",
    "IfcCovering": "OST_Ceilings",
    "IfcSite": "OST_Site",
    "IfcGeographicElement": "OST_Site",
    "IfcFurniture": "OST_Furniture",
    "IfcFurnishingElement": "OST_Furniture",
    "IfcBuildingElementProxy": "OST_GenericModel",
}


def _num(v: float) -> float:
    r = round(float(v), 4)
    return 0.0 if r == 0.0 else r


def _sanitize_key(raw: str) -> str:
    s = raw.strip().replace("\\", "/")
    s = re.sub(r"\s+", "_", s)
    s = re.sub(r"[^A-Za-z0-9._:/-]", "_", s)
    s = re.sub(r"_+", "_", s).strip("_/")
    return (s or "item")[:200]


def _transform_pt(
    x: float,
    y: float,
    z: float,
    scale: float,
    up_axis: str,
    offset: tuple[float, float, float],
) -> list[float]:
    if up_axis == "y":
        # glTF/OBJ Y-up -> Revit Z-up: +X right, +Y up, +Z front => (x, -z, y)
        nx, ny, nz = x, -z, y
    else:
        nx, ny, nz = x, y, z
    return [
        _num(nx * scale + offset[0]),
        _num(ny * scale + offset[1]),
        _num(nz * scale + offset[2]),
    ]


def _parse_offset(spec: str | None) -> tuple[float, float, float]:
    if not spec:
        return (0.0, 0.0, 0.0)
    parts = [float(p.strip()) for p in spec.split(",")]
    if len(parts) != 3:
        raise ValueError("--offset must be 'x,y,z' in output units.")
    return (parts[0], parts[1], parts[2])


def _emit_json(obj: Any, out: str | None = None) -> None:
    text = json.dumps(obj, ensure_ascii=False, indent=2 if out else None)
    if out and out != "-":
        p = Path(out)
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(text + "\n", encoding="utf-8")
    else:
        if hasattr(sys.stdout, "reconfigure"):
            sys.stdout.reconfigure(encoding="utf-8")
        sys.stdout.write(text + "\n")
        sys.stdout.flush()


# ---------------------------------------------------------------------------
# 1. Pure-Python OBJ Parser
# ---------------------------------------------------------------------------


def parse_obj(
    path: Path,
    scale: float,
    up_axis: str,
    offset: tuple[float, float, float],
    merge: bool = False,
) -> list[dict[str, Any]]:
    global_verts: list[tuple[float, float, float]] = []
    groups: dict[str, dict[str, Any]] = {}
    cur_name = path.stem
    cur_mat: str | None = None

    def get_group(name: str) -> dict[str, Any]:
        gname = "merged" if merge else name
        if gname not in groups:
            groups[gname] = {"name": gname, "material": cur_mat, "faces_raw": []}
        elif cur_mat and not groups[gname]["material"]:
            groups[gname]["material"] = cur_mat
        return groups[gname]

    with path.open("r", encoding="utf-8", errors="replace") as fh:
        for line in fh:
            s = line.strip()
            if not s or s.startswith("#"):
                continue
            parts = s.split()
            tag = parts[0]
            if tag == "v" and len(parts) >= 4:
                global_verts.append((float(parts[1]), float(parts[2]), float(parts[3])))
            elif tag in ("o", "g") and len(parts) >= 2:
                cur_name = " ".join(parts[1:])
            elif tag == "usemtl" and len(parts) >= 2:
                cur_mat = " ".join(parts[1:])
            elif tag == "f" and len(parts) >= 4:
                idxs: list[int] = []
                n_v = len(global_verts)
                for tok in parts[1:]:
                    vi_str = tok.split("/")[0]
                    if not vi_str:
                        continue
                    vi = int(vi_str)
                    vi = (vi - 1) if vi > 0 else (n_v + vi)
                    if 0 <= vi < n_v:
                        idxs.append(vi)
                if len(idxs) >= 3:
                    grp = get_group(cur_name)
                    # Fan-triangulate polygons
                    for k in range(1, len(idxs) - 1):
                        a, b, c = idxs[0], idxs[k], idxs[k + 1]
                        if a != b and b != c and a != c:
                            grp["faces_raw"].append((a, b, c))

    meshes: list[dict[str, Any]] = []
    for gname, g in groups.items():
        if not g["faces_raw"]:
            continue
        vmap: dict[int, int] = {}
        local_verts: list[list[float]] = []
        local_faces: list[list[int]] = []
        for a, b, c in g["faces_raw"]:
            tri: list[int] = []
            for gi in (a, b, c):
                li = vmap.get(gi)
                if li is None:
                    li = len(local_verts)
                    vmap[gi] = li
                    vx, vy, vz = global_verts[gi]
                    local_verts.append(_transform_pt(vx, vy, vz, scale, up_axis, offset))
                tri.append(li)
            local_faces.append(tri)
        meshes.append({
            "name": gname,
            "material": g["material"],
            "mesh": {"vertices": local_verts, "faces": local_faces},
        })
    return meshes


# ---------------------------------------------------------------------------
# 2. Pure-Python STL Parser (Binary & ASCII with vertex welding)
# ---------------------------------------------------------------------------


def parse_stl(
    path: Path,
    scale: float,
    up_axis: str,
    offset: tuple[float, float, float],
) -> list[dict[str, Any]]:
    raw = path.read_bytes()
    vmap: dict[tuple[float, float, float], int] = {}
    verts: list[list[float]] = []
    faces: list[list[int]] = []

    def add_vert(x: float, y: float, z: float) -> int:
        pt = _transform_pt(x, y, z, scale, up_axis, offset)
        key = (pt[0], pt[1], pt[2])
        idx = vmap.get(key)
        if idx is None:
            idx = len(verts)
            vmap[key] = idx
            verts.append(pt)
        return idx

    is_binary = False
    if len(raw) >= 84:
        tri_count = struct.unpack_from("<I", raw, 80)[0]
        if 84 + tri_count * 50 == len(raw):
            is_binary = True

    if is_binary:
        tri_count = struct.unpack_from("<I", raw, 80)[0]
        pos = 84
        for _ in range(tri_count):
            # skip 3 floats normal, read 9 floats (3 vertices)
            _, _, _, x1, y1, z1, x2, y2, z2, x3, y3, z3 = struct.unpack_from("<12f", raw, pos)
            pos += 50
            i0 = add_vert(x1, y1, z1)
            i1 = add_vert(x2, y2, z2)
            i2 = add_vert(x3, y3, z3)
            if i0 != i1 and i1 != i2 and i0 != i2:
                faces.append([i0, i1, i2])
    else:
        text = raw.decode("utf-8", errors="replace")
        cur_tri: list[int] = []
        for line in text.splitlines():
            s = line.strip()
            if s.lower().startswith("vertex "):
                parts = s.split()
                if len(parts) >= 4:
                    cur_tri.append(add_vert(float(parts[1]), float(parts[2]), float(parts[3])))
                    if len(cur_tri) == 3:
                        if cur_tri[0] != cur_tri[1] and cur_tri[1] != cur_tri[2] and cur_tri[0] != cur_tri[2]:
                            faces.append(cur_tri)
                        cur_tri = []

    if len(verts) < 3 or not faces:
        return []
    return [{"name": path.stem, "material": None, "mesh": {"vertices": verts, "faces": faces}}]


# ---------------------------------------------------------------------------
# 3. Pure-Python glTF 2.0 / GLB Parser (full scene graph + transforms)
# ---------------------------------------------------------------------------


def _mat4_identity() -> list[float]:
    # Column-major 4x4 (glTF convention)
    return [
        1.0, 0.0, 0.0, 0.0,
        0.0, 1.0, 0.0, 0.0,
        0.0, 0.0, 1.0, 0.0,
        0.0, 0.0, 0.0, 1.0,
    ]


def _mat4_mul(a: list[float], b: list[float]) -> list[float]:
    out = [0.0] * 16
    for col in range(4):
        for row in range(4):
            out[col * 4 + row] = (
                a[0 * 4 + row] * b[col * 4 + 0]
                + a[1 * 4 + row] * b[col * 4 + 1]
                + a[2 * 4 + row] * b[col * 4 + 2]
                + a[3 * 4 + row] * b[col * 4 + 3]
            )
    return out


def _mat4_from_trs(
    t: list[float], r: list[float], s: list[float]
) -> list[float]:
    qx, qy, qz, qw = r
    sx, sy, sz = s
    xx, yy, zz = qx * qx, qy * qy, qz * qz
    xy, xz, yz = qx * qy, qx * qz, qy * qz
    wx, wy, wz = qw * qx, qw * qy, qw * qz
    return [
        (1.0 - 2.0 * (yy + zz)) * sx, (2.0 * (xy + wz)) * sx,       (2.0 * (xz - wy)) * sx,       0.0,
        (2.0 * (xy - wz)) * sy,       (1.0 - 2.0 * (xx + zz)) * sy, (2.0 * (yz + wx)) * sy,       0.0,
        (2.0 * (xz + wy)) * sz,       (2.0 * (yz - wx)) * sz,       (1.0 - 2.0 * (xx + yy)) * sz, 0.0,
        t[0],                         t[1],                         t[2],                         1.0,
    ]


def _mat4_apply(m: list[float], x: float, y: float, z: float) -> tuple[float, float, float]:
    return (
        m[0] * x + m[4] * y + m[8] * z + m[12],
        m[1] * x + m[5] * y + m[9] * z + m[13],
        m[2] * x + m[6] * y + m[10] * z + m[14],
    )


def _node_matrix(node: dict[str, Any]) -> list[float]:
    if "matrix" in node:
        return [float(v) for v in node["matrix"]]
    t = [float(v) for v in node.get("translation", [0.0, 0.0, 0.0])]
    r = [float(v) for v in node.get("rotation", [0.0, 0.0, 0.0, 1.0])]
    s = [float(v) for v in node.get("scale", [1.0, 1.0, 1.0])]
    return _mat4_from_trs(t, r, s)


_COMP_FMT = {
    5120: ("b", 1),  # BYTE
    5121: ("B", 1),  # UNSIGNED_BYTE
    5122: ("h", 2),  # SHORT
    5123: ("H", 2),  # UNSIGNED_SHORT
    5125: ("I", 4),  # UNSIGNED_INT
    5126: ("f", 4),  # FLOAT
}
_TYPE_NUM = {"SCALAR": 1, "VEC2": 2, "VEC3": 3, "VEC4": 4}


def _read_accessor(
    gltf: dict[str, Any], buffers: list[bytes], acc_idx: int
) -> list[tuple[Any, ...]]:
    acc = gltf["accessors"][acc_idx]
    bv = gltf["bufferViews"][acc["bufferView"]]
    buf = buffers[bv.get("buffer", 0)]
    fmt_char, comp_bytes = _COMP_FMT[acc["componentType"]]
    num_comp = _TYPE_NUM[acc["type"]]
    count = int(acc["count"])
    offset = int(bv.get("byteOffset", 0)) + int(acc.get("byteOffset", 0))
    elem_size = comp_bytes * num_comp
    stride = int(bv.get("byteStride") or elem_size)
    pack_fmt = "<" + (fmt_char * num_comp)
    out: list[tuple[Any, ...]] = []
    for i in range(count):
        out.append(struct.unpack_from(pack_fmt, buf, offset + i * stride))
    return out


def parse_gltf_glb(
    path: Path,
    scale: float,
    up_axis: str,
    offset: tuple[float, float, float],
) -> list[dict[str, Any]]:
    raw = path.read_bytes()
    buffers: list[bytes] = []
    if path.suffix.lower() == ".glb":
        if len(raw) < 12 or raw[:4] != b"glTF":
            raise ValueError(f"Invalid GLB header in '{path}'.")
        pos = 12
        gltf: dict[str, Any] | None = None
        bin_chunk: bytes = b""
        while pos + 8 <= len(raw):
            chunk_len, chunk_type = struct.unpack_from("<II", raw, pos)
            pos += 8
            chunk_data = raw[pos : pos + chunk_len]
            pos += chunk_len
            if chunk_type == 0x4E4F534A:  # JSON
                gltf = json.loads(chunk_data.decode("utf-8"))
            elif chunk_type == 0x004E4942:  # BIN
                bin_chunk = chunk_data
        if gltf is None:
            raise ValueError("GLB missing JSON chunk.")
        for b_def in gltf.get("buffers") or [{}]:
            uri = b_def.get("uri")
            if not uri:
                buffers.append(bin_chunk)
            elif uri.startswith("data:"):
                buffers.append(base64.b64decode(uri.split(",", 1)[1]))
            else:
                buffers.append((path.parent / uri).read_bytes())
    else:
        gltf = json.loads(raw.decode("utf-8"))
        for b_def in gltf.get("buffers") or []:
            uri = b_def.get("uri", "")
            if uri.startswith("data:"):
                buffers.append(base64.b64decode(uri.split(",", 1)[1]))
            else:
                buffers.append((path.parent / uri).read_bytes())

    nodes = gltf.get("nodes") or []
    meshes_defs = gltf.get("meshes") or []
    materials = gltf.get("materials") or []
    scenes = gltf.get("scenes") or []
    scene_idx = int(gltf.get("scene", 0))
    root_nodes = (
        scenes[scene_idx].get("nodes", [])
        if scenes and scene_idx < len(scenes)
        else list(range(len(nodes)))
    )

    out_meshes: list[dict[str, Any]] = []

    def walk(node_idx: int, parent_mat: list[float]) -> None:
        node = nodes[node_idx]
        world_mat = _mat4_mul(parent_mat, _node_matrix(node))
        if "mesh" in node:
            m_idx = int(node["mesh"])
            m_def = meshes_defs[m_idx]
            node_name = str(node.get("name") or m_def.get("name") or f"mesh_{node_idx}")
            for p_idx, prim in enumerate(m_def.get("primitives") or []):
                mode = int(prim.get("mode", 4))
                if mode != 4:  # TRIANGLES only
                    continue
                attrs = prim.get("attributes") or {}
                if "POSITION" not in attrs:
                    continue
                raw_pos = _read_accessor(gltf, buffers, int(attrs["POSITION"]))
                verts: list[list[float]] = []
                for px, py, pz in raw_pos:
                    wx, wy, wz = _mat4_apply(world_mat, px, py, pz)
                    verts.append(_transform_pt(wx, wy, wz, scale, up_axis, offset))

                if "indices" in prim:
                    idx_tuples = _read_accessor(gltf, buffers, int(prim["indices"]))
                    flat = [int(t[0]) for t in idx_tuples]
                else:
                    flat = list(range(len(verts)))

                faces: list[list[int]] = []
                for k in range(0, len(flat) - 2, 3):
                    a, b, c = flat[k], flat[k + 1], flat[k + 2]
                    if a != b and b != c and a != c:
                        faces.append([a, b, c])
                if not faces:
                    continue

                mat_name = None
                if "material" in prim and int(prim["material"]) < len(materials):
                    mat_name = materials[int(prim["material"])].get("name")
                pname = node_name if len(m_def.get("primitives", [])) == 1 else f"{node_name}_p{p_idx}"
                out_meshes.append({
                    "name": pname,
                    "material": mat_name,
                    "mesh": {"vertices": verts, "faces": faces},
                })
        for child_idx in node.get("children") or []:
            walk(int(child_idx), world_mat)

    ident = _mat4_identity()
    for rn in root_nodes:
        walk(int(rn), ident)
    return out_meshes


# ---------------------------------------------------------------------------
# 4. IFC2x3 / IFC4 Semantic + Geometry Parser (ifcopenshell)
# ---------------------------------------------------------------------------


def _ifc_extract_metadata(elem: Any, storey_name: str) -> tuple[dict[str, Any], dict[str, Any]]:
    """Return (revit_parameters, extensions_ifc) so built-in Comments is always written cleanly
    while full IFC GlobalId/Class/Pset_* metadata is preserved losslessly in extensions.ifc."""
    gid = str(getattr(elem, "GlobalId", "") or "")
    cls_name = str(elem.is_a())
    ifc_ext: dict[str, Any] = {
        "global_id": gid,
        "class": cls_name,
        "storey": storey_name,
    }
    if getattr(elem, "Tag", None):
        ifc_ext["tag"] = str(elem.Tag)
    if getattr(elem, "ObjectType", None):
        ifc_ext["object_type"] = str(elem.ObjectType)

    flat_psets: dict[str, Any] = {}
    try:
        import ifcopenshell.util.element as ifc_el  # type: ignore

        psets = ifc_el.get_psets(elem, psets_only=True) or {}
        for pset_name, props in psets.items():
            for k, v in (props or {}).items():
                if k == "id":
                    continue
                if isinstance(v, (str, int, float, bool)):
                    flat_psets[f"{pset_name}.{k}"] = v
    except Exception:
        pass
    if flat_psets:
        ifc_ext["psets"] = flat_psets

    summary_bits = [f"{cls_name}", f"GlobalId={gid}"]
    for k in sorted(flat_psets.keys())[:4]:
        summary_bits.append(f"{k}={flat_psets[k]}")
    revit_params: dict[str, Any] = {"Comments": "; ".join(summary_bits)[:240]}
    return revit_params, ifc_ext


def _ifc_try_wall_semantic(
    elem: Any,
    geom_verts: list[list[float]],
    storey_name: str,
    units: str,
    params: dict[str, Any],
    ifc_ext: dict[str, Any],
    sync_key: str,
) -> dict[str, Any] | None:
    """Recover a clean straight native IR wall from an IfcWall's bounding geometry when rectilinear."""
    if not geom_verts or len(geom_verts) < 8:
        return None
    xs = [v[0] for v in geom_verts]
    ys = [v[1] for v in geom_verts]
    zs = [v[2] for v in geom_verts]
    dx = max(xs) - min(xs)
    dy = max(ys) - min(ys)
    dz = max(zs) - min(zs)
    min_len = 50.0 if units == "mm" else 0.05
    if dz < min_len:
        return None
    # Axis-aligned wall heuristic (safe for straight walls; angled/curved walls stay exact DirectShape)
    cx = (min(xs) + max(xs)) * 0.5
    cy = (min(ys) + max(ys)) * 0.5
    z0 = min(zs)
    if dx >= dy * 2.5 and dy <= (1200.0 if units == "mm" else 1.2):
        start = [_num(min(xs)), _num(cy), _num(z0)]
        end = [_num(max(xs)), _num(cy), _num(z0)]
    elif dy >= dx * 2.5 and dx <= (1200.0 if units == "mm" else 1.2):
        start = [_num(cx), _num(min(ys)), _num(z0)]
        end = [_num(cx), _num(max(ys)), _num(z0)]
    else:
        return None

    wall: dict[str, Any] = {
        "sync_key": sync_key,
        "kind": "wall",
        "name": str(getattr(elem, "Name", None) or sync_key),
        "layer": f"{storey_name}/{elem.is_a()}",
        "level": storey_name,
        "curve": {"type": "line", "start": start, "end": end},
        "height": _num(dz),
        "parameters": params,
        "extensions": {"ifc": ifc_ext},
    }
    if getattr(elem, "ObjectType", None):
        wall["type_name"] = str(elem.ObjectType)
    return wall


def parse_ifc(
    path: Path,
    out_units: str,
    offset: tuple[float, float, float],
    default_level: str,
    class_filter: set[str] | None,
    mesh_only: bool,
    as_family: bool,
    include_levels: bool = False,
    psets_to_params: bool = False,
) -> tuple[list[dict[str, Any]], dict[str, Any]]:
    try:
        import ifcopenshell  # type: ignore
        import ifcopenshell.geom  # type: ignore
        import ifcopenshell.util.element as ifc_el  # type: ignore
        import ifcopenshell.util.unit as ifc_unit  # type: ignore
    except ImportError as ex:
        raise RuntimeError(
            "ifcopenshell is required for .ifc import. Install with `pip install ifcopenshell`."
        ) from ex

    model = ifcopenshell.open(str(path))
    # ifcopenshell.geom always outputs geometry in METERS regardless of file unit!
    geom_scale = 1000.0 if out_units == "mm" else 1.0
    # Storey Elevation attribute IS in file units -> convert to meters via unit_scale, then to out_units
    file_to_m = float(ifc_unit.calculate_unit_scale(model) or 1.0)
    storey_scale = file_to_m * geom_scale

    elements: list[dict[str, Any]] = []
    seen_keys: set[str] = set()
    class_counts: dict[str, int] = {}

    def unique_key(base: str) -> str:
        k = _sanitize_key(base)
        if k not in seen_keys:
            seen_keys.add(k)
            return k
        i = 2
        while f"{k}_{i}" in seen_keys:
            i += 1
        seen_keys.add(f"{k}_{i}")
        return f"{k}_{i}"

    # 1. Storeys -> levels (opt-in via --include-levels so existing Revit levels like 'Level 1' never collide)
    storeys = model.by_type("IfcBuildingStorey")
    if include_levels:
        for st in sorted(storeys, key=lambda s: float(getattr(s, "Elevation", 0.0) or 0.0)):
            st_name = str(getattr(st, "Name", None) or getattr(st, "LongName", None) or st.GlobalId)
            elev = float(getattr(st, "Elevation", 0.0) or 0.0) * storey_scale
            elements.append({
                "sync_key": unique_key(f"ifc:level/{st_name}"),
                "kind": "level",
                "name": st_name,
                "elevation": _num(elev + offset[2]),
                "extensions": {"ifc": {"global_id": str(st.GlobalId), "class": "IfcBuildingStorey"}},
            })

    # 2. Geometric products
    settings = ifcopenshell.geom.settings()
    settings.set(settings.USE_WORLD_COORDS, True)

    skip_classes = {"IfcSpace", "IfcOpeningElement", "IfcProject", "IfcSite", "IfcBuilding", "IfcBuildingStorey"}
    products = model.by_type("IfcProduct")
    for prod in products:
        cls_name = prod.is_a()
        if cls_name in skip_classes and (not class_filter or cls_name not in class_filter):
            continue
        if class_filter and cls_name not in class_filter:
            continue
        if not getattr(prod, "Representation", None):
            continue

        try:
            shape = ifcopenshell.geom.create_shape(settings, prod)
        except Exception:
            continue

        raw_v = shape.geometry.verts
        raw_f = shape.geometry.faces
        if len(raw_v) < 9 or len(raw_f) < 3:
            continue

        verts: list[list[float]] = []
        for i in range(0, len(raw_v), 3):
            verts.append([
                _num(raw_v[i] * geom_scale + offset[0]),
                _num(raw_v[i + 1] * geom_scale + offset[1]),
                _num(raw_v[i + 2] * geom_scale + offset[2]),
            ])
        faces: list[list[int]] = []
        for i in range(0, len(raw_f), 3):
            a, b, c = int(raw_f[i]), int(raw_f[i + 1]), int(raw_f[i + 2])
            if a != b and b != c and a != c:
                faces.append([a, b, c])
        if not faces:
            continue

        class_counts[cls_name] = class_counts.get(cls_name, 0) + 1
        container = ifc_el.get_container(prod)
        storey_name = str(getattr(container, "Name", None) or default_level) if container else default_level
        gid = str(getattr(prod, "GlobalId", "") or f"id_{prod.id()}")
        sk = unique_key(f"ifc:{cls_name}/{gid}")
        params, ifc_ext = _ifc_extract_metadata(prod, storey_name)
        if psets_to_params and "psets" in ifc_ext:
            params.update(ifc_ext["psets"])

        # Semantic native wall extraction when requested & clean
        if not mesh_only and cls_name in ("IfcWall", "IfcWallStandardCase"):
            sem_wall = _ifc_try_wall_semantic(prod, verts, storey_name, out_units, params, ifc_ext, sk)
            if sem_wall is not None:
                elements.append(sem_wall)
                continue

        revit_cat = _IFC_CATEGORY_MAP.get(cls_name, "OST_GenericModel")
        elem_name = str(getattr(prod, "Name", None) or sk)
        if as_family:
            el: dict[str, Any] = {
                "sync_key": sk,
                "kind": "component_family",
                "name": elem_name,
                "family_name": _sanitize_key(f"IFC_{cls_name}_{elem_name}")[:60],
                "category": revit_cat,
                "layer": f"{storey_name}/{cls_name}",
                "mesh": {"vertices": verts, "faces": faces},
                "parameters": params,
                "extensions": {"ifc": ifc_ext},
            }
        else:
            el = {
                "sync_key": sk,
                "kind": "direct_shape",
                "name": elem_name,
                "category": revit_cat,
                "layer": f"{storey_name}/{cls_name}",
                "mesh": {"vertices": verts, "faces": faces},
                "parameters": params,
                "extensions": {"ifc": ifc_ext},
            }
        elements.append(el)

    meta = {
        "schema": str(model.schema),
        "storeys": len(storeys),
        "classes": class_counts,
    }
    return elements, meta


# ---------------------------------------------------------------------------
# Unified CLI commands
# ---------------------------------------------------------------------------


def _build_ir_from_file(args: argparse.Namespace) -> tuple[dict[str, Any], dict[str, Any]]:
    path = Path(args.input).resolve()
    if not path.exists():
        raise FileNotFoundError(f"Input file not found: {path}")

    ext = path.suffix.lower()
    offset = _parse_offset(args.offset)
    out_units = args.units
    source_id = args.source_id or f"import:{path.name}"

    if ext == ".ifc":
        cls_filter = (
            {c.strip() for c in args.classes.split(",") if c.strip()}
            if getattr(args, "classes", None)
            else None
        )
        elements, extra_meta = parse_ifc(
            path,
            out_units=out_units,
            offset=offset,
            default_level=args.level,
            class_filter=cls_filter,
            mesh_only=bool(getattr(args, "mesh_only", False)),
            as_family=bool(getattr(args, "as_family", False)),
            include_levels=bool(getattr(args, "include_levels", False)),
            psets_to_params=bool(getattr(args, "psets_to_params", False)),
        )
    else:
        in_units = args.input_units
        if in_units == "auto":
            in_units = "m" if ext in (".glb", ".gltf") else "mm"
        scale = _UNIT_TO_MM[in_units] / (1000.0 if out_units == "m" else 1.0)
        up_axis = args.up_axis
        if up_axis == "auto":
            up_axis = "y" if ext in (".glb", ".gltf") else "z"

        if ext == ".obj":
            meshes = parse_obj(path, scale, up_axis, offset, merge=bool(getattr(args, "merge", False)))
        elif ext == ".stl":
            meshes = parse_stl(path, scale, up_axis, offset)
        elif ext in (".glb", ".gltf"):
            meshes = parse_gltf_glb(path, scale, up_axis, offset)
        else:
            raise ValueError(f"Unsupported file format '{ext}'. Supported: .obj, .stl, .glb, .gltf, .ifc")

        elements = []
        seen: set[str] = set()
        for idx, m in enumerate(meshes):
            base = _sanitize_key(f"import:{path.stem}/{m['name']}")
            sk = base if base not in seen else f"{base}_{idx}"
            seen.add(sk)
            if getattr(args, "as_family", False):
                el: dict[str, Any] = {
                    "sync_key": sk,
                    "kind": "component_family",
                    "name": m["name"],
                    "family_name": _sanitize_key(m["name"])[:60],
                    "category": args.category,
                    "mesh": m["mesh"],
                }
            else:
                el = {
                    "sync_key": sk,
                    "kind": "direct_shape",
                    "name": m["name"],
                    "category": args.category,
                    "mesh": m["mesh"],
                }
            if m.get("material"):
                el["material"] = str(m["material"])
            elements.append(el)
        extra_meta = {
            "format": ext.lstrip("."),
            "input_units": in_units,
            "up_axis": up_axis,
            "mesh_count": len(meshes),
        }

    ir_doc = {
        "schema_version": "0.1",
        "units": out_units,
        "coord_system": {"origin": "project_base"},
        "source": {
            "id": source_id,
            "tool": f"bimpipe-import ({ext.lstrip('.')})",
            "file": str(path),
            "generated_at": _dt.datetime.now(_dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        },
        "elements": elements,
    }
    return ir_doc, extra_meta


def cmd_read(args: argparse.Namespace) -> int:
    ir_doc, _ = _build_ir_from_file(args)
    _emit_json(ir_doc, out=args.out)
    return 0


def cmd_inspect(args: argparse.Namespace) -> int:
    ir_doc, extra_meta = _build_ir_from_file(args)
    els = ir_doc["elements"]
    kinds: dict[str, int] = {}
    total_verts = 0
    total_faces = 0
    xs: list[float] = []
    ys: list[float] = []
    zs: list[float] = []
    for el in els:
        k = el["kind"]
        kinds[k] = kinds.get(k, 0) + 1
        m = el.get("mesh")
        if m:
            total_verts += len(m["vertices"])
            total_faces += len(m["faces"])
            for v in m["vertices"]:
                xs.append(v[0])
                ys.append(v[1])
                zs.append(v[2])
        c = el.get("curve")
        if c and c.get("type") == "line":
            for p in (c["start"], c["end"]):
                xs.append(p[0])
                ys.append(p[1])
                zs.append(p[2])
    bbox = (
        {"min": [_num(min(xs)), _num(min(ys)), _num(min(zs))], "max": [_num(max(xs)), _num(max(ys)), _num(max(zs))]}
        if xs
        else None
    )
    _emit_json({
        "ok": True,
        "file": str(Path(args.input).resolve()),
        "units": ir_doc["units"],
        "elements_count": len(els),
        "kinds": kinds,
        "total_vertices": total_verts,
        "total_faces": total_faces,
        "bbox": bbox,
        "meta": extra_meta,
    })
    return 0


def _add_common_flags(p: argparse.ArgumentParser) -> None:
    p.add_argument("input", help="Path to .obj, .stl, .glb, .gltf, or .ifc file")
    p.add_argument("--units", choices=["mm", "m"], default="mm", help="Output IR linear units (default: mm)")
    p.add_argument(
        "--input-units",
        choices=["auto", "mm", "cm", "m", "in", "ft"],
        default="auto",
        help="Input file linear units (auto: m for GLB/glTF, mm for OBJ/STL, native for IFC)",
    )
    p.add_argument(
        "--up-axis",
        choices=["auto", "y", "z"],
        default="auto",
        help="Source file vertical axis (auto: y for GLB/glTF, z for OBJ/STL/IFC)",
    )
    p.add_argument("--offset", default=None, help="Optional translation 'x,y,z' in output units")
    p.add_argument("--category", default="OST_GenericModel", help="Revit BuiltInCategory for OBJ/STL/GLB meshes")
    p.add_argument("--level", default="Level 1", help="Default Revit level name for IFC elements without storey")
    p.add_argument("--source-id", default=None, help="Override IR source.id")
    p.add_argument("--classes", default=None, help="Comma-separated IFC classes to include (e.g. IfcWall,IfcSlab)")
    p.add_argument("--mesh-only", action="store_true", help="Import IFC elements strictly as tessellated meshes")
    p.add_argument("--include-levels", action="store_true", help="Emit IR 'level' elements from IfcBuildingStorey")
    p.add_argument("--psets-to-params", action="store_true", help="Also copy IFC Pset_* keys directly into Revit parameters")
    p.add_argument("--as-family", action="store_true", help="Emit native loadable component_family (.rfa) instead of direct_shape")
    p.add_argument("--merge", action="store_true", help="Merge all OBJ groups into a single DirectShape")


def main() -> int:
    ap = argparse.ArgumentParser(
        prog="bimpipe-import",
        description="Universal OBJ / STL / GLB / glTF / IFC -> Scene/BIM IR v0.1 producer.",
    )
    sub = ap.add_subparsers(dest="cmd", required=True)

    p_r = sub.add_parser("read", help="Convert OBJ/STL/GLB/glTF/IFC to Scene/BIM IR v0.1")
    _add_common_flags(p_r)
    p_r.add_argument("-o", "--out", default=None, help="Output IR file path (default: stdout)")
    p_r.set_defaults(func=cmd_read)

    p_i = sub.add_parser("inspect", help="Inspect file metadata, element counts, and bounding box")
    _add_common_flags(p_i)
    p_i.set_defaults(func=cmd_inspect)

    args = ap.parse_args()
    try:
        return args.func(args)
    except Exception as ex:
        _emit_json({
            "ok": False,
            "error": {
                "code": "IMPORT_ERROR",
                "message": str(ex),
                "retryable": False,
            },
        })
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
