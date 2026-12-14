#!/usr/bin/env python3
"""Live roundtrip E2E test: Rhino .3dm -> bimpipe-rhino read -> bimpipe apply -> Revit -> bimpipe pull -> bimpipe-rhino write .3dm."""

from __future__ import annotations

import json
import subprocess
import sys
import tempfile
from pathlib import Path

import jsonschema
import rhino3dm as r

REPO_ROOT = Path(__file__).resolve().parents[1]
SCHEMA_PATH = REPO_ROOT / "schema" / "scene-ir.v0.1.json"


def build_test_3dm(path: Path) -> None:
    model = r.File3dm()
    model.Settings.ModelUnitSystem = r.UnitSystem.Millimeters

    def add_layer(name: str) -> int:
        l = r.Layer()
        l.Name = name
        model.Layers.Add(l)
        return list(model.Layers)[-1].Index

    lyr_grids = add_layer("GRIDS")
    lyr_walls = add_layer("WALLS_EXT")
    lyr_slabs = add_layer("SLABS_L02")
    lyr_cols = add_layer("COLUMNS")
    lyr_brep = add_layer("MASSING_BREP")
    lyr_mesh = add_layer("MASSING_MESH")

    def attrs(layer_idx: int, name: str, user_text: dict[str, str] | None = None) -> r.ObjectAttributes:
        a = r.ObjectAttributes()
        a.LayerIndex = layer_idx
        a.Name = name
        for k, v in (user_text or {}).items():
            a.SetUserString(k, v)
        return a

    # 2 Grids
    model.Objects.AddCurve(r.LineCurve(r.Point3d(0, -2000, 0), r.Point3d(0, 12000, 0)), attrs(lyr_grids, "R-A"))
    model.Objects.AddCurve(r.LineCurve(r.Point3d(-2000, 0, 0), r.Point3d(14000, 0, 0)), attrs(lyr_grids, "R-1"))

    # 3 Straight Walls + 1 Curved Arc Wall (in mm, Z=0)
    wall_ut = {"bimpipe_level": "L01", "bimpipe_top_level": "L02", "bimpipe_param:Comments": "Synced from Rhino .3dm"}
    model.Objects.AddCurve(r.LineCurve(r.Point3d(20000, 0, 0), r.Point3d(30000, 0, 0)), attrs(lyr_walls, "RW-South", wall_ut))
    model.Objects.AddCurve(r.LineCurve(r.Point3d(30000, 0, 0), r.Point3d(30000, 8000, 0)), attrs(lyr_walls, "RW-East", wall_ut))
    model.Objects.AddCurve(r.LineCurve(r.Point3d(30000, 8000, 0), r.Point3d(20000, 8000, 0)), attrs(lyr_walls, "RW-North", wall_ut))
    arc = r.Arc(r.Point3d(20000, 8000, 0), r.Point3d(18500, 4000, 0), r.Point3d(20000, 0, 0))
    model.Objects.AddCurve(r.ArcCurve(arc), attrs(lyr_walls, "RW-WestArc", wall_ut))

    # Floor outer boundary + nested inner shaft opening at Z=3600 (auto-paired by bimpipe-rhino!)
    outer_pts = [
        r.Point3d(20000, 0, 3600),
        r.Point3d(30000, 0, 3600),
        r.Point3d(30000, 8000, 3600),
        r.Point3d(20000, 8000, 3600),
        r.Point3d(20000, 0, 3600),
    ]
    inner_pts = [
        r.Point3d(23500, 2500, 3600),
        r.Point3d(23500, 5500, 3600),
        r.Point3d(26500, 5500, 3600),
        r.Point3d(26500, 2500, 3600),
        r.Point3d(23500, 2500, 3600),
    ]
    model.Objects.AddCurve(r.PolylineCurve(outer_pts), attrs(lyr_slabs, "RSlab-L02", {"bimpipe_level": "L02"}))
    model.Objects.AddCurve(r.PolylineCurve(inner_pts), attrs(lyr_slabs, "RSlab-L02-Shaft", {"bimpipe_level": "L02"}))

    # 2 Columns
    model.Objects.AddPoint(r.Point3d(25000, 4000, 0), attrs(lyr_cols, "RCol-1", {"bimpipe_level": "L01", "bimpipe_top_level": "L02"}))

    # Real 3D NURBS Brep solid (for native Revit ShapeImporter .3dm!)
    box_brep = r.Brep.CreateFromBox(r.BoundingBox(r.Point3d(21000, -4500, 0), r.Point3d(25000, -1500, 2800)))
    model.Objects.AddBrep(box_brep, attrs(lyr_brep, "Pavilion-Solid-Brep", {"bimpipe_category": "OST_GenericModel"}))

    # 3D Mesh canopy
    mesh = r.Mesh()
    mesh.Vertices.Add(26000, -4000, 3000)
    mesh.Vertices.Add(30000, -4000, 3000)
    mesh.Vertices.Add(30000, -1000, 3600)
    mesh.Vertices.Add(26000, -1000, 3600)
    mesh.Faces.AddFace(0, 1, 2)
    mesh.Faces.AddFace(0, 2, 3)
    model.Objects.AddMesh(mesh, attrs(lyr_mesh, "Pavilion-Canopy-Mesh", {"bimpipe_category": "OST_GenericModel"}))

    assert model.Write(str(path), 7), f"Failed writing {path}"


