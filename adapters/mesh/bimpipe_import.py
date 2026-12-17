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
import hashlib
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


def _emit_ndjson(ir_doc: dict[str, Any], out: str | None = None) -> None:
    """Emit Scene/BIM IR v0.1 as streaming NDJSON (line 1 header envelope, lines 2..N elements)."""
    header = {k: v for k, v in ir_doc.items() if k != "elements"}
    header["elements"] = []
    lines = [json.dumps(header, ensure_ascii=False, separators=(",", ":"))]
    for el in ir_doc.get("elements") or []:
        lines.append(json.dumps(el, ensure_ascii=False, separators=(",", ":")))
    text = "\n".join(lines) + "\n"
    if out and out != "-":
        p = Path(out)
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(text, encoding="utf-8")
    else:
        if hasattr(sys.stdout, "reconfigure"):
            sys.stdout.reconfigure(encoding="utf-8")
        sys.stdout.write(text)
        sys.stdout.flush()


def _maybe_offload_mesh(
    mesh_dict: dict[str, Any],
    blobs_dir: Path,
    inline_face_limit: int,
) -> dict[str, Any]:
    """Return content-addressed `.obj` geometry_ref when face count exceeds `inline_face_limit`,
    otherwise return inline `{"mesh": mesh_dict}`.
    `inline_face_limit == 0` always offloads; `< 0` always inlines.
    """
    faces = mesh_dict.get("faces") or []
    verts = mesh_dict.get("vertices") or []
    if inline_face_limit >= 0 and len(faces) > inline_face_limit:
        lines: list[str] = []
        for v in verts:
            lines.append(f"v {_num(v[0])} {_num(v[1])} {_num(v[2])}\n")
        for f in faces:
            lines.append("f " + " ".join(str(int(idx) + 1) for idx in f) + "\n")
        payload = "".join(lines).encode("utf-8")
        digest = hashlib.sha256(payload).hexdigest()
        blobs_dir.mkdir(parents=True, exist_ok=True)
        blob_path = (blobs_dir / f"{digest}.obj").resolve()
        if not blob_path.exists():
            blob_path.write_bytes(payload)
        return {
            "geometry_ref": {
                "format": "obj",
                "path": str(blob_path),
                "sha256": digest,
            }
        }
    return {"mesh": mesh_dict}


def _new_mesh_stats() -> dict[str, Any]:
    return {
        "total_vertices": 0,
        "total_faces": 0,
        "offloaded_blobs_count": 0,
        "bbox_min": None,
        "bbox_max": None,
    }


def _update_bbox_stats(stats: dict[str, Any], pt: list[float] | tuple[float, float, float]) -> None:
    x, y, z = float(pt[0]), float(pt[1]), float(pt[2])
    bmin = stats["bbox_min"]
    bmax = stats["bbox_max"]
    if bmin is None:
        stats["bbox_min"] = [x, y, z]
        stats["bbox_max"] = [x, y, z]
    else:
        if x < bmin[0]:
            bmin[0] = x
        if y < bmin[1]:
            bmin[1] = y
        if z < bmin[2]:
            bmin[2] = z
        if x > bmax[0]:
            bmax[0] = x
        if y > bmax[1]:
            bmax[1] = y
        if z > bmax[2]:
            bmax[2] = z


def _attach_mesh_geometry(
    el: dict[str, Any],
    mesh_dict: dict[str, Any],
    blobs_dir: Path,
    inline_face_limit: int,
    mesh_stats: dict[str, Any] | None = None,
    write_blobs: bool = True,
) -> None:
    verts = mesh_dict.get("vertices") or []
    faces = mesh_dict.get("faces") or []
    will_offload = inline_face_limit >= 0 and len(faces) > inline_face_limit
    if mesh_stats is not None:
        mesh_stats["total_vertices"] += len(verts)
        mesh_stats["total_faces"] += len(faces)
        for v in verts:
            _update_bbox_stats(mesh_stats, v)
        if will_offload:
            mesh_stats["offloaded_blobs_count"] += 1

    if will_offload and write_blobs:
        el.update(_maybe_offload_mesh(mesh_dict, blobs_dir, inline_face_limit))
    elif will_offload and not write_blobs:
        # Inspect mode: avoid disk writes while reflecting geometry_ref presence cleanly
        el["geometry_ref"] = {"format": "obj", "path": str((blobs_dir / "pending.obj").resolve())}
    else:
        el["mesh"] = mesh_dict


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


# ---------------------------------------------------------------------------
# 4a. Pure-Python Geometric Helpers for Smart Semantic IFC Parsing
# ---------------------------------------------------------------------------


def _v3_sub(a: tuple[float, float, float], b: tuple[float, float, float]) -> tuple[float, float, float]:
    return (a[0] - b[0], a[1] - b[1], a[2] - b[2])


def _v3_add(a: tuple[float, float, float], b: tuple[float, float, float]) -> tuple[float, float, float]:
    return (a[0] + b[0], a[1] + b[1], a[2] + b[2])


def _v3_scale(a: tuple[float, float, float], s: float) -> tuple[float, float, float]:
    return (a[0] * s, a[1] * s, a[2] * s)


def _v3_dot(a: tuple[float, float, float], b: tuple[float, float, float]) -> float:
    return a[0] * b[0] + a[1] * b[1] + a[2] * b[2]


def _v3_cross(a: tuple[float, float, float], b: tuple[float, float, float]) -> tuple[float, float, float]:
    return (
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    )


def _v3_norm(a: tuple[float, float, float]) -> float:
    return math.sqrt(a[0] * a[0] + a[1] * a[1] + a[2] * a[2])


def _v3_unit(a: tuple[float, float, float]) -> tuple[float, float, float] | None:
    n = _v3_norm(a)
    if n < 1e-12:
        return None
    return (a[0] / n, a[1] / n, a[2] / n)


def _ifc_mat4_identity() -> list[list[float]]:
    return [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]


def _ifc_mat4_mul(a: Any, b: Any) -> list[list[float]]:
    out = [[0.0] * 4 for _ in range(4)]
    for r in range(4):
        for c in range(4):
            out[r][c] = (
                float(a[r][0]) * float(b[0][c])
                + float(a[r][1]) * float(b[1][c])
                + float(a[r][2]) * float(b[2][c])
                + float(a[r][3]) * float(b[3][c])
            )
    return out


def _ifc_mat4_apply(m: Any, pt: tuple[float, float, float]) -> tuple[float, float, float]:
    x, y, z = pt
    return (
        float(m[0][0]) * x + float(m[0][1]) * y + float(m[0][2]) * z + float(m[0][3]),
        float(m[1][0]) * x + float(m[1][1]) * y + float(m[1][2]) * z + float(m[1][3]),
        float(m[2][0]) * x + float(m[2][1]) * y + float(m[2][2]) * z + float(m[2][3]),
    )


def _ifc_mat4_invert_rigid(m: list[list[float]]) -> list[list[float]]:
    # Invert orthonormal rotation + translation
    tx, ty, tz = m[0][3], m[1][3], m[2][3]
    out = _ifc_mat4_identity()
    for r in range(3):
        for c in range(3):
            out[r][c] = m[c][r]
    out[0][3] = -(out[0][0] * tx + out[0][1] * ty + out[0][2] * tz)
    out[1][3] = -(out[1][0] * tx + out[1][1] * ty + out[1][2] * tz)
    out[2][3] = -(out[2][0] * tx + out[2][1] * ty + out[2][2] * tz)
    return out


def _ifc_pt3(ifc_pt: Any) -> tuple[float, float, float]:
    coords = getattr(ifc_pt, "Coordinates", None) or ()
    x = float(coords[0]) if len(coords) > 0 else 0.0
    y = float(coords[1]) if len(coords) > 1 else 0.0
    z = float(coords[2]) if len(coords) > 2 else 0.0
    return (x, y, z)


def _ifc_dir3(ifc_dir: Any, default: tuple[float, float, float]) -> tuple[float, float, float]:
    if ifc_dir is None:
        return default
    ratios = getattr(ifc_dir, "DirectionRatios", None) or ()
    x = float(ratios[0]) if len(ratios) > 0 else default[0]
    y = float(ratios[1]) if len(ratios) > 1 else default[1]
    z = float(ratios[2]) if len(ratios) > 2 else (0.0 if len(ratios) == 2 else default[2])
    return _v3_unit((x, y, z)) or default


