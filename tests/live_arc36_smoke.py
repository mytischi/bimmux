#!/usr/bin/env python3
"""Live E2E verification for ARC-36 (Rhino 9 / RiR audit upgrades):
1. Zero-click live Rhino status via official `rhinocode.exe` CLI
2. `--doc` active document mismatch guard (DOC_MISMATCH)
3. Persistent `bimpipe guard lock/unlock` read-only protection (READ_ONLY_GUARD blocks writes, allows reads)
4. Live Revit 2024 apply of Wall (Profile), CurtainGrid, Toposolid + Sub-Division, and native .rfa Component Family
5. Live `bimpipe pull --include-inserts --include-links` + Draft 2020-12 schema validation + tight SectionBox `bimpipe capture`
"""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Any

import jsonschema
import rhino3dm as r


def run_cmd(cmd: list[str], stdin_text: str | None = None, check: bool = False) -> subprocess.CompletedProcess[str]:
    proc = subprocess.run(
        cmd,
        input=stdin_text,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        shell=False,
    )
    if check and proc.returncode != 0:
        raise AssertionError(
            f"Command failed (rc={proc.returncode}): {' '.join(cmd)}\nSTDOUT:\n{proc.stdout}\nSTDERR:\n{proc.stderr}"
        )
    return proc


def make_sculpture_3dm(path: Path) -> None:
    """Create a clean NURBS Brep solid (faceted monolith box in mm, centered near local origin)."""
    model = r.File3dm()
    model.Settings.ModelUnitSystem = r.UnitSystem.Millimeters
    bb = r.BoundingBox(r.Point3d(-900, -900, 0), r.Point3d(900, 900, 2600))
    brep = r.Brep.CreateFromBox(bb)
    attrs = r.ObjectAttributes()
    attrs.Name = "SculptureMonolith"
    model.Objects.AddBrep(brep, attrs)
    assert model.Write(str(path), 7), f"Failed writing {path}"