def run(cmd: list[str], stdin_bytes: bytes | None = None) -> subprocess.CompletedProcess[bytes]:
    proc = subprocess.run(cmd, input=stdin_bytes, capture_output=True, check=False)
    if proc.returncode != 0:
        raise AssertionError(
            f"Command failed (rc={proc.returncode}): {cmd}\n"
            f"STDOUT: {proc.stdout.decode('utf-8', errors='replace')}\n"
            f"STDERR: {proc.stderr.decode('utf-8', errors='replace')}"
        )
    return proc


def main() -> int:
    target = sys.argv[1] if len(sys.argv) > 1 else "2024"
    work_dir = Path(tempfile.mkdtemp(prefix="bimpipe_rhino_e2e_"))
    src_3dm = work_dir / "tower_concept.3dm"
    map_yaml = work_dir / "mapping.yaml"
    pulled_3dm = work_dir / "pulled_context.3dm"

    # 1. Generate mapping.yaml directly from live Revit catalog
    run(["bimpipe-rhino.cmd", "init-map", "--target", target, "--out", str(map_yaml)])
    assert map_yaml.exists() and map_yaml.stat().st_size > 100
    print(f"[1/6] init-map from live Revit {target} catalog OK -> {map_yaml.name}")

    # 2. Build realistic multi-layer Rhino .3dm (incl. Arc wall, floor+opening, Brep solid, Mesh)
    build_test_3dm(src_3dm)
    print(f"[2/6] built test Rhino .3dm ({src_3dm.stat().st_size} bytes)")

    # 3. Headless bimpipe-rhino read -> validate Draft 2020-12 JSON Schema
    read_proc = run(["bimpipe-rhino.cmd", "read", str(src_3dm), "--map", str(map_yaml), "--source-id", "rhino:e2e-test"])
    ir_bytes = read_proc.stdout
    ir_doc = json.loads(ir_bytes.decode("utf-8"))

    schema = json.loads(SCHEMA_PATH.read_text(encoding="utf-8"))
    errs = list(jsonschema.Draft202012Validator(schema).iter_errors(ir_doc))
    assert not errs, f"Schema errors in bimpipe-rhino read output: {errs}"

    slabs = [e for e in ir_doc["elements"] if e["kind"] == "floor"]
    assert len(slabs) == 1 and len(slabs[0].get("openings", [])) == 1, f"Expected 1 floor with 1 auto-paired opening, got: {slabs}"
    arc_walls = [e for e in ir_doc["elements"] if e["kind"] == "wall" and e["curve"]["type"] == "arc"]
    assert len(arc_walls) == 1, "Expected curved ArcCurve wall"
    brep_ds = [e for e in ir_doc["elements"] if e["kind"] == "direct_shape" and "geometry_ref" in e]
    assert len(brep_ds) == 1 and Path(brep_ds[0]["geometry_ref"]["path"]).exists(), "Expected out-of-band .3dm blob for Brep"
    print(
        f"[3/6] headless bimpipe-rhino read OK: {len(ir_doc['elements'])} IR elements, "
        f"0 schema errors, arc_wall=1, floor_openings=1, brep_blob=1"
    )

    # 4. Pipe IR -> bimpipe apply (native BIM + Revit ShapeImporter .3dm Brep!)
    apply1 = json.loads(
        run(["bimpipe", "--target", target, "apply", "-", "--fallback-types", "--prune", "--json"], stdin_bytes=ir_bytes)
        .stdout.decode("utf-8")
    )
    s1 = apply1["result"]["summary"]
    assert s1["failed"] == 0, f"Apply had failures: {apply1}"
    brep_res = next(r_item for r_item in apply1["result"]["results"] if r_item["sync_key"] == brep_ds[0]["sync_key"])
    assert brep_res["used_mesh_fallback"] is False, f"Expected native Revit ShapeImporter (.3dm), not mesh fallback: {brep_res}"
    print(
        f"[4/6] bimpipe apply from .3dm OK ({apply1['latency_ms']} ms): +{s1['created']} created, ~{s1['updated']} updated, "
        f"!{s1['failed']} failed | Brep ShapeImporter native solid ElementId={brep_res['element_id']} (mesh_fallback=False!)"
    )

    # 5. Idempotency check on second pass of same .3dm
    apply2 = json.loads(
        run(["bimpipe", "--target", target, "apply", "-", "--fallback-types", "--prune", "--json"], stdin_bytes=ir_bytes)
        .stdout.decode("utf-8")
    )
    s2 = apply2["result"]["summary"]
    assert s2["created"] == 0 and s2["updated"] == 0 and s2["deleted"] == 0 and s2["failed"] == 0, f"Not idempotent: {s2}"
    print(f"[5/6] idempotent .3dm re-apply OK ({apply2['latency_ms']} ms): 0 changes, {s2['skipped']} skipped!")

    # 6. Reverse pipe: Revit -> bimpipe pull -> bimpipe-rhino write context.3dm -> verify with rhino3dm
    pull_bytes = run(["bimpipe", "--target", target, "pull", "--tracked-only"]).stdout
    run(["bimpipe-rhino.cmd", "write", str(pulled_3dm), "-"], stdin_bytes=pull_bytes)
    assert pulled_3dm.exists() and pulled_3dm.stat().st_size > 500

    check_doc = r.File3dm.Read(str(pulled_3dm))
    assert check_doc is not None
    assert str(check_doc.Settings.ModelUnitSystem) == "UnitSystem.Millimeters"
    layer_paths = {l.FullPath for l in check_doc.Layers}
    for req_layer in ("BIMPIPE::Walls", "BIMPIPE::Floors", "BIMPIPE::DirectShapes", "BIMPIPE::Grids"):
        assert req_layer in layer_paths, f"Missing layer {req_layer} in {layer_paths}"

    objs = list(check_doc.Objects)
    assert len(objs) >= 10
    ut_ok = sum(1 for o in objs if o.Attributes.GetUserString("bimpipe_sync_key") and o.Attributes.GetUserString("revit_unique_id"))
    assert ut_ok == len(objs), f"Only {ut_ok}/{len(objs)} objects had sync_key + revit_unique_id UserText"
    print(
        f"[6/6] reverse pipe Revit -> bimpipe pull | bimpipe-rhino write OK: "
        f"{len(objs)} Rhino objects across {len(layer_paths)} layers, 100% UserText metadata verified -> {pulled_3dm}"
    )

    print("\nALL 6 LIVE RHINO .3DM <-> REVIT ROUNDTRIP CHECKS PASSED!")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