def _ifc_axis2_placement_frame(
    pos: Any,
) -> tuple[tuple[float, float, float], tuple[float, float, float], tuple[float, float, float], tuple[float, float, float]]:
    """Return (origin, x_axis, y_axis, z_axis) for IfcAxis2Placement2D / IfcAxis2Placement3D / None."""
    if pos is None:
        return ((0.0, 0.0, 0.0), (1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0))
    origin = _ifc_pt3(getattr(pos, "Location", None))
    if pos.is_a("IfcAxis2Placement2D"):
        ref = _ifc_dir3(getattr(pos, "RefDirection", None), (1.0, 0.0, 0.0))
        x_ax = _v3_unit((ref[0], ref[1], 0.0)) or (1.0, 0.0, 0.0)
        y_ax = (-x_ax[1], x_ax[0], 0.0)
        z_ax = (0.0, 0.0, 1.0)
        return (origin, x_ax, y_ax, z_ax)

    z_ax = _ifc_dir3(getattr(pos, "Axis", None), (0.0, 0.0, 1.0))
    ref_raw = getattr(pos, "RefDirection", None)
    if ref_raw is not None:
        ref = _ifc_dir3(ref_raw, (1.0, 0.0, 0.0))
    else:
        ref = (1.0, 0.0, 0.0) if abs(z_ax[0]) < 0.9 else (0.0, 1.0, 0.0)
    proj = _v3_sub(ref, _v3_scale(z_ax, _v3_dot(ref, z_ax)))
    x_ax = _v3_unit(proj)
    if x_ax is None:
        alt = (0.0, 1.0, 0.0) if abs(z_ax[1]) < 0.9 else (1.0, 0.0, 0.0)
        x_ax = _v3_unit(_v3_sub(alt, _v3_scale(z_ax, _v3_dot(alt, z_ax)))) or (1.0, 0.0, 0.0)
    y_ax = _v3_cross(z_ax, x_ax)
    return (origin, x_ax, y_ax, z_ax)


def _ifc_axis2_placement_matrix(pos: Any) -> list[list[float]]:
    o, x, y, z = _ifc_axis2_placement_frame(pos)
    return [
        [x[0], y[0], z[0], o[0]],
        [x[1], y[1], z[1], o[1]],
        [x[2], y[2], z[2], o[2]],
        [0.0, 0.0, 0.0, 1.0],
    ]


def _ifc_mapped_item_matrix(mapped_item: Any) -> list[list[float]]:
    src = getattr(mapped_item, "MappingSource", None)
    tgt = getattr(mapped_item, "MappingTarget", None)
    m_origin_inv = _ifc_mat4_identity()
    if src is not None and getattr(src, "MappingOrigin", None) is not None:
        m_origin_inv = _ifc_mat4_invert_rigid(_ifc_axis2_placement_matrix(src.MappingOrigin))

    m_tgt = _ifc_mat4_identity()
    if tgt is not None:
        loc = _ifc_pt3(getattr(tgt, "LocalOrigin", None))
        s = float(getattr(tgt, "Scale", None) or 1.0)
        sx = s
        sy = float(getattr(tgt, "Scale2", None) or s)
        sz = float(getattr(tgt, "Scale3", None) or s)
        ax1 = _ifc_dir3(getattr(tgt, "Axis1", None), (1.0, 0.0, 0.0))
        ax3 = _ifc_dir3(getattr(tgt, "Axis3", None), (0.0, 0.0, 1.0))
        ax2_raw = getattr(tgt, "Axis2", None)
        ax2 = _ifc_dir3(ax2_raw, _v3_cross(ax3, ax1)) if ax2_raw is not None else _v3_cross(ax3, ax1)
        m_tgt = [
            [ax1[0] * sx, ax2[0] * sy, ax3[0] * sz, loc[0]],
            [ax1[1] * sx, ax2[1] * sy, ax3[1] * sz, loc[1]],
            [ax1[2] * sx, ax2[2] * sy, ax3[2] * sz, loc[2]],
            [0.0, 0.0, 0.0, 1.0],
        ]
    return _ifc_mat4_mul(m_tgt, m_origin_inv)


def _ifc_get_type_name(elem: Any) -> str | None:
    obj_type = getattr(elem, "ObjectType", None)
    if obj_type and str(obj_type).strip():
        return str(obj_type).strip()
    try:
        import ifcopenshell.util.element as ifc_el  # type: ignore

        rel_type = ifc_el.get_type(elem)
        if rel_type is not None and getattr(rel_type, "Name", None):
            tname = str(rel_type.Name).strip()
            if tname:
                return tname
    except Exception:
        pass
    return None


def _ifc_extract_layer_thickness_mm(elem: Any, file_to_mm: float) -> float | None:
    """Extract total material layer thickness (in mm) from IfcMaterialLayerSetUsage / IfcMaterialLayerSet."""
    try:
        import ifcopenshell.util.element as ifc_el  # type: ignore

        mat = ifc_el.get_material(elem)
        if mat is None:
            return None
        layer_set = None
        if mat.is_a("IfcMaterialLayerSetUsage"):
            layer_set = getattr(mat, "ForLayerSet", None)
        elif mat.is_a("IfcMaterialLayerSet"):
            layer_set = mat
        elif mat.is_a("IfcMaterialLayer"):
            t = float(getattr(mat, "LayerThickness", 0.0) or 0.0)
            return t * file_to_mm if t > 0.0 else None

        if layer_set is not None:
            layers = getattr(layer_set, "MaterialLayers", None) or ()
            total = sum(float(getattr(lyr, "LayerThickness", 0.0) or 0.0) for lyr in layers)
            if total > 0.0:
                return total * file_to_mm
    except Exception:
        pass
    return None


def _ifc_to_world_out(
    local_pt: tuple[float, float, float],
    world_mat: Any,
    storey_scale: float,
    offset: tuple[float, float, float],
) -> tuple[float, float, float]:
    wx, wy, wz = _ifc_mat4_apply(world_mat, local_pt)
    return (
        wx * storey_scale + offset[0],
        wy * storey_scale + offset[1],
        wz * storey_scale + offset[2],
    )


def _extract_circle_trim_angle(
    trim_selects: Any,
    origin: tuple[float, float, float],
    x_ax: tuple[float, float, float],
    y_ax: tuple[float, float, float],
    angle_to_rad: float,
) -> float | None:
    param_val: float | None = None
    for sel in trim_selects or ():
        if hasattr(sel, "is_a") and sel.is_a("IfcCartesianPoint"):
            pt = _ifc_pt3(sel)
            rel = _v3_sub(pt, origin)
            u = _v3_dot(rel, x_ax)
            v = _v3_dot(rel, y_ax)
            return math.atan2(v, u)
        if hasattr(sel, "is_a") and sel.is_a("IfcParameterValue"):
            param_val = float(sel.wrappedValue) * angle_to_rad
        elif isinstance(sel, (int, float)):
            param_val = float(sel) * angle_to_rad
    return param_val