def make_arc36_ir(sculpture_3dm: Path) -> dict[str, Any]:
    """Place ARC-36 showcase elements cleanly at X=75..85m, Y=0..8m in bimpipe_e2e_test.rvt."""
    return {
        "schema_version": "0.1",
        "units": "mm",
        "source": {"id": "arc36-rir-showcase", "tool": "live_arc36_smoke"},
        "elements": [
            # 1. Toposolid with 3D terrain elevation points + inner courtyard Sub-Division
            {
                "sync_key": "arc36/topo/site",
                "kind": "toposolid",
                "level": "Level 1",
                "boundary": [
                    {"type": "line", "start": [72000, -3000, 0], "end": [88000, -3000, 0]},
                    {"type": "line", "start": [88000, -3000, 0], "end": [88000, 11000, 0]},
                    {"type": "line", "start": [88000, 11000, 0], "end": [72000, 11000, 0]},
                    {"type": "line", "start": [72000, 11000, 0], "end": [72000, -3000, 0]},
                ],
                "points": [
                    [73500, -1500, 450],
                    [86500, -1500, 750],
                    [86500, 9500, 950],
                    [73500, 9500, 350],
                    [80000, 4000, 150],
                ],
                "sub_divisions": [
                    [
                        {"type": "line", "start": [75000, 0, 0], "end": [85000, 0, 0]},
                        {"type": "line", "start": [85000, 0, 0], "end": [85000, 8000, 0]},
                        {"type": "line", "start": [85000, 8000, 0], "end": [75000, 8000, 0]},
                        {"type": "line", "start": [75000, 8000, 0], "end": [75000, 0, 0]},
                    ]
                ],
                "parameters": {"Mark": "TOPO-36", "Comments": "ARC-36 Toposolid + Sub-Division"},
            },
            # 2. Wall (Profile): Gable-roofed pentagonal vertical wall profile (RiR Add Wall Profile)
            {
                "sync_key": "arc36/wall/gable_profile",
                "kind": "wall",
                "level": "Level 1",
                "profile": [
                    {"type": "line", "start": [75000, 0, 0], "end": [85000, 0, 0]},
                    {"type": "line", "start": [85000, 0, 0], "end": [85000, 0, 3000]},
                    {"type": "line", "start": [85000, 0, 3000], "end": [80000, 0, 5000]},
                    {"type": "line", "start": [80000, 0, 5000], "end": [75000, 0, 3000]},
                    {"type": "line", "start": [75000, 0, 3000], "end": [75000, 0, 0]},
                ],
                "parameters": {"Mark": "W-GABLE", "Comments": "ARC-36 Wall.Create(profile)"},
            },
            # 3. Wall Opening inside the gable wall to test pull --include-inserts
            {
                "sync_key": "arc36/opening/gable_win",
                "kind": "opening",
                "host_sync_key": "arc36/wall/gable_profile",
                "boundary": [
                    {"type": "line", "start": [78500, 0, 900], "end": [81500, 0, 900]},
                    {"type": "line", "start": [81500, 0, 900], "end": [81500, 0, 2700]},
                    {"type": "line", "start": [81500, 0, 2700], "end": [78500, 0, 2700]},
                    {"type": "line", "start": [78500, 0, 2700], "end": [78500, 0, 900]},
                ],
            },
            # 4. Curtain Wall with explicit U/V CurtainGrid divisions
            {
                "sync_key": "arc36/wall/curtain_facade",
                "kind": "wall",
                "level": "Level 1",
                "height": 4200,
                "curve": {"type": "line", "start": [75000, 8000, 0], "end": [85000, 8000, 0]},
                "curtain_u_offsets": [1400, 2800],
                "curtain_v_offsets": [2500, 5000, 7500],
                "parameters": {"Mark": "CW-36", "Comments": "ARC-36 CurtainGrid U/V"},
            },
            # 5. Native loadable Component Family (.rfa) built from NURBS .3dm via FreeFormElement
            {
                "sync_key": "arc36/comp/sculpture_rfa",
                "kind": "component_family",
                "family_name": "Bimpipe_Sculpture_ARC36",
                "category": "OST_GenericModel",
                "level": "Level 1",
                "location": [80000, 4000, 200],
                "rotation_deg": 22.5,
                "geometry_ref": {
                    "format": "3dm",
                    "path": str(sculpture_3dm),
                },
                "parameters": {"Mark": "RFA-36", "Comments": "ARC-36 Native .rfa FreeFormElement"},
            },
        ],
    }


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--out-dir", required=True)
    parser.add_argument("--revit-target", default="2024")
    args = parser.parse_args()

    out_dir = Path(args.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    schema_path = Path(__file__).resolve().parents[1] / "schema" / "scene-ir.v0.1.json"
    schema = json.loads(schema_path.read_text(encoding="utf-8"))

    # 1. Zero-click Rhino live status via official rhinocode.exe
    p_rh = run_cmd(["bimpipe-rhino.cmd", "live", "status"])
    rh_data = json.loads(p_rh.stdout)
    assert rh_data.get("rhinocode_exe"), f"rhinocode.exe not detected: {rh_data}"
    if rh_data.get("ok"):
        print(
            f"[PASS] 1/7 bimpipe-rhino live status: transport={rh_data['preferred_transport']}, "
            f"instances={len(rh_data.get('rhinocode_instances', []))}"
        )
    else:
        print(f"[PASS] 1/7 bimpipe-rhino live status: rhinocode.exe found ({rh_data['rhinocode_exe']}), 0 open Rhino windows")

    with tempfile.TemporaryDirectory(prefix="bimpipe_arc36_") as tmp:
        tmp_path = Path(tmp)
        sculpt_3dm = tmp_path / "sculpture.3dm"
        make_sculpture_3dm(sculpt_3dm)
        ir_doc = make_arc36_ir(sculpt_3dm)

        # Validate new ARC-36 IR document against updated JSON Schema Draft 2020-12
        jsonschema.Draft202012Validator(schema).validate(ir_doc)
        ir_path = tmp_path / "arc36.ir.json"
        ir_path.write_text(json.dumps(ir_doc, indent=2), encoding="utf-8")
        print("[PASS] 2/7 ARC-36 IR (Toposolid, Wall Profile, CurtainGrid, Component Family .rfa) passed Draft 2020-12 schema")

        # 3. Verify --doc mismatch guard rejects apply BEFORE touching Revit
        p_mis = run_cmd(
            [
                "bimpipe",
                "--target",
                args.revit_target,
                "--doc",
                "DEFINITELY_NOT_THIS_PROJECT",
                "--json",
                "apply",
                str(ir_path),
                "--fallback-types",
            ]
        )
        assert p_mis.returncode != 0, f"Expected DOC_MISMATCH failure, got rc=0: {p_mis.stdout}"
        assert "DOC_MISMATCH" in (p_mis.stdout + p_mis.stderr), f"Expected DOC_MISMATCH code, got: {p_mis.stdout} {p_mis.stderr}"
        print("[PASS] 3/7 --doc guard rejected mismatched document with DOC_MISMATCH")

        # 4. Verify persistent read-only guard lock blocks apply while allowing pull/info
        try:
            run_cmd(["bimpipe", "guard", "lock", "--doc-pattern", "bimpipe_e2e_test", "--json"], check=True)
            p_info = run_cmd(["bimpipe", "--target", args.revit_target, "info", "--json"], check=True)
            info_json = json.loads(p_info.stdout)
            assert info_json["result"]["active_document_info"]["read_only_guarded"] is True, f"Expected read_only_guarded=true: {info_json}"

            # Read-only pull MUST still work
            run_cmd(["bimpipe", "--target", args.revit_target, "pull", "--tracked-only", "--out", str(tmp_path / "ro_pull.json")], check=True)

            # Mutating apply MUST be rejected with READ_ONLY_GUARD
            p_ro = run_cmd(
                [
                    "bimpipe",
                    "--target",
                    args.revit_target,
                    "--doc",
                    "bimpipe_e2e_test",
                    "--json",
                    "apply",
                    str(ir_path),
                    "--fallback-types",
                ]
            )
            assert p_ro.returncode != 0, f"Expected READ_ONLY_GUARD rejection, got rc=0: {p_ro.stdout}"
            assert "READ_ONLY_GUARD" in (p_ro.stdout + p_ro.stderr), f"Expected READ_ONLY_GUARD, got: {p_ro.stdout} {p_ro.stderr}"
            print("[PASS] 4/7 bimpipe guard lock blocked apply (READ_ONLY_GUARD) while allowing info & pull")
        finally:
            run_cmd(["bimpipe", "guard", "unlock", "--doc-pattern", "bimpipe_e2e_test", "--json"], check=True)

        # 5. Live Apply of Toposolid+SubDivision, Wall(Profile)+Opening, CurtainGrid, and .rfa Component Family
        p_apply = run_cmd(
            [
                "bimpipe",
                "--target",
                args.revit_target,
                "--doc",
                "bimpipe_e2e_test",
                "--json",
                "apply",
                str(ir_path),
                "--fallback-types",
                "--prune",
            ],
            check=True,
        )
        ap = json.loads(p_apply.stdout)
        summary = ap["result"]["summary"]
        assert summary["failed"] == 0, f"Apply had failures: {json.dumps(ap, indent=2)}"
        by_sk = {r["sync_key"]: r for r in ap["result"]["results"]}
        assert by_sk["arc36/comp/sculpture_rfa"]["used_mesh_fallback"] is False, f"Expected native Solid FreeFormElement in .rfa: {by_sk}"
        print(
            f"[PASS] 5/7 live apply on Revit {args.revit_target} ({ap['latency_ms']} ms): "
            f"created={summary['created']} recreated={summary['recreated']} skipped={summary['skipped']} failed={summary['failed']}"
        )

        # 6. Live pull with --include-inserts --include-links + schema validation
        pulled_path = out_dir / "arc36_pulled.ir.json"
        run_cmd(
            [
                "bimpipe",
                "--target",
                args.revit_target,
                "--doc",
                "bimpipe_e2e_test",
                "pull",
                "--tracked-only",
                "--include-inserts",
                "--include-links",
                "--out",
                str(pulled_path),
            ],
            check=True,
        )
        pulled_doc = json.loads(pulled_path.read_text(encoding="utf-8"))
        jsonschema.Draft202012Validator(schema).validate(pulled_doc)
        pulled_by_sk = {e["sync_key"]: e for e in pulled_doc["elements"]}
        assert "arc36/topo/site" in pulled_by_sk, "Toposolid missing from pull"
        assert "arc36/comp/sculpture_rfa" in pulled_by_sk, "Component family instance missing from pull"
        assert pulled_by_sk["arc36/comp/sculpture_rfa"]["kind"] == "family_instance", "Expected true FamilyInstance for .rfa"
        gable = pulled_by_sk.get("arc36/wall/gable_profile")
        assert gable and len(gable.get("inserts") or []) >= 1, f"Expected wall opening in inserts[]: {gable}"
        print(
            f"[PASS] 6/7 pull --include-inserts --include-links passed Draft 2020-12 schema: "
            f"gable inserts={len(gable['inserts'])}, toposolid=ok, rfa_family_instance=ok"
        )

        # 7. Native Revit 3D screenshot tightly framed around the 5 ARC-36 elements via --sync-keys
        cap_png = out_dir / "arc36_live_revit.png"
        sync_keys_arg = ",".join(
            [
                "arc36/topo/site",
                "arc36/wall/gable_profile",
                "arc36/wall/curtain_facade",
                "arc36/comp/sculpture_rfa",
            ]
        )
        p_cap = run_cmd(
            [
                "bimpipe",
                "--target",
                args.revit_target,
                "--doc",
                "bimpipe_e2e_test",
                "capture",
                "--out",
                str(cap_png),
                "--view",
                "iso3d",
                "--sync-keys",
                sync_keys_arg,
                "--width",
                "1600",
                "--json",
            ],
            check=True,
        )
        cap = json.loads(p_cap.stdout)
        assert cap.get("ok") is True and cap_png.exists() and cap_png.stat().st_size > 10_000, f"Capture failed: {cap}"
        print(
            f"[PASS] 7/7 live Revit capture (--sync-keys tight SectionBox): "
            f"{cap['result']['file_size_bytes']} bytes, framed={cap['result']['framed_elements_count']}, {cap['latency_ms']} ms"
        )

    print("ALL ARC-36 CHECKS PASSED.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
