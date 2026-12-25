#!/usr/bin/env python3
"""Full 5-stage live UNIX pipeline test:
Rhino .3dm -> bimmux-rhino read | bimmux-struct | bimmux-insolation | bimmux-agr --ids ... | bimmux apply --colors -> Revit 2024.
"""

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


def build_analysis_3dm(path: Path) -> None:
    model = r.File3dm()
    model.Settings.ModelUnitSystem = r.UnitSystem.Millimeters

    def add_layer(name: str) -> int:
        l = r.Layer()
        l.Name = name
        model.Layers.Add(l)
        return list(model.Layers)[-1].Index

    lyr_walls = add_layer("WALLS_EXT")
    lyr_cols = add_layer("COLUMNS")
    lyr_beams = add_layer("BEAMS")
    lyr_neighbor = add_layer("MASSING_NEIGHBOR")

    def attrs(layer_idx: int, name: str, ut: dict[str, str] | None = None) -> r.ObjectAttributes:
        a = r.ObjectAttributes()
        a.LayerIndex = layer_idx
        a.Name = name
        for k, v in (ut or {}).items():
            a.SetUserString(k, v)
        return a

    # 4-wall building envelope at X=[40..50m], Y=[0..8m], Z=[0..3.6m]
    w_ut = {"bimmux_level": "L01", "bimmux_top_level": "L02"}
    model.Objects.AddCurve(r.LineCurve(r.Point3d(40000, 0, 0), r.Point3d(50000, 0, 0)), attrs(lyr_walls, "Facade-South", w_ut))
    model.Objects.AddCurve(r.LineCurve(r.Point3d(50000, 0, 0), r.Point3d(50000, 8000, 0)), attrs(lyr_walls, "Facade-East-Shaded", w_ut))
    model.Objects.AddCurve(r.LineCurve(r.Point3d(50000, 8000, 0), r.Point3d(40000, 8000, 0)), attrs(lyr_walls, "Facade-North", w_ut))
    model.Objects.AddCurve(r.LineCurve(r.Point3d(40000, 8000, 0), r.Point3d(40000, 0, 0)), attrs(lyr_walls, "Facade-West", w_ut))

    # 25m tall neighboring tower blocking morning sun on East facade (at X=[52.5..62m], Y=[-5..13m], Z=[0..25m])
    # Build box mesh directly so trimesh ray-caster gets exact 12 triangles
    nb = r.Mesh()
    xs, ys, zs = (52500, 62000), (-5000, 13000), (0, 25000)
    for z in zs:
        for y in ys:
            for x in xs:
                nb.Vertices.Add(x, y, z)
    # 6 box faces (quads)
    nb.Faces.AddFace(0, 1, 3, 2)  # bottom
    nb.Faces.AddFace(4, 6, 7, 5)  # top
    nb.Faces.AddFace(0, 4, 5, 1)  # south
    nb.Faces.AddFace(2, 3, 7, 6)  # north
    nb.Faces.AddFace(0, 2, 6, 4)  # west (facing our East facade!)
    nb.Faces.AddFace(1, 5, 7, 3)  # east
    model.Objects.AddMesh(nb, attrs(lyr_neighbor, "Neighbor-Tower-25m", {"bimmux_category": "OST_Mass"}))

    # Structural frame: 2 columns + 1 short 4m supported beam (OK) + 1 long 6m cantilever beam (FAIL)
    col_ut = {"bimmux_level": "L01", "bimmux_top_level": "L02"}
    model.Objects.AddPoint(r.Point3d(40000, -6000, 0), attrs(lyr_cols, "Col-A", col_ut))
    model.Objects.AddPoint(r.Point3d(44000, -6000, 0), attrs(lyr_cols, "Col-B", col_ut))
    model.Objects.AddCurve(
        r.LineCurve(r.Point3d(40000, -6000, 3600), r.Point3d(44000, -6000, 3600)),
        attrs(lyr_beams, "Beam-Span-4m", {"bimmux_level": "L02", "bimmux_type": "IPE400"}),
    )
    model.Objects.AddCurve(
        r.LineCurve(r.Point3d(44000, -6000, 3600), r.Point3d(50000, -6000, 3600)),
        attrs(lyr_beams, "Beam-Cantilever-6m", {"bimmux_level": "L02", "bimmux_type": "IPE300"}),
    )

    assert model.Write(str(path), 7)