def _parse_single_ifc_curve_item(
    item: Any,
    world_mat: Any,
    storey_scale: float,
    angle_to_rad: float,
    offset: tuple[float, float, float],
    to_mm: float,
) -> dict[str, Any] | None:
    """Convert one IFC Axis curve item (IfcPolyline, IfcIndexedPolyCurve, IfcTrimmedCurve) into a descriptor."""
    if item is None or not hasattr(item, "is_a"):
        return None

    def _check_straight_pts(pts_local: list[tuple[float, float, float]]) -> dict[str, Any]:
        pts_w = [_ifc_to_world_out(p, world_mat, storey_scale, offset) for p in pts_local]
        # Collapse consecutive duplicates
        clean: list[tuple[float, float, float]] = []
        for p in pts_w:
            if not clean or _v3_norm(_v3_sub(p, clean[-1])) * to_mm > 0.5:
                clean.append(p)
        if len(clean) < 2:
            return {"type": "degenerate"}
        if len(clean) == 2:
            return {"type": "line", "start": clean[0], "end": clean[1]}
        p0, p1 = clean[0], clean[-1]
        d = _v3_sub(p1, p0)
        d_len = _v3_norm(d)
        if d_len * to_mm < 1.0:
            return {"type": "complex"}
        u = _v3_scale(d, 1.0 / d_len)
        prev_t = 0.0
        for pm in clean[1:-1]:
            rel = _v3_sub(pm, p0)
            t = _v3_dot(rel, u)
            perp = _v3_norm(_v3_sub(rel, _v3_scale(u, t)))
            if perp * to_mm > 2.0 or t < prev_t - 1.0 / to_mm or t > d_len + 1.0 / to_mm:
                return {"type": "complex"}
            prev_t = t
        return {"type": "line", "start": p0, "end": p1}

    if item.is_a("IfcPolyline"):
        raw_pts = [_ifc_pt3(p) for p in (getattr(item, "Points", None) or ())]
        return _check_straight_pts(raw_pts)

    if item.is_a("IfcIndexedPolyCurve"):
        pt_list = getattr(item, "Points", None)
        coord_list = getattr(pt_list, "CoordList", None) or ()
        all_pts = [
            (float(c[0]), float(c[1]), float(c[2]) if len(c) > 2 else 0.0)
            for c in coord_list
        ]
        segs = list(getattr(item, "Segments", None) or ())
        if not segs:
            return _check_straight_pts(all_pts)
        if len(segs) == 1:
            seg = segs[0]
            if seg.is_a("IfcLineIndex"):
                idxs = [int(i) - 1 for i in seg.wrappedValue]
                return _check_straight_pts([all_pts[i] for i in idxs if 0 <= i < len(all_pts)])
            if seg.is_a("IfcArcIndex"):
                idxs = [int(i) - 1 for i in seg.wrappedValue]
                if len(idxs) == 3 and all(0 <= i < len(all_pts) for i in idxs):
                    ps = _ifc_to_world_out(all_pts[idxs[0]], world_mat, storey_scale, offset)
                    pm = _ifc_to_world_out(all_pts[idxs[1]], world_mat, storey_scale, offset)
                    pe = _ifc_to_world_out(all_pts[idxs[2]], world_mat, storey_scale, offset)
                    return {"type": "arc", "start": ps, "mid": pm, "end": pe}
        return {"type": "complex"}

    if item.is_a("IfcTrimmedCurve"):
        basis = getattr(item, "BasisCurve", None)
        if basis is None:
            return None
        if basis.is_a("IfcCircle"):
            radius = float(getattr(basis, "Radius", 0.0) or 0.0)
            if radius <= 0.0:
                return {"type": "degenerate"}
            origin, x_ax, y_ax, _ = _ifc_axis2_placement_frame(getattr(basis, "Position", None))
            a1 = _extract_circle_trim_angle(getattr(item, "Trim1", None), origin, x_ax, y_ax, angle_to_rad)
            a2 = _extract_circle_trim_angle(getattr(item, "Trim2", None), origin, x_ax, y_ax, angle_to_rad)
            if a1 is None or a2 is None:
                return None
            sense_raw = getattr(item, "SenseAgreement", None)
            sense = True if sense_raw is None else bool(sense_raw)
            two_pi = 2.0 * math.pi
            if sense:
                delta = (a2 - a1) % two_pi
                a_mid = a1 + 0.5 * delta
            else:
                delta = (a1 - a2) % two_pi
                a_mid = a1 - 0.5 * delta
            if delta < 1e-4 or delta > two_pi - 0.05:
                return {"type": "complex"}

            def _circle_pt(ang: float) -> tuple[float, float, float]:
                ca, sa = math.cos(ang), math.sin(ang)
                local_p = _v3_add(origin, _v3_add(_v3_scale(x_ax, radius * ca), _v3_scale(y_ax, radius * sa)))
                return _ifc_to_world_out(local_p, world_mat, storey_scale, offset)

            return {
                "type": "arc",
                "start": _circle_pt(a1),
                "mid": _circle_pt(a_mid),
                "end": _circle_pt(a2),
                "center": _ifc_to_world_out(origin, world_mat, storey_scale, offset),
                "arc_len_mm": radius * storey_scale * delta * to_mm,
            }

        if basis.is_a("IfcLine"):
            p0_l = _ifc_pt3(getattr(basis, "Pnt", None))
            vec = getattr(basis, "Dir", None)
            dir_u = _ifc_dir3(getattr(vec, "Orientation", None), (1.0, 0.0, 0.0))
            mag = float(getattr(vec, "Magnitude", 1.0) or 1.0)

            def _line_trim_pt(trim_selects: Any) -> tuple[float, float, float] | None:
                param_v: float | None = None
                for sel in trim_selects or ():
                    if hasattr(sel, "is_a") and sel.is_a("IfcCartesianPoint"):
                        return _ifc_pt3(sel)
                    if hasattr(sel, "is_a") and sel.is_a("IfcParameterValue"):
                        param_v = float(sel.wrappedValue)
                    elif isinstance(sel, (int, float)):
                        param_v = float(sel)
                if param_v is not None:
                    return _v3_add(p0_l, _v3_scale(dir_u, param_v * mag))
                return None

            t1 = _line_trim_pt(getattr(item, "Trim1", None))
            t2 = _line_trim_pt(getattr(item, "Trim2", None))
            if t1 is not None and t2 is not None:
                return {
                    "type": "line",
                    "start": _ifc_to_world_out(t1, world_mat, storey_scale, offset),
                    "end": _ifc_to_world_out(t2, world_mat, storey_scale, offset),
                }
        return {"type": "complex"}

    return {"type": "complex"}


def _ifc_extract_axis_curves(
    elem: Any,
    storey_scale: float,
    angle_to_rad: float,
    offset: tuple[float, float, float],
    to_mm: float,
) -> list[dict[str, Any]]:
    """Extract world-space curve descriptors from an IFC product's `Axis` representation."""
    rep_def = getattr(elem, "Representation", None)
    if rep_def is None:
        return []
    reps = getattr(rep_def, "Representations", None) or ()
    axis_reps = [
        r for r in reps if str(getattr(r, "RepresentationIdentifier", "") or "").strip().lower() == "axis"
    ]
    if not axis_reps:
        return []

    try:
        import ifcopenshell.util.placement as ifc_pl  # type: ignore

        obj_pl = getattr(elem, "ObjectPlacement", None)
        base_mat = ifc_pl.get_local_placement(obj_pl) if obj_pl is not None else _ifc_mat4_identity()
    except Exception:
        base_mat = _ifc_mat4_identity()

    curves: list[dict[str, Any]] = []
    for rep in axis_reps:
        for item in getattr(rep, "Items", None) or ():
            if hasattr(item, "is_a") and item.is_a("IfcMappedItem"):
                src = getattr(item, "MappingSource", None)
                mapped_rep = getattr(src, "MappedRepresentation", None)
                if mapped_rep is not None:
                    sub_mat = _ifc_mat4_mul(base_mat, _ifc_mapped_item_matrix(item))
                    for sub_item in getattr(mapped_rep, "Items", None) or ():
                        c = _parse_single_ifc_curve_item(
                            sub_item, sub_mat, storey_scale, angle_to_rad, offset, to_mm
                        )
                        if c is not None:
                            curves.append(c)
            else:
                c = _parse_single_ifc_curve_item(
                    item, base_mat, storey_scale, angle_to_rad, offset, to_mm
                )
                if c is not None:
                    curves.append(c)
    return curves


def _polygon_signed_area_2d(pts: list[tuple[float, float]]) -> float:
    n = len(pts)
    if n < 3:
        return 0.0
    s = 0.0
    for i in range(n):
        x1, y1 = pts[i]
        x2, y2 = pts[(i + 1) % n]
        s += x1 * y2 - x2 * y1
    return 0.5 * s


def _point_in_polygon_2d(pt: tuple[float, float], poly: list[tuple[float, float]]) -> bool:
    x, y = pt
    inside = False
    n = len(poly)
    j = n - 1
    for i in range(n):
        xi, yi = poly[i]
        xj, yj = poly[j]
        if ((yi > y) != (yj > y)) and (x < (xj - xi) * (y - yi) / ((yj - yi) or 1e-18) + xi):
            inside = not inside
        j = i
    return inside


def _convex_hull_2d(pts: list[tuple[float, float]]) -> list[tuple[float, float]]:
    unique = sorted({(round(p[0], 6), round(p[1], 6)) for p in pts})
    if len(unique) <= 2:
        return unique

    def cross(o: tuple[float, float], a: tuple[float, float], b: tuple[float, float]) -> float:
        return (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0])

    lower: list[tuple[float, float]] = []
    for p in unique:
        while len(lower) >= 2 and cross(lower[-2], lower[-1], p) <= 0.0:
            lower.pop()
        lower.append(p)
    upper: list[tuple[float, float]] = []
    for p in reversed(unique):
        while len(upper) >= 2 and cross(upper[-2], upper[-1], p) <= 0.0:
            upper.pop()
        upper.append(p)
    return lower[:-1] + upper[:-1]


