"""Live E2E smoke test for ARC-31: Multi-3D Adapters (bimmux-py, build123d, Blender 5.x, OBJ, STL, GLB, IFC).

Verifies that a SINGLE `bimmux apply` idempotently synchronizes into Revit 2024 scenes from:
  1. `bimmux-py` fluent Python SDK (parametric pavilion: slab, walls, columns, beams, canopy mesh)
  2. `bimmux-py` + `build123d` OCCT solid (CAD venv tessellation -> DirectShape)
  3. `bimmux-blender` headless Blender 5.x roundtrip (`bimmux pull | bimmux-blender write` + `.blend -> read -> apply`)
  4. `bimmux-import` multi-group `.obj` -> DirectShape
  5. `bimmux-import` binary `.stl` (vertex welding) -> DirectShape
  6. `bimmux-import` glTF 2.0 binary `.glb` (TRS node transform + Y-up -> Z-up + m -> mm) -> DirectShape
  7. `bimmux-import` `.ifc` (pure-Rust ifc-lite wall + slab DirectShape with OST_Walls/OST_Floors + Pset metadata) -> Revit 2024 + 3D capture PNG

Usage:
  python tests/live_multi3d_smoke.py --revit-target 2024 --doc bimmux_e2e_test
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
import struct
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Any

import jsonschema

REPO_ROOT = Path(__file__).resolve().parents[1]
SCHEMA_PATH = REPO_ROOT / "schema" / "scene-ir.v0.1.json"
CAD_VENV_PY = Path(
    os.environ.get("BIMMUX_CAD_PYTHON")
    or str(Path.home() / ".gemini" / "antigravity" / "plugin_data" / "cad" / "venv" / "Scripts" / "python.exe")
)


def load_schema() -> dict[str, Any]:
    return json.loads(SCHEMA_PATH.read_text(encoding="utf-8"))


def validate_ir(ir_doc: dict[str, Any], schema: dict[str, Any], label: str) -> None:
    try:
        jsonschema.validate(instance=ir_doc, schema=schema)
    except jsonschema.ValidationError as ex:
        raise AssertionError(f"[{label}] Scene IR v0.1 schema validation failed at {list(ex.path)}: {ex.message}") from ex


def run_cmd(cmd: list[str], stdin_text: str | None = None, timeout: int = 120) -> tuple[int, str, str]:
    resolved = [shutil.which(cmd[0]) or cmd[0], *cmd[1:]]
    proc = subprocess.run(
        resolved,
        input=stdin_text,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
    )
    return proc.returncode, proc.stdout.strip(), proc.stderr.strip()


def apply_and_verify_idempotent(
    ir_doc: dict[str, Any], target: str, doc: str, label: str
) -> dict[str, Any]:
    payload = json.dumps(ir_doc, ensure_ascii=False)
    rc, out, err = run_cmd(
        ["bimmux", "--target", target, "--doc", doc, "--json", "apply", "-", "--fallback-types", "--prune"],
        stdin_text=payload,
    )
    assert rc == 0, f"[{label}] apply failed (rc={rc}): {out} | stderr={err}"
    resp = json.loads(out)
    assert resp.get("ok") is True, f"[{label}] apply not ok: {resp}"
    summary = resp["result"]["summary"]
    assert summary.get("failed", 0) == 0, f"[{label}] apply had failed elements: {resp}"

    # Verify idempotency via immediate follow-up `plan`
    rc_p, out_p, err_p = run_cmd(
        ["bimmux", "--target", target, "--doc", doc, "--json", "plan", "-", "--fallback-types", "--prune"],
        stdin_text=payload,
    )
    assert rc_p == 0, f"[{label}] idempotency plan failed (rc={rc_p}): {out_p} | {err_p}"
    p_resp = json.loads(out_p)
    p_sum = p_resp["result"]["summary"]
    assert p_sum["create"] == 0 and p_sum["update"] == 0 and p_sum["delete"] == 0, (
        f"[{label}] Expected 0 drift after apply, got {p_sum}"
    )
    return resp


def write_sample_obj(path: Path) -> None:
    """Write a 2-group Z-up millimeter OBJ with two distinct pedestals."""
    def box_lines(name: str, mat: str, ox: float, oy: float, oz: float, sx: float, sy: float, sz: float, v_off: int) -> list[str]:
        verts = [
            (ox, oy, oz), (ox + sx, oy, oz), (ox + sx, oy + sy, oz), (ox, oy + sy, oz),
            (ox, oy, oz + sz), (ox + sx, oy, oz + sz), (ox + sx, oy + sy, oz + sz), (ox, oy + sy, oz + sz),
        ]
        faces = [
            (1, 3, 2), (1, 4, 3), (5, 6, 7), (5, 7, 8),
            (1, 2, 6), (1, 6, 5), (3, 4, 8), (3, 8, 7),
            (2, 3, 7), (2, 7, 6), (4, 1, 5), (4, 5, 8),
        ]
        lines = [f"o {name}", f"usemtl {mat}"]
        for x, y, z in verts:
            lines.append(f"v {x} {y} {z}")
        for a, b, c in faces:
            lines.append(f"f {a + v_off} {b + v_off} {c + v_off}")
        return lines

    lines = ["# bimmux ARC-31 OBJ smoke"]
    lines += box_lines("Pedestal_A", "Concrete", 10500, 22000, 0, 1500, 1500, 1200, 0)
    lines += box_lines("Pedestal_B", "Timber", 12800, 22000, 0, 1500, 1500, 1800, 8)
    path.write_text("\n".join(lines) + "\n", encoding="utf-8")


def write_sample_binary_stl(path: Path) -> None:
    """Write a binary STL solid box (12 triangles, 36 unindexed vertices -> tests vertex welding)."""
    ox, oy, oz = 10500.0, 25000.0, 0.0
    sx, sy, sz = 2000.0, 1800.0, 1500.0
    v = [
        (ox, oy, oz), (ox + sx, oy, oz), (ox + sx, oy + sy, oz), (ox, oy + sy, oz),
        (ox, oy, oz + sz), (ox + sx, oy, oz + sz), (ox + sx, oy + sy, oz + sz), (ox, oy + sy, oz + sz),
    ]
    tris = [
        (0, 2, 1), (0, 3, 2), (4, 5, 6), (4, 6, 7),
        (0, 1, 5), (0, 5, 4), (2, 3, 7), (2, 7, 6),
        (1, 2, 6), (1, 6, 5), (3, 0, 4), (3, 4, 7),
    ]
    buf = bytearray(b"bimmux ARC-31 binary STL".ljust(80, b"\0"))
    buf += struct.pack("<I", len(tris))
    for a, b, c in tris:
        buf += struct.pack("<3f", 0.0, 0.0, 0.0)
        for idx in (a, b, c):
            buf += struct.pack("<3f", *v[idx])
        buf += struct.pack("<H", 0)
    path.write_bytes(bytes(buf))


def write_sample_glb(path: Path) -> None:
    """Write a minimal spec-compliant glTF 2.0 binary (.glb) Y-up meters unit box with node translation."""
    # 1m x 2m x 1.2m box in glTF Y-up (X right, Y height=2m, Z depth=1.2m)
    verts = [
        (0.0, 0.0, 0.0), (1.5, 0.0, 0.0), (1.5, 0.0, 1.2), (0.0, 0.0, 1.2),
        (0.0, 2.2, 0.0), (1.5, 2.2, 0.0), (1.5, 2.2, 1.2), (0.0, 2.2, 1.2),
    ]
    indices = [
        0, 1, 2, 0, 2, 3,
        4, 6, 5, 4, 7, 6,
        0, 5, 1, 0, 4, 5,
        2, 7, 3, 2, 6, 7,
        1, 6, 2, 1, 5, 6,
        3, 4, 0, 3, 7, 4,
    ]
    pos_bytes = b"".join(struct.pack("<3f", *p) for p in verts)
    idx_bytes = b"".join(struct.pack("<H", i) for i in indices)
    bin_data = pos_bytes + idx_bytes
    while len(bin_data) % 4 != 0:
        bin_data += b"\x00"

    gltf = {
        "asset": {"version": "2.0", "generator": "bimmux-test"},
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        "nodes": [{
            "name": "GLB_Kiosk",
            "mesh": 0,
            # In glTF Y-up meters: X=13.5m, Y=0m (Z=0 in Revit), Z=-26.8m (Y=+26.8m in Revit)
            "translation": [13.5, 0.0, -26.8],
        }],
        "meshes": [{
            "name": "GLB_Kiosk_Mesh",
            "primitives": [{"attributes": {"POSITION": 0}, "indices": 1, "material": 0}],
        }],
        "materials": [{"name": "AnodizedAluminum"}],
        "buffers": [{"byteLength": len(bin_data)}],
        "bufferViews": [
            {"buffer": 0, "byteOffset": 0, "byteLength": len(pos_bytes)},
            {"buffer": 0, "byteOffset": len(pos_bytes), "byteLength": len(idx_bytes)},
        ],
        "accessors": [
            {"bufferView": 0, "componentType": 5126, "count": len(verts), "type": "VEC3",
             "min": [0.0, 0.0, 0.0], "max": [1.5, 2.2, 1.2]},
            {"bufferView": 1, "componentType": 5123, "count": len(indices), "type": "SCALAR"},
        ],
    }
    json_bytes = json.dumps(gltf, separators=(",", ":")).encode("utf-8")
    while len(json_bytes) % 4 != 0:
        json_bytes += b" "

    total_len = 12 + 8 + len(json_bytes) + 8 + len(bin_data)
    glb = bytearray()
    glb += struct.pack("<III", 0x46546C67, 2, total_len)
    glb += struct.pack("<II", len(json_bytes), 0x4E4F534A)
    glb += json_bytes
    glb += struct.pack("<II", len(bin_data), 0x004E4942)
    glb += bin_data
    path.write_bytes(bytes(glb))


def write_sample_ifc4(path: Path) -> None:
    """Create a real IFC4 model with IfcBuildingStorey, IfcWall (Pset_WallCommon), and IfcSlab via ifcopenshell."""
    import ifcopenshell  # type: ignore
    import ifcopenshell.api  # type: ignore

    model = ifcopenshell.api.run("project.create_file", version="IFC4")
    project = ifcopenshell.api.run("root.create_entity", model, ifc_class="IfcProject", name="BimmuxARC31")
    ifcopenshell.api.run("unit.assign_unit", model, length={"is_metric": True, "raw": "MILLIMETERS"})
    ctx = ifcopenshell.api.run("context.add_context", model, context_type="Model")
    body = ifcopenshell.api.run(
        "context.add_context", model, context_type="Model", context_identifier="Body", target_view="MODEL_VIEW", parent=ctx
    )
    site = ifcopenshell.api.run("root.create_entity", model, ifc_class="IfcSite", name="Site")
    bldg = ifcopenshell.api.run("root.create_entity", model, ifc_class="IfcBuilding", name="Bldg")
    storey = ifcopenshell.api.run("root.create_entity", model, ifc_class="IfcBuildingStorey", name="Level 1")
    storey.Elevation = 0.0
    ifcopenshell.api.run("aggregate.assign_object", model, relating_object=project, products=[site])
    ifcopenshell.api.run("aggregate.assign_object", model, relating_object=site, products=[bldg])
    ifcopenshell.api.run("aggregate.assign_object", model, relating_object=bldg, products=[storey])

    # Straight wall 5000 x 250 x 3200 mm at (45000, 0, 0)
    wall = ifcopenshell.api.run("root.create_entity", model, ifc_class="IfcWall", name="IFC_Partition_01")
    ifcopenshell.api.run("spatial.assign_container", model, relating_structure=storey, products=[wall])
    rep_w = ifcopenshell.api.run(
        "geometry.add_wall_representation",
        model,
        context=body,
        length=5.0,
        height=3.2,
        thickness=0.25,
    )
    ifcopenshell.api.run("geometry.assign_representation", model, product=wall, representation=rep_w)
    import numpy as np  # type: ignore
    mat_w = np.eye(4)
    mat_w[0, 3] = 17.5  # meters in edit_object_placement
    mat_w[1, 3] = 22.0
    ifcopenshell.api.run("geometry.edit_object_placement", model, product=wall, matrix=mat_w)
    pset = ifcopenshell.api.run("pset.add_pset", model, product=wall, name="Pset_WallCommon")
    ifcopenshell.api.run("pset.edit_pset", model, pset=pset, properties={"FireRating": "EI60", "IsExternal": True})

    # Slab 5000 x 3500 x 200 mm at (17500, 22000, 0)
    slab = ifcopenshell.api.run("root.create_entity", model, ifc_class="IfcSlab", name="IFC_Floor_01")
    ifcopenshell.api.run("spatial.assign_container", model, relating_structure=storey, products=[slab])
    rep_s = ifcopenshell.api.run(
        "geometry.add_slab_representation",
        model,
        context=body,
        depth=0.2,
        polyline=[(0.0, 0.0), (5.0, 0.0), (5.0, 3.5), (0.0, 3.5), (0.0, 0.0)],
    )
    ifcopenshell.api.run("geometry.assign_representation", model, product=slab, representation=rep_s)
    mat_s = np.eye(4)
    mat_s[0, 3] = 17.5
    mat_s[1, 3] = 22.0
    ifcopenshell.api.run("geometry.edit_object_placement", model, product=slab, matrix=mat_s)

    model.write(str(path))


def main() -> int:
    ap = argparse.ArgumentParser(description="Live multi-3D E2E smoke test for ARC-31.")
    ap.add_argument("--revit-target", default="2024")
    ap.add_argument("--doc", default="bimmux_e2e_test")
    ap.add_argument("--out-dir", default=None, help="Optional dir to keep capture PNG & sample .blend")
    args = ap.parse_args()

    schema = load_schema()
    target = args.revit_target
    doc = args.doc
    passed = 0
    total = 7

    with tempfile.TemporaryDirectory(prefix="bimmux_arc31_") as tmp:
        work = Path(args.out_dir).resolve() if args.out_dir else Path(tmp)
        work.mkdir(parents=True, exist_ok=True)
        captured_keys: list[str] = []

        # ------------------------------------------------------------------
        # 1. bimmux-py parametric pavilion -> Revit 2024 (idempotent)
        # ------------------------------------------------------------------
        print("[1/7] bimmux-py parametric pavilion -> schema -> Revit 2024...")
        ex_script = REPO_ROOT / "adapters" / "py" / "examples" / "parametric_pavilion.py"
        rc, out, err = run_cmd([sys.executable, str(ex_script), "--offset-x", "0", "--offset-y", "22000", "--level", "Level 1"])
        assert rc == 0, f"parametric_pavilion failed: {err}"
        py_ir = json.loads(out)
        validate_ir(py_ir, schema, "bimmux-py")
        resp1 = apply_and_verify_idempotent(py_ir, target, doc, "bimmux-py")
        captured_keys.extend(el["sync_key"] for el in py_ir["elements"])
        print(f"      PASS: {len(py_ir['elements'])} elements synced & idempotent ({resp1['latency_ms']:.1f} ms)")
        passed += 1

        # ------------------------------------------------------------------
        # 2. bimmux-py + build123d OCCT BRep solid (CAD venv) -> Revit 2024
        # ------------------------------------------------------------------
        print("[2/7] bimmux-py + build123d OCCT solid -> schema -> Revit 2024...")
        assert CAD_VENV_PY.exists(), f"CAD venv not found at {CAD_VENV_PY}"
        cad_code = (
            "from build123d import Box, Cylinder, Location; "
            "from bimmux_py import Scene; "
            "part = Box(1800, 1800, 900) - Cylinder(radius=450, height=1200); "
            "s = Scene('py:build123d-smoke', units='mm'); "
            "s.add_cad('cad/build123d/pier_cap', part, category='OST_GenericModel', "
            "offset=(11500, 30500, 450), parameters={'Comments': 'build123d OCCT boolean'}); "
            "s.emit()"
        )
        rc, out, err = run_cmd([str(CAD_VENV_PY), "-c", cad_code])
        assert rc == 0, f"build123d script failed: {err}"
        cad_ir = json.loads(out)
        validate_ir(cad_ir, schema, "build123d")
        v_cnt = len(cad_ir["elements"][0]["mesh"]["vertices"])
        f_cnt = len(cad_ir["elements"][0]["mesh"]["faces"])
        assert v_cnt >= 20 and f_cnt >= 20, f"Unexpected OCCT mesh size: v={v_cnt} f={f_cnt}"
        resp2 = apply_and_verify_idempotent(cad_ir, target, doc, "build123d")
        captured_keys.append("cad/build123d/pier_cap")
        print(f"      PASS: build123d boolean solid ({v_cnt} verts, {f_cnt} tris) synced ({resp2['latency_ms']:.1f} ms)")
        passed += 1

        # ------------------------------------------------------------------
        # 3. Headless Blender 5.x roundtrip (write .blend + read .blend -> Revit)
        # ------------------------------------------------------------------
        print("[3/7] bimmux-blender headless Blender 5.x roundtrip (pull->write & read->apply)...")
        rc_st, out_st, _ = run_cmd(["bimmux-blender", "status"])
        assert rc_st == 0, f"bimmux-blender status failed: {out_st}"
        st_info = json.loads(out_st)
        assert st_info.get("ok") is True, f"Blender not ready: {st_info}"

        # 3a. Live Revit pull -> bimmux-blender write -> context.blend
        rc_pl, out_pl, err_pl = run_cmd(["bimmux", "--target", target, "--doc", doc, "pull", "--tracked-only"])
        assert rc_pl == 0, f"bimmux pull failed: {err_pl}"
        pulled_blend = work / "revit_context.blend"
        rc_bw, out_bw, err_bw = run_cmd(
            ["bimmux-blender", "write", "-", "--out", str(pulled_blend)],
            stdin_text=out_pl,
        )
        assert rc_bw == 0, f"bimmux-blender write failed: {out_bw} | {err_bw}"
        bw_info = json.loads(out_bw)
        assert pulled_blend.exists() and bw_info.get("objects_created", 0) > 0, f"Bad .blend write: {bw_info}"

        # 3b. Build a native Blender .blend with a MESH + CURVE wall and read it back into Revit
        author_blend = work / "authored_in_blender.blend"
        author_script = work / "make_blend.py"
        author_script.write_text(
            "import bpy\n"
            "for o in list(bpy.data.objects): bpy.data.objects.remove(o, do_unlink=True)\n"
            "col_m = bpy.data.collections.new('Massing')\n"
            "bpy.context.scene.collection.children.link(col_m)\n"
            "bpy.ops.mesh.primitive_ico_sphere_add(subdivisions=2, radius=1.1, location=(4.0, 31.0, 1.3))\n"
            "ico = bpy.context.active_object\n"
            "ico.name = 'Sculpture_Sphere'\n"
            "for c in list(ico.users_collection): c.objects.unlink(ico)\n"
            "col_m.objects.link(ico)\n"
            "col_w = bpy.data.collections.new('Walls')\n"
            "bpy.context.scene.collection.children.link(col_w)\n"
            "cd = bpy.data.curves.new('BlenderWallCurve', type='CURVE')\n"
            "cd.dimensions = '3D'\n"
            "sp = cd.splines.new('POLY')\n"
            "sp.points.add(1)\n"
            "sp.points[0].co = (0.0, 31.0, 0.0, 1.0)\n"
            "sp.points[1].co = (8.0, 31.0, 0.0, 1.0)\n"
            "wobj = bpy.data.objects.new('Blender_Wall_01', cd)\n"
            "wobj['bimmux_kind'] = 'wall'\n"
            "wobj['bimmux_level'] = 'Level 1'\n"
            "wobj['bimmux_height'] = 3200.0\n"
            "col_w.objects.link(wobj)\n"
            f"bpy.ops.wm.save_as_mainfile(filepath=r'{author_blend}')\n",
            encoding="utf-8",
        )
        rc_mk, _, err_mk = run_cmd([
            st_info["blender_exe"], "--background", "--factory-startup", "--python-exit-code", "1",
            "--python", str(author_script),
        ])
        assert rc_mk == 0 and author_blend.exists(), f"Failed authoring sample .blend: {err_mk}"

        rc_br, out_br, err_br = run_cmd([
            "bimmux-blender", "read", str(author_blend), "--level", "Level 1", "--source-id", "blender:arc31-smoke"
        ])
        assert rc_br == 0, f"bimmux-blender read failed: {out_br} | {err_br}"
        bl_ir = json.loads(out_br)
        validate_ir(bl_ir, schema, "bimmux-blender")
        kinds_bl = {e["kind"] for e in bl_ir["elements"]}
        assert {"wall", "direct_shape"}.issubset(kinds_bl), f"Expected wall + direct_shape from Blender: {kinds_bl}"
        resp3 = apply_and_verify_idempotent(bl_ir, target, doc, "bimmux-blender")
        captured_keys.extend(e["sync_key"] for e in bl_ir["elements"])
        print(
            f"      PASS: {st_info['version']} wrote {bw_info['objects_created']} Revit objs -> .blend, "
            f"and synced {len(bl_ir['elements'])} Blender objs -> Revit ({resp3['latency_ms']:.1f} ms)"
        )
        passed += 1

        # ------------------------------------------------------------------
        # 4. Universal OBJ import -> Revit 2024
        # ------------------------------------------------------------------
        print("[4/7] bimmux-import multi-group OBJ -> schema -> Revit 2024...")
        obj_file = work / "pedestals.obj"
        write_sample_obj(obj_file)
        rc_oi, out_oi, _ = run_cmd(["bimmux-import", "inspect", str(obj_file)])
        assert rc_oi == 0 and json.loads(out_oi)["elements_count"] == 2
        rc_or, out_or, err_or = run_cmd([
            "bimmux-import", "read", str(obj_file), "--source-id", "import:arc31-obj", "--category", "OST_Furniture"
        ])
        assert rc_or == 0, f"OBJ import failed: {err_or}"
        obj_ir = json.loads(out_or)
        validate_ir(obj_ir, schema, "OBJ")
        assert len(obj_ir["elements"]) == 2
        resp4 = apply_and_verify_idempotent(obj_ir, target, doc, "OBJ")
        captured_keys.extend(e["sync_key"] for e in obj_ir["elements"])
        print(f"      PASS: 2 OBJ groups synced as OST_Furniture ({resp4['latency_ms']:.1f} ms)")
        passed += 1

        # ------------------------------------------------------------------
        # 5. Universal Binary STL import (with vertex welding) -> Revit 2024
        # ------------------------------------------------------------------
        print("[5/7] bimmux-import binary STL (vertex welding) -> schema -> Revit 2024...")
        stl_file = work / "block.stl"
        write_sample_binary_stl(stl_file)
        rc_sr, out_sr, err_sr = run_cmd([
            "bimmux-import", "read", str(stl_file), "--source-id", "import:arc31-stl", "--category", "OST_Site"
        ])
        assert rc_sr == 0, f"STL import failed: {err_sr}"
        stl_ir = json.loads(out_sr)
        validate_ir(stl_ir, schema, "STL")
        stl_mesh = stl_ir["elements"][0]["mesh"]
        assert len(stl_mesh["vertices"]) == 8 and len(stl_mesh["faces"]) == 12, (
            f"Expected welded 8 verts / 12 tris, got {len(stl_mesh['vertices'])} / {len(stl_mesh['faces'])}"
        )
        resp5 = apply_and_verify_idempotent(stl_ir, target, doc, "STL")
        captured_keys.append(stl_ir["elements"][0]["sync_key"])
        print(f"      PASS: Binary STL welded 36->8 verts, synced as OST_Site ({resp5['latency_ms']:.1f} ms)")
        passed += 1

        # ------------------------------------------------------------------
        # 6. Universal GLB (glTF 2.0 binary, Y-up -> Z-up, m -> mm) -> Revit 2024
        # ------------------------------------------------------------------
        print("[6/7] bimmux-import GLB (glTF 2.0 TRS + Y-up->Z-up + m->mm) -> Revit 2024...")
        glb_file = work / "kiosk.glb"
        write_sample_glb(glb_file)
        rc_gr, out_gr, err_gr = run_cmd([
            "bimmux-import", "read", str(glb_file), "--source-id", "import:arc31-glb", "--category", "OST_Mass"
        ])
        assert rc_gr == 0, f"GLB import failed: {err_gr}"
        glb_ir = json.loads(out_gr)
        validate_ir(glb_ir, schema, "GLB")
        glb_verts = glb_ir["elements"][0]["mesh"]["vertices"]
        xs = [p[0] for p in glb_verts]
        ys = [p[1] for p in glb_verts]
        zs = [p[2] for p in glb_verts]
        # Verify m->mm & Y-up->Z-up: X in [13500, 15000], Y in [25600, 26800], Z in [0, 2200]
        assert abs(min(xs) - 13500.0) < 1.0 and abs(max(zs) - 2200.0) < 1.0 and abs(max(ys) - 26800.0) < 1.0, (
            f"Unexpected GLB transform bbox: X={min(xs)}..{max(xs)}, Y={min(ys)}..{max(ys)}, Z={min(zs)}..{max(zs)}"
        )
        resp6 = apply_and_verify_idempotent(glb_ir, target, doc, "GLB")
        captured_keys.append(glb_ir["elements"][0]["sync_key"])
        print(f"      PASS: GLB transformed & synced as OST_Mass ({resp6['latency_ms']:.1f} ms)")
        passed += 1

        # ------------------------------------------------------------------
        # 7. Universal IFC4 geometry + Pset import (pure-Rust ifc-lite) -> Revit 2024 + Capture PNG
        # ------------------------------------------------------------------
        print("[7/7] bimmux-import IFC4 (pure-Rust ifc-lite OST_Walls + OST_Floors DirectShape + Psets) -> Revit 2024...")
        ifc_file = work / "sample_arc31.ifc"
        write_sample_ifc4(ifc_file)
        rc_ir, out_ir, err_ir = run_cmd([
            "bimmux-import", "read", str(ifc_file), "--source-id", "import:arc31-ifc"
        ])
        assert rc_ir == 0, f"IFC import failed: {err_ir}"
        ifc_ir = json.loads(out_ir)
        validate_ir(ifc_ir, schema, "IFC4")
        ifc_classes = {
            (e.get("extensions") or {}).get("ifc", {}).get("class")
            for e in ifc_ir["elements"]
        }
        assert {"IfcWall", "IfcSlab"}.issubset(ifc_classes), (
            f"Expected IfcWall + IfcSlab from IFC4 import: classes={ifc_classes}, elements={ifc_ir['elements']}"
        )
        wall_el = next(
            e for e in ifc_ir["elements"]
            if (e.get("extensions") or {}).get("ifc", {}).get("class") == "IfcWall"
        )
        slab_el = next(
            e for e in ifc_ir["elements"]
            if (e.get("extensions") or {}).get("ifc", {}).get("class") == "IfcSlab"
        )
        assert wall_el["kind"] == "direct_shape" and wall_el.get("category") == "OST_Walls", (
            f"Expected IfcWall as direct_shape (OST_Walls): {wall_el}"
        )
        assert slab_el["kind"] == "direct_shape" and slab_el.get("category") == "OST_Floors", (
            f"Expected IfcSlab as direct_shape (OST_Floors): {slab_el}"
        )
        assert wall_el["extensions"]["ifc"]["psets"].get("Pset_WallCommon.FireRating") == "EI60", (
            f"Missing Pset prop in extensions.ifc: {wall_el}"
        )
        assert "EI60" in wall_el["parameters"].get("Comments", ""), f"Missing EI60 in Comments: {wall_el['parameters']}"
        resp7 = apply_and_verify_idempotent(ifc_ir, target, doc, "IFC4")
        assert len(resp7.get("warnings") or []) == 0, f"Expected 0 warnings on IFC4 apply, got {resp7.get('warnings')}"
        captured_keys.extend(e["sync_key"] for e in ifc_ir["elements"])

        # Capture a Revit 3D screenshot framing all ARC-31 multi-3D elements
        cap_png = work / "arc31_multi3d_revit.png"
        rc_cap, out_cap, err_cap = run_cmd([
            "bimmux", "--target", target, "--doc", doc, "--json", "capture",
            "--out", str(cap_png), "--view", "iso3d", "--width", "1600",
            "--sync-keys", ",".join(captured_keys),
        ])
        assert rc_cap == 0 and cap_png.exists() and cap_png.stat().st_size > 10000, f"Capture failed: {out_cap} | {err_cap}"
        print(
            f"      PASS: IFC4 synced (OST_Walls DirectShape + EI60 Pset + OST_Floors slab, {resp7['latency_ms']:.1f} ms) "
            f"& captured 3D PNG -> {cap_png} ({cap_png.stat().st_size} bytes)"
        )
        passed += 1

    print(f"\nALL {passed}/{total} MULTI-3D ADAPTER LIVE E2E CHECKS PASSED!")
    return 0


if __name__ == "__main__":
    sys.exit(main())