def run_stage(cmd: list[str], stdin_bytes: bytes | None = None, expect_rc: tuple[int, ...] = (0,)) -> subprocess.CompletedProcess[bytes]:
    proc = subprocess.run(cmd, input=stdin_bytes, capture_output=True, check=False)
    if proc.returncode not in expect_rc:
        raise AssertionError(
            f"Stage failed (rc={proc.returncode}, expected {expect_rc}): {cmd}\n"
            f"STDOUT: {proc.stdout.decode('utf-8', errors='replace')[:800]}\n"
            f"STDERR: {proc.stderr.decode('utf-8', errors='replace')}"
        )
    return proc


def main() -> int:
    target = sys.argv[1] if len(sys.argv) > 1 else "2024"
    work_dir = Path(tempfile.mkdtemp(prefix="bimmux_unix_pipe_"))
    src_3dm = work_dir / "site_concept.3dm"
    map_yaml = work_dir / "mapping.yaml"

    build_analysis_3dm(src_3dm)
    run_stage(["bimmux-rhino.cmd", "init-map", "--target", target, "--out", str(map_yaml)])

    # Stage 1: Rhino .3dm -> IR
    s1 = run_stage(["bimmux-rhino.cmd", "read", str(src_3dm), "--map", str(map_yaml), "--source-id", "unix-pipe:e2e"])
    print(f"[1/5] bimmux-rhino read OK ({len(s1.stdout)} bytes)")

    # Stage 2: OpenSeesPy 3D FEA (also test --fail-on fail returns exit 2!)
    s2 = run_stage(["bimmux-struct.cmd", "-", "--fail-on", "fail"], stdin_bytes=s1.stdout, expect_rc=(2,))
    print(f"[2/5] bimmux-struct (OpenSeesPy FEA, rc=2 on cantilever fail): {s2.stderr.decode('utf-8', errors='replace').strip()}")

    # Stage 3: 3D solar ray-casting insolation (Moscow 55.75 N, March 22, --eval-walls)
    s3 = run_stage(
        ["bimmux-insolation.cmd", "-", "--lat", "55.7558", "--date", "03-22", "--eval-walls", "--fail-on", "fail"],
        stdin_bytes=s2.stdout,
        expect_rc=(2,),
    )
    print(f"[3/5] bimmux-insolation (3D trimesh rays, rc=2 on shaded/north fail): {s3.stderr.decode('utf-8', errors='replace').strip()}")

    # Stage 4: AGR IDS check with constant --set defaults
    ids_path = work_dir / "stage4.ids"
    ids_path.write_text(
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<ids xmlns="http://standards.buildingsmart.org/IDS">\n'
        '  <info><title>Pipeline Smoke IDS</title></info>\n'
        '  <specifications>\n'
        '    <specification name="Walls stage" ifcVersion="IFC4">\n'
        '      <applicability minOccurs="1" maxOccurs="unbounded">\n'
        '        <entity><name><simpleValue>IFCWALL</simpleValue></name></entity>\n'
        '      </applicability>\n'
        '      <requirements>\n'
        '        <property dataType="IFCREAL" cardinality="required">\n'
        '          <propertySet><simpleValue>RusSet_Location</simpleValue></propertySet>\n'
        '          <baseName><simpleValue>RUS_Stage</simpleValue></baseName>\n'
        '        </property>\n'
        '      </requirements>\n'
        '    </specification>\n'
        '  </specifications>\n'
        '</ids>\n',
        encoding="utf-8",
    )
    s4 = run_stage(
        ["bimmux-agr.cmd", "-", "--ids", str(ids_path), "--set", "RUS_Stage=1", "--fail-on", "fail"],
        stdin_bytes=s3.stdout,
    )
    print(f"[4/5] bimmux-agr --ids OK: {s4.stderr.decode('utf-8', errors='replace').strip()}")

    # Validate full enriched IR against Scene/BIM IR v0.1 JSON Schema
    ir_doc = json.loads(s4.stdout.decode("utf-8"))
    schema = json.loads(SCHEMA_PATH.read_text(encoding="utf-8"))
    errs = list(jsonschema.Draft202012Validator(schema).iter_errors(ir_doc))
    assert not errs, f"Enriched IR failed JSON Schema: {errs}"

    # Verify real engineering & physics results in annotations[]
    by_name = {e.get("name", ""): e for e in ir_doc["elements"]}
    beam_ok = by_name["Beam-Span-4m"]
    beam_fail = by_name["Beam-Cantilever-6m"]
    st_ok = next(a for a in beam_ok["annotations"] if a["domain"] == "structural")
    st_fail = next(a for a in beam_fail["annotations"] if a["domain"] == "structural")
    assert st_ok["status"] == "ok", f"Expected 4m span beam OK, got {st_ok}"
    assert st_fail["status"] == "fail", f"Expected 6m IPE300 cantilever FAIL, got {st_fail}"

    sun_south = next(a for a in by_name["Facade-South"]["annotations"] if a["domain"] == "insolation")
    sun_north = next(a for a in by_name["Facade-North"]["annotations"] if a["domain"] == "insolation")
    sun_east = next(a for a in by_name["Facade-East-Shaded"]["annotations"] if a["domain"] == "insolation")
    sun_west = next(a for a in by_name["Facade-West"]["annotations"] if a["domain"] == "insolation")
    assert sun_south["status"] == "ok" and sun_south["metrics"]["continuous_hours"] >= 6.0, f"South should be sunlit: {sun_south}"
    assert sun_north["status"] == "fail" and sun_north["metrics"]["continuous_hours"] == 0.0, f"North should fail: {sun_north}"
    assert sun_east["metrics"]["total_sunlit_hours"] < sun_west["metrics"]["total_sunlit_hours"], (
        f"25m East neighbor tower must shade East wall ({sun_east['metrics']['total_sunlit_hours']}h) vs West ({sun_west['metrics']['total_sunlit_hours']}h)"
    )

    print(
        f"      Verified physics: Beam-4m={st_ok['status']} (u={st_ok['metrics']['max_deflection_mm']}mm), "
        f"Cantilever-6m={st_fail['status']} (u={st_fail['metrics']['max_deflection_mm']}mm, util={st_fail['metrics']['utilization']}); "
        f"Sun South={sun_south['metrics']['continuous_hours']}h, West={sun_west['metrics']['continuous_hours']}h, "
        f"East(shaded)={sun_east['metrics']['continuous_hours']}h, North={sun_north['metrics']['continuous_hours']}h"
    )

    # Stage 5: Apply enriched IR into live Revit 2024 with --colors & verify Comments written back!
    apply_proc = run_stage(
        ["bimmux", "--target", target, "apply", "-", "--fallback-types", "--colors", "--prune", "--json"],
        stdin_bytes=s4.stdout,
    )
    apply_res = json.loads(apply_proc.stdout.decode("utf-8"))
    summary = apply_res["result"]["summary"]
    assert summary["failed"] == 0, f"Apply had failures: {apply_res}"

    pulled = json.loads(run_stage(["bimmux", "--target", target, "pull", "--tracked-only"]).stdout.decode("utf-8"))
    cant_pulled = next(
        (e for e in pulled["elements"] if e["sync_key"] == beam_fail["sync_key"]),
        None,
    )
    south_pulled = next(
        (e for e in pulled["elements"] if e["sync_key"] == by_name["Facade-South"]["sync_key"]),
        None,
    )
    assert cant_pulled is not None and "FEA FAIL" in cant_pulled.get("parameters", {}).get("Comments", ""), f"FEA Comments missing in Revit: {cant_pulled}"
    assert south_pulled is not None and "SUN OK" in south_pulled.get("parameters", {}).get("Comments", ""), f"SUN Comments missing in Revit: {south_pulled}"

    print(
        f"[5/5] bimmux apply --colors + Revit pull verified ({apply_res['latency_ms']} ms): "
        f"+{summary['created']} created, !{summary['failed']} failed | "
        f"Revit Beam Comments='{cant_pulled['parameters']['Comments']}' | "
        f"Revit South Wall Comments='{south_pulled['parameters']['Comments']}'"
    )
    print("\nALL 5 STAGES OF LIVE UNIX PIPELINE PASSED!")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