def _min_area_obb_2d(
    pts: list[tuple[float, float]],
) -> tuple[tuple[float, float], tuple[float, float], float, float, float, float, float, float, float] | None:
    """Exact minimum-area 2D oriented bounding box via convex hull edge projection.
    Returns (u, v, u_min, u_max, v_min, v_max, length, width, hull_area) with length >= width.
    """
    hull = _convex_hull_2d(pts)
    if len(hull) < 3:
        return None
    hull_area = abs(_polygon_signed_area_2d(hull))
    if hull_area < 1e-9:
        return None

    best_area = float("inf")
    best: tuple[tuple[float, float], tuple[float, float], float, float, float, float, float, float, float] | None = None
    n = len(hull)
    for i in range(n):
        ax, ay = hull[i]
        bx, by = hull[(i + 1) % n]
        ex, ey = bx - ax, by - ay
        elen = math.hypot(ex, ey)
        if elen < 1e-12:
            continue
        ux, uy = ex / elen, ey / elen
        vx, vy = -uy, ux
        u_min = v_min = float("inf")
        u_max = v_max = float("-inf")
        for px, py in hull:
            pu = px * ux + py * uy
            pv = px * vx + py * vy
            if pu < u_min:
                u_min = pu
            if pu > u_max:
                u_max = pu
            if pv < v_min:
                v_min = pv
            if pv > v_max:
                v_max = pv
        su = u_max - u_min
        sv = v_max - v_min
        area = su * sv
        if area < best_area:
            best_area = area
            if su >= sv:
                best = ((ux, uy), (vx, vy), u_min, u_max, v_min, v_max, su, sv, hull_area)
            else:
                best = ((vx, vy), (-ux, -uy), v_min, v_max, -u_max, -u_min, sv, su, hull_area)
    return best


def _jacobi_eigen_3x3(sym: list[list[float]]) -> list[tuple[float, tuple[float, float, float]]]:
    """Pure-Python Jacobi eigendecomposition of a 3x3 symmetric matrix -> [(val, vec), ...] descending."""
    a = [[float(sym[r][c]) for c in range(3)] for r in range(3)]
    v = [[1.0 if r == c else 0.0 for c in range(3)] for r in range(3)]
    for _ in range(50):
        # Find largest off-diagonal element
        p, q = 0, 1
        max_val = abs(a[0][1])
        if abs(a[0][2]) > max_val:
            p, q, max_val = 0, 2, abs(a[0][2])
        if abs(a[1][2]) > max_val:
            p, q, max_val = 1, 2, abs(a[1][2])
        if max_val < 1e-12:
            break
        diff = a[q][q] - a[p][p]
        if abs(a[p][q]) < 1e-15 * abs(diff):
            t = a[p][q] / diff
        else:
            phi = 0.5 * diff / a[p][q]
            t = 1.0 / (abs(phi) + math.sqrt(phi * phi + 1.0))
            if phi < 0.0:
                t = -t
        c = 1.0 / math.sqrt(1.0 + t * t)
        s = t * c
        tau = s / (1.0 + c)
        apq = a[p][q]
        a[p][q] = a[q][p] = 0.0
        a[p][p] -= t * apq
        a[q][q] += t * apq
        for r in range(3):
            if r != p and r != q:
                arp = a[r][p]
                arq = a[r][q]
                a[r][p] = a[p][r] = arp - s * (arq + tau * arp)
                a[r][q] = a[q][r] = arq + s * (arp - tau * arq)
        for r in range(3):
            vrp = v[r][p]
            vrq = v[r][q]
            v[r][p] = vrp - s * (vrq + tau * vrp)
            v[r][q] = vrq + s * (vrp - tau * vrq)

    pairs: list[tuple[float, tuple[float, float, float]]] = []
    for k in range(3):
        vec = _v3_unit((v[0][k], v[1][k], v[2][k])) or (1.0, 0.0, 0.0)
        pairs.append((a[k][k], vec))
    pairs.sort(key=lambda item: item[0], reverse=True)
    return pairs


def _simplify_ring_2d(pts: list[tuple[float, float]], min_edge: float) -> list[tuple[float, float]]:
    """Remove near-duplicate and collinear intermediate vertices along a closed 2D polygon ring."""
    ring = list(pts)
    # Collapse consecutive short edges
    changed = True
    while changed and len(ring) >= 3:
        changed = False
        nxt: list[tuple[float, float]] = []
        for p in ring:
            if not nxt or math.hypot(p[0] - nxt[-1][0], p[1] - nxt[-1][1]) >= min_edge:
                nxt.append(p)
            else:
                changed = True
        if len(nxt) >= 2 and math.hypot(nxt[0][0] - nxt[-1][0], nxt[0][1] - nxt[-1][1]) < min_edge:
            nxt.pop()
            changed = True
        ring = nxt

    if len(ring) < 3:
        return []

    # Remove collinear vertices iteratively
    changed = True
    while changed and len(ring) >= 3:
        changed = False
        n = len(ring)
        kept: list[tuple[float, float]] = []
        for i in range(n):
            prev_p = ring[(i - 1) % n]
            curr_p = ring[i]
            next_p = ring[(i + 1) % n]
            e1x, e1y = curr_p[0] - prev_p[0], curr_p[1] - prev_p[1]
            e2x, e2y = next_p[0] - curr_p[0], next_p[1] - curr_p[1]
            l1 = math.hypot(e1x, e1y)
            l2 = math.hypot(e2x, e2y)
            if l1 < 1e-12 or l2 < 1e-12:
                changed = True
                continue
            cross = abs((e1x * e2y - e1y * e2x) / (l1 * l2))
            dot = (e1x * e2x + e1y * e2y) / (l1 * l2)
            if cross < 1e-4 and dot > 0.0:
                changed = True
                continue
            kept.append(curr_p)
        ring = kept

    return ring if len(ring) >= 3 else []


def _ring_to_curve_loop(ring: list[tuple[float, float]], z_val: float) -> list[dict[str, Any]]:
    n = len(ring)
    z_out = _num(z_val)
    return [
        {
            "type": "line",
            "start": [_num(ring[i][0]), _num(ring[i][1]), z_out],
            "end": [_num(ring[(i + 1) % n][0]), _num(ring[(i + 1) % n][1]), z_out],
        }
        for i in range(n)
    ]


def _extract_horizontal_slab_loops(
    verts: list[list[float]],
    faces: list[list[int]],
    z_max: float,
    z_min: float,
    to_mm: float,
) -> tuple[list[tuple[float, float]], list[list[tuple[float, float]]]] | None:
    """Verify a mesh is a flat horizontal prism and extract (outer_ccw_ring, [hole_cw_rings])."""
    z_tol = 2.0 / to_mm
    top_tris: list[tuple[int, int, int]] = []
    top_area = 0.0
    bottom_area = 0.0
    side_area = 0.0
    other_area = 0.0

    for f in faces:
        if len(f) < 3:
            continue
        i0, i1, i2 = f[0], f[1], f[2]
        p0 = (verts[i0][0], verts[i0][1], verts[i0][2])
        p1 = (verts[i1][0], verts[i1][1], verts[i1][2])
        p2 = (verts[i2][0], verts[i2][1], verts[i2][2])
        cr = _v3_cross(_v3_sub(p1, p0), _v3_sub(p2, p0))
        mag = _v3_norm(cr)
        if mag < 1e-12:
            continue
        area = 0.5 * mag
        nx, ny, nz = cr[0] / mag, cr[1] / mag, cr[2] / mag

        if (
            abs(nx) <= 1e-3
            and abs(ny) <= 1e-3
            and abs(nz - 1.0) <= 1e-3
            and abs(p0[2] - z_max) <= z_tol
            and abs(p1[2] - z_max) <= z_tol
            and abs(p2[2] - z_max) <= z_tol
        ):
            top_tris.append((i0, i1, i2))
            top_area += area
        elif (
            abs(nx) <= 1e-3
            and abs(ny) <= 1e-3
            and abs(nz + 1.0) <= 1e-3
            and abs(p0[2] - z_min) <= z_tol
            and abs(p1[2] - z_min) <= z_tol
            and abs(p2[2] - z_min) <= z_tol
        ):
            bottom_area += area
        elif abs(nz) <= 1e-3:
            side_area += area
        else:
            other_area += area

    total_area = top_area + bottom_area + side_area + other_area
    if not top_tris or top_area <= 0.0 or total_area <= 0.0:
        return None
    if other_area > 0.01 * total_area:
        return None
    if bottom_area <= 0.0 or abs(top_area - bottom_area) > 0.05 * max(top_area, bottom_area):
        return None

    # Weld 2D vertices on the top face (0.5 mm tolerance)
    snap = 0.5 / to_mm
    weld_map: dict[tuple[int, int], int] = {}
    pts_2d: list[tuple[float, float]] = []

    def weld_vert(vi: int) -> int:
        x, y = verts[vi][0], verts[vi][1]
        key = (int(round(x / snap)), int(round(y / snap)))
        wid = weld_map.get(key)
        if wid is None:
            wid = len(pts_2d)
            weld_map[key] = wid
            pts_2d.append((x, y))
        return wid

    # Cancel opposing interior directed half-edges
    edge_counts: dict[tuple[int, int], int] = {}
    for i0, i1, i2 in top_tris:
        w0, w1, w2 = weld_vert(i0), weld_vert(i1), weld_vert(i2)
        if w0 == w1 or w1 == w2 or w0 == w2:
            continue
        for u, v in ((w0, w1), (w1, w2), (w2, w0)):
            rev = (v, u)
            if edge_counts.get(rev, 0) > 0:
                edge_counts[rev] -= 1
                if edge_counts[rev] == 0:
                    del edge_counts[rev]
            else:
                edge_counts[(u, v)] = edge_counts.get((u, v), 0) + 1

    if not edge_counts:
        return None

    # Verify strict manifold boundary (out-degree == 1 for every boundary vertex)
    next_map: dict[int, int] = {}
    for (u, v), cnt in edge_counts.items():
        if cnt != 1 or u in next_map:
            return None
        next_map[u] = v

    # Trace all closed cycles
    visited: set[int] = set()
    min_edge = 1.5 / to_mm
    outer_loops: list[tuple[float, list[tuple[float, float]]]] = []
    hole_loops: list[tuple[float, list[tuple[float, float]]]] = []

    for start_u in list(next_map.keys()):
        if start_u in visited:
            continue
        cycle: list[tuple[float, float]] = []
        curr = start_u
        steps = 0
        max_steps = len(next_map) + 1
        while curr not in visited and steps < max_steps:
            visited.add(curr)
            cycle.append(pts_2d[curr])
            nxt = next_map.get(curr)
            if nxt is None:
                return None
            curr = nxt
            steps += 1
        if curr != start_u:
            return None

        ring = _simplify_ring_2d(cycle, min_edge)
        if len(ring) < 3 or len(ring) > 128:
            return None

        # Verify every edge meets Revit's minimum curve length (>= 1.5 mm)
        for i in range(len(ring)):
            a, b = ring[i], ring[(i + 1) % len(ring)]
            if math.hypot(b[0] - a[0], b[1] - a[1]) * to_mm < 1.5:
                return None

        signed_area = _polygon_signed_area_2d(ring)
        if signed_area > (50.0 / to_mm) ** 2:
            outer_loops.append((signed_area, ring))
        elif signed_area < -((50.0 / to_mm) ** 2):
            hole_loops.append((-signed_area, ring))
        else:
            return None

    # Require exactly 1 outer boundary polygon (disconnected multi-island slabs stay mesh)
    if len(outer_loops) != 1:
        return None

    outer_ring = outer_loops[0][1]
    holes: list[list[tuple[float, float]]] = []
    for _, hring in hole_loops:
        # Confirm opening lies inside the outer boundary
        if not _point_in_polygon_2d(hring[0], outer_ring):
            return None
        holes.append(hring)
    return outer_ring, holes


# ---------------------------------------------------------------------------
# 4b. Smart Semantic IFC Extractors (Wall, Slab, Column, Beam)
# ---------------------------------------------------------------------------


def _ifc_try_wall_semantic(
    elem: Any,
    geom_verts: list[list[float]],
    storey_name: str,
    storey_elev: float | None,
    units: str,
    storey_scale: float,
    file_to_mm: float,
    angle_to_rad: float,
    offset: tuple[float, float, float],
    params: dict[str, Any],
    ifc_ext: dict[str, Any],
    sync_key: str,
) -> dict[str, Any] | None:
    """Recover a clean straight or curved native IR wall from an IfcWall / IfcWallStandardCase."""
    if not geom_verts or len(geom_verts) < 4:
        return None
    to_mm = 1.0 if units == "mm" else 1000.0
    zs = [v[2] for v in geom_verts]
    z0, z1 = min(zs), max(zs)
    dz = z1 - z0
    if dz * to_mm < 50.0:
        return None

    base_offset = (z0 - storey_elev) if storey_elev is not None else 0.0
    curve_z = storey_elev if (storey_elev is not None and abs(base_offset * to_mm) > 1.0) else z0

    curve_ir: dict[str, Any] | None = None
    geom_thickness_mm: float | None = None

    # Path A: Native IFC Axis representation (supports straight angled walls & curved arc walls)
    axis_curves = _ifc_extract_axis_curves(elem, storey_scale, angle_to_rad, offset, to_mm)
    if len(axis_curves) == 1:
        ac = axis_curves[0]
        ctype = ac.get("type")
        if ctype == "line":
            p0, p1 = ac["start"], ac["end"]
            dx_l, dy_l = p1[0] - p0[0], p1[1] - p0[1]
            hlen = math.hypot(dx_l, dy_l)
            if hlen * to_mm >= 50.0 and abs(p1[2] - p0[2]) * to_mm < 5.0:
                curve_ir = {
                    "type": "line",
                    "start": [_num(p0[0]), _num(p0[1]), _num(curve_z)],
                    "end": [_num(p1[0]), _num(p1[1]), _num(curve_z)],
                }
                nx, ny = -dy_l / hlen, dx_l / hlen
                projs = [v[0] * nx + v[1] * ny for v in geom_verts]
                t_mm = (max(projs) - min(projs)) * to_mm
                if 20.0 <= t_mm <= 1500.0:
                    geom_thickness_mm = t_mm
        elif ctype == "arc":
            ps, pm, pe = ac["start"], ac["mid"], ac["end"]
            chord_mm = math.hypot(pe[0] - ps[0], pe[1] - ps[1]) * to_mm
            arc_len_mm = float(ac.get("arc_len_mm") or chord_mm)
            if (
                arc_len_mm >= 50.0
                and chord_mm >= 2.0
                and abs(pe[2] - ps[2]) * to_mm < 5.0
                and abs(pm[2] - ps[2]) * to_mm < 5.0
            ):
                # Check sagitta (distance of mid from chord) so nearly-straight arcs become lines
                ux, uy = (pe[0] - ps[0]) / (chord_mm / to_mm), (pe[1] - ps[1]) / (chord_mm / to_mm)
                sagitta_mm = abs((pm[0] - ps[0]) * (-uy) + (pm[1] - ps[1]) * ux) * to_mm
                if sagitta_mm >= 1.0:
                    curve_ir = {
                        "type": "arc",
                        "start": [_num(ps[0]), _num(ps[1]), _num(curve_z)],
                        "mid": [_num(pm[0]), _num(pm[1]), _num(curve_z)],
                        "end": [_num(pe[0]), _num(pe[1]), _num(curve_z)],
                    }
                else:
                    curve_ir = {
                        "type": "line",
                        "start": [_num(ps[0]), _num(ps[1]), _num(curve_z)],
                        "end": [_num(pe[0]), _num(pe[1]), _num(curve_z)],
                    }
                center = ac.get("center")
                if center is not None:
                    rs = [math.hypot(v[0] - center[0], v[1] - center[1]) for v in geom_verts]
                    t_mm = (max(rs) - min(rs)) * to_mm
                    if 20.0 <= t_mm <= 1500.0:
                        geom_thickness_mm = t_mm
        elif ctype == "complex":
            # Multi-segment bent / spline wall axis -> keep exact tessellated mesh
            return None

    # Path B: Fallback when no Axis representation exists (rectilinear + angled 2D min-area OBB)
    if curve_ir is None:
        if len(geom_verts) < 8:
            return None
        obb = _min_area_obb_2d([(v[0], v[1]) for v in geom_verts])
        if obb is None:
            return None
        u, v_ax, u_min, u_max, v_min, v_max, length, width, hull_area = obb
        length_mm = length * to_mm
        width_mm = width * to_mm
        fill_ratio = hull_area / (length * width) if (length * width) > 1e-12 else 0.0
        if (
            length_mm < 50.0
            or width_mm < 20.0
            or width_mm > 1200.0
            or length < width * 2.5
            or fill_ratio < 0.82
        ):
            return None
        # Canonical direction along u so start/end are deterministic
        if u[0] < -1e-9 or (abs(u[0]) <= 1e-9 and u[1] < 0.0):
            u = (-u[0], -u[1])
            u_min, u_max = -u_max, -u_min
        v_mid = 0.5 * (v_min + v_max)
        start = [
            _num(u_min * u[0] + v_mid * v_ax[0]),
            _num(u_min * u[1] + v_mid * v_ax[1]),
            _num(curve_z),
        ]
        end = [
            _num(u_max * u[0] + v_mid * v_ax[0]),
            _num(u_max * u[1] + v_mid * v_ax[1]),
            _num(curve_z),
        ]
        curve_ir = {"type": "line", "start": start, "end": end}
        geom_thickness_mm = width_mm

    thickness_mm = _ifc_extract_layer_thickness_mm(elem, file_to_mm)
    if thickness_mm is None:
        thickness_mm = geom_thickness_mm

    wall: dict[str, Any] = {
        "sync_key": sync_key,
        "kind": "wall",
        "name": str(getattr(elem, "Name", None) or sync_key),
        "layer": f"{storey_name}/{elem.is_a()}",
        "level": storey_name,
        "curve": curve_ir,
        "height": _num(dz),
        "parameters": params,
        "extensions": {"ifc": ifc_ext},
    }
    if abs(base_offset * to_mm) > 1.0:
        wall["base_offset"] = _num(base_offset)
    if thickness_mm is not None and 10.0 <= thickness_mm <= 2000.0:
        wall["thickness_mm"] = _num(thickness_mm)
    type_name = _ifc_get_type_name(elem)
    if type_name:
        wall["type_name"] = type_name
    return wall


def _ifc_try_slab_semantic(
    elem: Any,
    geom_verts: list[list[float]],
    geom_faces: list[list[int]],
    storey_name: str,
    storey_elev: float | None,
    units: str,
    file_to_mm: float,
    params: dict[str, Any],
    ifc_ext: dict[str, Any],
    sync_key: str,
) -> dict[str, Any] | None:
    """Recover a flat horizontal IR floor/roof (with optional openings) from an IfcSlab."""
    pred = str(getattr(elem, "PredefinedType", None) or "NOTDEFINED").strip().upper()
    if pred not in ("FLOOR", "BASESLAB", "ROOF", "NOTDEFINED"):
        return None
    if not geom_verts or not geom_faces:
        return None

    to_mm = 1.0 if units == "mm" else 1000.0
    zs = [v[2] for v in geom_verts]
    z_min, z_max = min(zs), max(zs)
    thickness = z_max - z_min
    thickness_mm = thickness * to_mm
    if thickness_mm < 10.0 or thickness_mm > 3000.0:
        return None

    extracted = _extract_horizontal_slab_loops(geom_verts, geom_faces, z_max, z_min, to_mm)
    if extracted is None:
        return None
    outer_ring, hole_rings = extracted

    kind = "roof" if pred == "ROOF" else "floor"
    # Revit Floor offset = top elevation above level; Roof offset = base elevation above level
    z_ref = z_min if kind == "roof" else z_max
    if storey_elev is not None:
        slab_offset = z_ref - storey_elev
        z_loop = storey_elev
    else:
        slab_offset = 0.0
        z_loop = z_ref

    layer_t = _ifc_extract_layer_thickness_mm(elem, file_to_mm)
    final_thickness_mm = layer_t if (layer_t is not None and 10.0 <= layer_t <= 3000.0) else thickness_mm

    slab_el: dict[str, Any] = {
        "sync_key": sync_key,
        "kind": kind,
        "name": str(getattr(elem, "Name", None) or sync_key),
        "layer": f"{storey_name}/{elem.is_a()}",
        "level": storey_name,
        "boundary": _ring_to_curve_loop(outer_ring, z_loop),
        "offset": _num(slab_offset),
        "thickness_mm": _num(final_thickness_mm),
        "parameters": params,
        "extensions": {"ifc": ifc_ext},
    }
    if hole_rings:
        slab_el["openings"] = [_ring_to_curve_loop(hr, z_loop) for hr in hole_rings]
    type_name = _ifc_get_type_name(elem)
    if type_name:
        slab_el["type_name"] = type_name
    return slab_el


def _ifc_try_column_semantic(
    elem: Any,
    geom_verts: list[list[float]],
    storey_name: str,
    units: str,
    params: dict[str, Any],
    ifc_ext: dict[str, Any],
    sync_key: str,
) -> dict[str, Any] | None:
    """Recover a vertical or inclined native IR column from an IfcColumn."""
    if not geom_verts or len(geom_verts) < 4:
        return None
    to_mm = 1.0 if units == "mm" else 1000.0
    xs = [v[0] for v in geom_verts]
    ys = [v[1] for v in geom_verts]
    zs = [v[2] for v in geom_verts]
    min_x, max_x = min(xs), max(xs)
    min_y, max_y = min(ys), max(ys)
    min_z, max_z = min(zs), max(zs)
    dx_mm = (max_x - min_x) * to_mm
    dy_mm = (max_y - min_y) * to_mm
    dz = max_z - min_z
    dz_mm = dz * to_mm
    if dz_mm < 500.0:
        return None

    z_band = max(10.0 / to_mm, 0.02 * dz)
    bot_pts = [v for v in geom_verts if v[2] <= min_z + z_band]
    top_pts = [v for v in geom_verts if v[2] >= max_z - z_band]
    if not bot_pts or not top_pts:
        return None

    bot_min_x = min(p[0] for p in bot_pts)
    bot_max_x = max(p[0] for p in bot_pts)
    bot_min_y = min(p[1] for p in bot_pts)
    bot_max_y = max(p[1] for p in bot_pts)
    top_min_x = min(p[0] for p in top_pts)
    top_max_x = max(p[0] for p in top_pts)
    top_min_y = min(p[1] for p in top_pts)
    top_max_y = max(p[1] for p in top_pts)

    bot_cx = 0.5 * (bot_min_x + bot_max_x)
    bot_cy = 0.5 * (bot_min_y + bot_max_y)
    top_cx = 0.5 * (top_min_x + top_max_x)
    top_cy = 0.5 * (top_min_y + top_max_y)

    drift_mm = math.hypot(top_cx - bot_cx, top_cy - bot_cy) * to_mm
    top_point: list[float] | None = None

    if drift_mm <= 50.0:
        # Vertical column
        if dx_mm < 30.0 or dy_mm < 30.0 or dx_mm > 2500.0 or dy_mm > 2500.0:
            return None
        cx = 0.5 * (min_x + max_x)
        cy = 0.5 * (min_y + max_y)
        base_point = [_num(cx), _num(cy), _num(min_z)]
        width_mm = dx_mm
        depth_mm = dy_mm
    else:
        # Inclined column: check prismatic cross-section bounds and steepness
        bot_dx = (bot_max_x - bot_min_x) * to_mm
        bot_dy = (bot_max_y - bot_min_y) * to_mm
        top_dx = (top_max_x - top_min_x) * to_mm
        top_dy = (top_max_y - top_min_y) * to_mm
        if (
            bot_dx < 30.0
            or bot_dy < 30.0
            or top_dx < 30.0
            or top_dy < 30.0
            or bot_dx > 2500.0
            or bot_dy > 2500.0
            or top_dx > 2500.0
            or top_dy > 2500.0
            or dz_mm < drift_mm * 0.5
        ):
            return None
        if (
            abs(bot_dx - top_dx) > 0.25 * max(bot_dx, top_dx) + 20.0
            or abs(bot_dy - top_dy) > 0.25 * max(bot_dy, top_dy) + 20.0
        ):
            return None
        base_point = [_num(bot_cx), _num(bot_cy), _num(min_z)]
        top_point = [_num(top_cx), _num(top_cy), _num(max_z)]
        width_mm = 0.5 * (bot_dx + top_dx)
        depth_mm = 0.5 * (bot_dy + top_dy)

    col: dict[str, Any] = {
        "sync_key": sync_key,
        "kind": "column",
        "name": str(getattr(elem, "Name", None) or sync_key),
        "layer": f"{storey_name}/{elem.is_a()}",
        "level": storey_name,
        "base_point": base_point,
        "height": _num(dz),
        "width_mm": _num(width_mm),
        "depth_mm": _num(depth_mm),
        "structural": True,
        "parameters": params,
        "extensions": {"ifc": ifc_ext},
    }
    if top_point is not None:
        col["top_point"] = top_point
    type_name = _ifc_get_type_name(elem)
    if type_name:
        col["type_name"] = type_name
    return col


def _ifc_try_beam_semantic(
    elem: Any,
    geom_verts: list[list[float]],
    storey_name: str,
    units: str,
    storey_scale: float,
    angle_to_rad: float,
    offset: tuple[float, float, float],
    params: dict[str, Any],
    ifc_ext: dict[str, Any],
    sync_key: str,
) -> dict[str, Any] | None:
    """Recover a straight prismatic native IR beam from an IfcBeam."""
    if not geom_verts or len(geom_verts) < 4:
        return None
    to_mm = 1.0 if units == "mm" else 1000.0

    start_pt: tuple[float, float, float] | None = None
    end_pt: tuple[float, float, float] | None = None
    width_mm: float | None = None
    depth_mm: float | None = None

    def _transverse_frame(u_axis: tuple[float, float, float]) -> tuple[tuple[float, float, float], tuple[float, float, float]] | None:
        if abs(u_axis[2]) >= 0.95:
            return None
        v_horiz = _v3_unit(_v3_cross((0.0, 0.0, 1.0), u_axis))
        if v_horiz is None:
            return None
        v_vert = _v3_unit(_v3_cross(u_axis, v_horiz))
        if v_vert is None:
            return None
        if v_vert[2] < 0.0:
            v_vert = (-v_vert[0], -v_vert[1], -v_vert[2])
            v_horiz = (-v_horiz[0], -v_horiz[1], -v_horiz[2])
        return v_horiz, v_vert

    # Path A: Native IFC Axis representation
    axis_curves = _ifc_extract_axis_curves(elem, storey_scale, angle_to_rad, offset, to_mm)
    if len(axis_curves) == 1:
        ac = axis_curves[0]
        if ac.get("type") == "line":
            p0, p1 = ac["start"], ac["end"]
            d = _v3_sub(p1, p0)
            length = _v3_norm(d)
            if length * to_mm >= 100.0:
                u_ax = _v3_scale(d, 1.0 / length)
                frame = _transverse_frame(u_ax)
                if frame is not None:
                    v_h, v_v = frame
                    hs = [_v3_dot((v[0], v[1], v[2]), v_h) for v in geom_verts]
                    vs = [_v3_dot((v[0], v[1], v[2]), v_v) for v in geom_verts]
                    w_mm = (max(hs) - min(hs)) * to_mm
                    d_mm = (max(vs) - min(vs)) * to_mm
                    if 20.0 <= w_mm <= 2500.0 and 20.0 <= d_mm <= 2500.0:
                        start_pt = p0
                        end_pt = p1
                        width_mm = w_mm
                        depth_mm = d_mm
        elif ac.get("type") in ("arc", "complex"):
            # Curved or multi-segment beam -> keep exact tessellated mesh
            return None

    # Path B: 3D principal axis of vertices when length / cross-section >= 2.5
    if start_pt is None or end_pt is None or width_mm is None or depth_mm is None:
        uniq = list({(round(v[0], 5), round(v[1], 5), round(v[2], 5)): (v[0], v[1], v[2]) for v in geom_verts}.values())
        if len(uniq) < 4:
            return None
        inv_n = 1.0 / len(uniq)
        mx = sum(p[0] for p in uniq) * inv_n
        my = sum(p[1] for p in uniq) * inv_n
        mz = sum(p[2] for p in uniq) * inv_n
        cov = [[0.0, 0.0, 0.0], [0.0, 0.0, 0.0], [0.0, 0.0, 0.0]]
        for px, py, pz in uniq:
            rx, ry, rz = px - mx, py - my, pz - mz
            cov[0][0] += rx * rx
            cov[0][1] += rx * ry
            cov[0][2] += rx * rz
            cov[1][1] += ry * ry
            cov[1][2] += ry * rz
            cov[2][2] += rz * rz
        cov[1][0] = cov[0][1]
        cov[2][0] = cov[0][2]
        cov[2][1] = cov[1][2]

        eig = _jacobi_eigen_3x3(cov)
        u_ax = eig[0][1]
        # Canonical sign for deterministic start -> end
        if u_ax[0] < -1e-9 or (abs(u_ax[0]) <= 1e-9 and u_ax[1] < -1e-9) or (
            abs(u_ax[0]) <= 1e-9 and abs(u_ax[1]) <= 1e-9 and u_ax[2] < 0.0
        ):
            u_ax = (-u_ax[0], -u_ax[1], -u_ax[2])

        frame = _transverse_frame(u_ax)
        if frame is None:
            return None
        v_h, v_v = frame

        ts = [_v3_dot((v[0], v[1], v[2]), u_ax) for v in geom_verts]
        hs = [_v3_dot((v[0], v[1], v[2]), v_h) for v in geom_verts]
        vs = [_v3_dot((v[0], v[1], v[2]), v_v) for v in geom_verts]

        t_min, t_max = min(ts), max(ts)
        h_min, h_max = min(hs), max(hs)
        v_min, v_max = min(vs), max(vs)

        length = t_max - t_min
        length_mm = length * to_mm
        w_mm = (h_max - h_min) * to_mm
        d_mm = (v_max - v_min) * to_mm
        cross_max = max(w_mm, d_mm)
        if (
            min(w_mm, d_mm) < 20.0
            or cross_max > 2500.0
            or length_mm < 100.0
            or length_mm / cross_max < 2.5
        ):
            return None

        # Straightness check: start & end cross-section centroids align with overall transverse center
        end_band = max(20.0 / to_mm, 0.08 * length)
        h_mid = 0.5 * (h_min + h_max)
        v_mid = 0.5 * (v_min + v_max)
        tol_trans = (0.25 * cross_max + 20.0) / to_mm
        for band_pts in (
            [i for i, t in enumerate(ts) if t <= t_min + end_band],
            [i for i, t in enumerate(ts) if t >= t_max - end_band],
        ):
            if not band_pts:
                return None
            bh = 0.5 * (min(hs[i] for i in band_pts) + max(hs[i] for i in band_pts))
            bv = 0.5 * (min(vs[i] for i in band_pts) + max(vs[i] for i in band_pts))
            if abs(bh - h_mid) > tol_trans or abs(bv - v_mid) > tol_trans:
                return None

        # Place beam curve at top-center (matches Revit Z Justification = Top and bimpipe clash)
        start_pt = _v3_add(_v3_add(_v3_scale(u_ax, t_min), _v3_scale(v_h, h_mid)), _v3_scale(v_v, v_max))
        end_pt = _v3_add(_v3_add(_v3_scale(u_ax, t_max), _v3_scale(v_h, h_mid)), _v3_scale(v_v, v_max))
        width_mm = w_mm
        depth_mm = d_mm

    beam: dict[str, Any] = {
        "sync_key": sync_key,
        "kind": "beam",
        "name": str(getattr(elem, "Name", None) or sync_key),
        "layer": f"{storey_name}/{elem.is_a()}",
        "level": storey_name,
        "curve": {
            "type": "line",
            "start": [_num(start_pt[0]), _num(start_pt[1]), _num(start_pt[2])],
            "end": [_num(end_pt[0]), _num(end_pt[1]), _num(end_pt[2])],
        },
        "width_mm": _num(width_mm),
        "depth_mm": _num(depth_mm),
        "parameters": params,
        "extensions": {"ifc": ifc_ext},
    }
    type_name = _ifc_get_type_name(elem)
    if type_name:
        beam["type_name"] = type_name
    return beam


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
    blobs_dir: Path | None = None,
    inline_face_limit: int = 2000,
    mesh_stats: dict[str, Any] | None = None,
    write_blobs: bool = True,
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
    # Storey Elevation, ObjectPlacement, Axis & MaterialLayers are in file units
    file_to_m = float(ifc_unit.calculate_unit_scale(model) or 1.0)
    storey_scale = file_to_m * geom_scale
    file_to_mm = file_to_m * 1000.0
    try:
        angle_to_rad = float(ifc_unit.calculate_unit_scale(model, "PLANEANGLEUNIT") or 1.0)
    except Exception:
        angle_to_rad = 1.0

    resolved_blobs_dir = blobs_dir if blobs_dir is not None else (path.parent / ".bimpipe" / "blobs")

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

    # 1. Storeys -> elevation lookup + opt-in IR 'level' elements
    storeys = model.by_type("IfcBuildingStorey")
    storey_elev_by_id: dict[int, float] = {}
    for st in storeys:
        raw_elev = getattr(st, "Elevation", None)
        if raw_elev is not None:
            storey_elev_by_id[st.id()] = float(raw_elev) * storey_scale + offset[2]
        else:
            try:
                import ifcopenshell.util.placement as ifc_pl  # type: ignore

                st_pl = getattr(st, "ObjectPlacement", None)
                if st_pl is not None:
                    m_st = ifc_pl.get_local_placement(st_pl)
                    storey_elev_by_id[st.id()] = float(m_st[2][3]) * storey_scale + offset[2]
            except Exception:
                pass

    if include_levels:
        for st in sorted(storeys, key=lambda s: float(getattr(s, "Elevation", 0.0) or 0.0)):
            st_name = str(getattr(st, "Name", None) or getattr(st, "LongName", None) or st.GlobalId)
            elev = storey_elev_by_id.get(st.id(), float(getattr(st, "Elevation", 0.0) or 0.0) * storey_scale + offset[2])
            elements.append({
                "sync_key": unique_key(f"ifc:level/{st_name}"),
                "kind": "level",
                "name": st_name,
                "elevation": _num(elev),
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
        storey_elev = storey_elev_by_id.get(container.id()) if container is not None else None
        gid = str(getattr(prod, "GlobalId", "") or f"id_{prod.id()}")
        sk = unique_key(f"ifc:{cls_name}/{gid}")
        params, ifc_ext = _ifc_extract_metadata(prod, storey_name)
        if psets_to_params and "psets" in ifc_ext:
            params.update(ifc_ext["psets"])

        # Smart semantic native BIM extraction (defensively wrapped; exotic geometry falls back to mesh)
        if not mesh_only:
            sem_el: dict[str, Any] | None = None
            try:
                if cls_name in ("IfcWall", "IfcWallStandardCase"):
                    sem_el = _ifc_try_wall_semantic(
                        prod,
                        verts,
                        storey_name,
                        storey_elev,
                        out_units,
                        storey_scale,
                        file_to_mm,
                        angle_to_rad,
                        offset,
                        params,
                        ifc_ext,
                        sk,
                    )
                elif cls_name == "IfcSlab":
                    sem_el = _ifc_try_slab_semantic(
                        prod,
                        verts,
                        faces,
                        storey_name,
                        storey_elev,
                        out_units,
                        file_to_mm,
                        params,
                        ifc_ext,
                        sk,
                    )
                elif cls_name == "IfcColumn":
                    sem_el = _ifc_try_column_semantic(
                        prod,
                        verts,
                        storey_name,
                        out_units,
                        params,
                        ifc_ext,
                        sk,
                    )
                elif cls_name == "IfcBeam":
                    sem_el = _ifc_try_beam_semantic(
                        prod,
                        verts,
                        storey_name,
                        out_units,
                        storey_scale,
                        angle_to_rad,
                        offset,
                        params,
                        ifc_ext,
                        sk,
                    )
            except Exception:
                sem_el = None

            if sem_el is not None:
                elements.append(sem_el)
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
                "parameters": params,
                "extensions": {"ifc": ifc_ext},
            }
        _attach_mesh_geometry(
            el,
            {"vertices": verts, "faces": faces},
            resolved_blobs_dir,
            inline_face_limit,
            mesh_stats=mesh_stats,
            write_blobs=write_blobs,
        )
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


def _build_ir_from_file(
    args: argparse.Namespace,
    *,
    write_blobs: bool = True,
) -> tuple[dict[str, Any], dict[str, Any], dict[str, Any]]:
    path = Path(args.input).resolve()
    if not path.exists():
        raise FileNotFoundError(f"Input file not found: {path}")

    ext = path.suffix.lower()
    offset = _parse_offset(args.offset)
    out_units = args.units
    source_id = args.source_id or f"import:{path.name}"
    blobs_dir = (
        Path(args.blobs_dir).resolve()
        if getattr(args, "blobs_dir", None)
        else (path.parent / ".bimpipe" / "blobs")
    )
    inline_face_limit = int(getattr(args, "inline_mesh_faces", 2000))
    mesh_stats = _new_mesh_stats()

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
            blobs_dir=blobs_dir,
            inline_face_limit=inline_face_limit,
            mesh_stats=mesh_stats,
            write_blobs=write_blobs,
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
                }
            else:
                el = {
                    "sync_key": sk,
                    "kind": "direct_shape",
                    "name": m["name"],
                    "category": args.category,
                }
            _attach_mesh_geometry(
                el,
                m["mesh"],
                blobs_dir,
                inline_face_limit,
                mesh_stats=mesh_stats,
                write_blobs=write_blobs,
            )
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
    return ir_doc, extra_meta, mesh_stats


def cmd_read(args: argparse.Namespace) -> int:
    ir_doc, _, _ = _build_ir_from_file(args, write_blobs=True)
    if getattr(args, "ndjson", False):
        _emit_ndjson(ir_doc, out=args.out)
    else:
        _emit_json(ir_doc, out=args.out)
    return 0


def cmd_inspect(args: argparse.Namespace) -> int:
    ir_doc, extra_meta, mesh_stats = _build_ir_from_file(args, write_blobs=False)
    els = ir_doc["elements"]
    kinds: dict[str, int] = {}
    total_verts = int(mesh_stats["total_vertices"])
    total_faces = int(mesh_stats["total_faces"])
    offloaded_blobs_count = int(mesh_stats["offloaded_blobs_count"])

    bbox_stats = {
        "bbox_min": list(mesh_stats["bbox_min"]) if mesh_stats["bbox_min"] is not None else None,
        "bbox_max": list(mesh_stats["bbox_max"]) if mesh_stats["bbox_max"] is not None else None,
    }

    def _add_curve_pts(c: dict[str, Any] | None) -> None:
        if not isinstance(c, dict):
            return
        for key in ("start", "mid", "end"):
            p = c.get(key)
            if isinstance(p, list) and len(p) == 3:
                _update_bbox_stats(bbox_stats, p)

    for el in els:
        k = el["kind"]
        kinds[k] = kinds.get(k, 0) + 1
        _add_curve_pts(el.get("curve"))
        for seg in el.get("boundary") or ():
            _add_curve_pts(seg)
        bp = el.get("base_point")
        if isinstance(bp, list) and len(bp) == 3:
            _update_bbox_stats(bbox_stats, bp)
            h = el.get("height")
            if isinstance(h, (int, float)):
                _update_bbox_stats(bbox_stats, [bp[0], bp[1], bp[2] + float(h)])
        tp = el.get("top_point")
        if isinstance(tp, list) and len(tp) == 3:
            _update_bbox_stats(bbox_stats, tp)

    bbox = (
        {
            "min": [_num(bbox_stats["bbox_min"][0]), _num(bbox_stats["bbox_min"][1]), _num(bbox_stats["bbox_min"][2])],
            "max": [_num(bbox_stats["bbox_max"][0]), _num(bbox_stats["bbox_max"][1]), _num(bbox_stats["bbox_max"][2])],
        }
        if bbox_stats["bbox_min"] is not None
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
        "offloaded_blobs_count": offloaded_blobs_count,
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
    p.add_argument(
        "--blobs-dir",
        default=None,
        help="Directory for out-of-band .obj mesh blobs (default: <input_dir>/.bimpipe/blobs)",
    )
    p.add_argument(
        "--inline-mesh-faces",
        type=int,
        default=2000,
        help="Max faces to inline in JSON; larger meshes offload to .obj blobs (0=always offload, -1=always inline, default: 2000)",
    )


def main() -> int:
    ap = argparse.ArgumentParser(
        prog="bimpipe-import",
        description="Universal OBJ / STL / GLB / glTF / IFC -> Scene/BIM IR v0.1 producer.",
    )
    sub = ap.add_subparsers(dest="cmd", required=True)

    p_r = sub.add_parser("read", help="Convert OBJ/STL/GLB/glTF/IFC to Scene/BIM IR v0.1")
    _add_common_flags(p_r)
    p_r.add_argument("-o", "--out", default=None, help="Output IR file path (default: stdout)")
    p_r.add_argument(
        "--ndjson",
        action="store_true",
        help="Emit streaming NDJSON (line 1 header envelope, subsequent lines one element object each)",
    )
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
