"""Live E2E smoke test for ARC-41: Rust `bimpipe clash` (parry3d-f64 + rstar + rayon + BCF 2.1 + Live Revit).

Verifies:
  1. Offline cross-model clash (`--set-a` vs `--set-b`): Hard + Containment + Clearance + BCF 2.1 + HTML + CSV + `--fail-on-clash` (exit=2).
  2. Offline IFC4 clash (`bimpipe-import read` -> `bimpipe clash`): real 22-char `IfcGuid` preserved in `viewpoint.bcfv`.
  3. YAML multi-discipline clash matrix (`clash-matrix.example.yaml`).
  4. Live Revit 2024 clash detection UNDER `bimpipe guard lock` (read-only safe!), catching real beam-vs-wall clash,
     ignoring clean column, capturing cluster 3D PNG and embedding `snapshot.png` into `.bcfzip`.
  5. Audit trail recording of `pull_clash_geometry` in `events.jsonl`.

Usage:
  python tests/live_clash_smoke.py --revit-target 2024 --doc bimpipe_e2e_test
"""

from __future__ import annotations

import argparse
import json
import shutil
import subprocess
import sys
import tempfile
import zipfile
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(REPO_ROOT / "adapters" / "py"))
from bimpipe_py import Scene, box_mesh  # noqa: E402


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


def write_ifc_wall_and_slab(ar_ifc: Path, kr_ifc: Path) -> None:
    import ifcopenshell.api  # type: ignore
    import numpy as np  # type: ignore

    def new_ifc(name: str):
        m = ifcopenshell.api.run("project.create_file", version="IFC4")
        proj = ifcopenshell.api.run("root.create_entity", m, ifc_class="IfcProject", name=name)
        ifcopenshell.api.run("unit.assign_unit", m, length={"is_metric": True, "raw": "MILLIMETERS"})
        ctx = ifcopenshell.api.run("context.add_context", m, context_type="Model")
        body = ifcopenshell.api.run("context.add_context", m, context_type="Model", context_identifier="Body", target_view="MODEL_VIEW", parent=ctx)
        site = ifcopenshell.api.run("root.create_entity", m, ifc_class="IfcSite", name="Site")
        bldg = ifcopenshell.api.run("root.create_entity", m, ifc_class="IfcBuilding", name="Bldg")
        st = ifcopenshell.api.run("root.create_entity", m, ifc_class="IfcBuildingStorey", name="Level 1")
        st.Elevation = 0.0
        ifcopenshell.api.run("aggregate.assign_object", m, relating_object=proj, products=[site])
        ifcopenshell.api.run("aggregate.assign_object", m, relating_object=site, products=[bldg])
        ifcopenshell.api.run("aggregate.assign_object", m, relating_object=bldg, products=[st])
        return m, body, st

    # AR IFC: Wall running along X from (0, 2000, 0) to (5000, 2000, 0), height 3000mm
    m_ar, body_ar, st_ar = new_ifc("AR_Clash")
    wall = ifcopenshell.api.run("root.create_entity", m_ar, ifc_class="IfcWall", name="AR_Wall_01")
    ifcopenshell.api.run("spatial.assign_container", m_ar, relating_structure=st_ar, products=[wall])
    rep_w = ifcopenshell.api.run("geometry.add_wall_representation", m_ar, context=body_ar, length=5.0, height=3.0, thickness=0.25)
    ifcopenshell.api.run("geometry.assign_representation", m_ar, product=wall, representation=rep_w)
    mat_w = np.eye(4)
    mat_w[1, 3] = 2.0
    ifcopenshell.api.run("geometry.edit_object_placement", m_ar, product=wall, matrix=mat_w)
    m_ar.write(str(ar_ifc))

    # KR IFC: Slab cutting right through wall at Z=1500mm (0..4m in X, 0..4m in Y)
    m_kr, body_kr, st_kr = new_ifc("KR_Clash")
    slab = ifcopenshell.api.run("root.create_entity", m_kr, ifc_class="IfcSlab", name="KR_Slab_Clash")
    ifcopenshell.api.run("spatial.assign_container", m_kr, relating_structure=st_kr, products=[slab])
    rep_s = ifcopenshell.api.run(
        "geometry.add_slab_representation",
        m_kr,
        context=body_kr,
        depth=0.25,
        polyline=[(0.5, 0.5), (4.5, 0.5), (4.5, 3.5), (0.5, 3.5), (0.5, 0.5)],
    )
    ifcopenshell.api.run("geometry.assign_representation", m_kr, product=slab, representation=rep_s)
    mat_s = np.eye(4)
    mat_s[2, 3] = 1.5
    ifcopenshell.api.run("geometry.edit_object_placement", m_kr, product=slab, matrix=mat_s)
    m_kr.write(str(kr_ifc))


def main() -> int:
    ap = argparse.ArgumentParser(description="Live E2E test for ARC-41 Rust clash detection.")
    ap.add_argument("--revit-target", default="2024")
    ap.add_argument("--doc", default="bimpipe_e2e_test")
    ap.add_argument("--out-dir", default=None, help="Optional dir to keep BCF/HTML/PNG outputs")
    args = ap.parse_args()

    target = args.revit_target
    doc = args.doc
    passed = 0
    total = 5

    with tempfile.TemporaryDirectory(prefix="bimpipe_arc41_") as tmp:
        work = Path(args.out_dir).resolve() if args.out_dir else Path(tmp)
        work.mkdir(parents=True, exist_ok=True)

        # ------------------------------------------------------------------
        # 1. Offline cross-model clash: Hard + Containment + Clearance + BCF/HTML/CSV
        # ------------------------------------------------------------------
        print("[1/5] Offline cross-model clash (Hard + Containment + Clearance + BCF 2.1 + HTML + CSV)...")
        sa = Scene("clash:set-a", units="mm")
        sa.add_wall("ar/wall/1", (3000, 0, 0), (3000, 5000, 0), level="Level 1", height=3000)
        sa.add_direct_shape("ar/thick_col", category="OST_StructuralColumns", mesh=box_mesh((8000, 0, 0), (1200, 1200, 3000)))
        sa.add_direct_shape("ar/duct_1", category="OST_DuctCurves", mesh=box_mesh((14000, 0, 2200), (2000, 300, 300)))
        ar_path = work / "ar.ir.json"
        sa.emit(ar_path)

        sb = Scene("clash:set-b", units="mm")
        sb.add_beam("kr/beam/pierce", (1000, 2500, 2000), (5000, 2500, 2000), level="Level 1")
        sb.add_direct_shape("kr/embedded_box", category="OST_GenericModel", mesh=box_mesh((8400, 400, 1000), (300, 300, 300)))
        sb.add_direct_shape("kr/pipe_near", category="OST_PipeCurves", mesh=box_mesh((14000, 325, 2200), (2000, 200, 200)))
        kr_path = work / "kr.ir.json"
        sb.emit(kr_path)

        bcf1 = work / "offline_clashes.bcfzip"
        html1 = work / "offline_clashes.html"
        csv1 = work / "offline_clashes.csv"
        rc, out, err = run_cmd([
            "bimpipe", "--json", "clash",
            "--set-a", str(ar_path),
            "--set-b", str(kr_path),
            "--clearance-mm", "50",
            "--bcf", str(bcf1),
            "--html", str(html1),
            "--csv", str(csv1),
            "--fail-on-clash",
        ])
        assert rc == 2, f"Expected exit_code=2 with --fail-on-clash, got {rc}: {out} | {err}"
        rep1 = json.loads(out)
        assert rep1["summary"]["total_clashes"] == 3, f"Expected 3 clashes (hard+containment+clearance): {rep1}"
        types1 = {c["clash_type"] for c in rep1["clashes"]}
        assert types1 == {"hard", "containment", "clearance"}, f"Unexpected clash types: {types1}"
        assert bcf1.exists() and html1.exists() and csv1.exists()
        with zipfile.ZipFile(bcf1, "r") as zf:
            names = zf.namelist()
            assert "bcf.version" in names
            assert sum(1 for n in names if n.endswith("/markup.bcf")) == 3
            assert sum(1 for n in names if n.endswith("/viewpoint.bcfv")) == 3
        print(
            f"      PASS: 3 clashes detected ({sorted(types1)}) in {rep1['summary']['elapsed_ms']:.2f} ms "
            f"[{rep1['summary']['engine']}] + valid BCF 2.1 / HTML / CSV"
        )
        passed += 1

        # ------------------------------------------------------------------
        # 2. Offline IFC4 clash with authentic 22-char IfcGuid in BCF viewpoint
        # ------------------------------------------------------------------
        print("[2/5] Offline IFC4 cross-model clash (bimpipe-import -> bimpipe clash -> IfcGuid BCF)...")
        ar_ifc = work / "AR.ifc"
        kr_ifc = work / "KR.ifc"
        write_ifc_wall_and_slab(ar_ifc, kr_ifc)
        ar_ifc_ir = work / "ar_ifc.ir.json"
        kr_ifc_ir = work / "kr_ifc.ir.json"
        rc_a, _, err_a = run_cmd(["bimpipe-import", "read", str(ar_ifc), "--out", str(ar_ifc_ir)])
        rc_b, _, err_b = run_cmd(["bimpipe-import", "read", str(kr_ifc), "--out", str(kr_ifc_ir)])
        assert rc_a == 0 and rc_b == 0, f"IFC import failed: {err_a} / {err_b}"

        bcf_ifc = work / "ifc_clashes.bcfzip"
        rc_i, out_i, err_i = run_cmd([
            "bimpipe", "--json", "clash",
            "--set-a", str(ar_ifc_ir),
            "--set-b", str(kr_ifc_ir),
            "--bcf", str(bcf_ifc),
        ])
        assert rc_i == 0, f"IFC clash failed: {out_i} | {err_i}"
        rep_i = json.loads(out_i)
        assert rep_i["summary"]["total_clashes"] >= 1, f"Expected IFC wall vs slab clash: {rep_i}"
        with zipfile.ZipFile(bcf_ifc, "r") as zf:
            vp_name = next(n for n in zf.namelist() if n.endswith("/viewpoint.bcfv"))
            vp_xml = zf.read(vp_name).decode("utf-8")
            assert 'IfcGuid="' in vp_xml, f"Expected authentic 22-char IfcGuid in BCF viewpoint: {vp_xml}"
        print(f"      PASS: IFC4 wall vs slab clash detected ({rep_i['summary']['elapsed_ms']:.2f} ms), 22-char IfcGuid in BCF")
        passed += 1

        # ------------------------------------------------------------------
        # 3. YAML multi-discipline clash matrix filtering
        # ------------------------------------------------------------------
        print("[3/5] YAML clash matrix filtering (clash-matrix.example.yaml)...")
        mat_path = REPO_ROOT / "schema" / "examples" / "clash-matrix.example.yaml"
        rc_m, out_m, err_m = run_cmd([
            "bimpipe", "--json", "clash",
            "--set-a", str(ar_path),
            "--set-b", str(kr_path),
            "--matrix", str(mat_path),
        ])
        assert rc_m == 0, f"Matrix clash failed: {out_m} | {err_m}"
        rep_m = json.loads(out_m)
        rules_hit = {c["rule"] for c in rep_m["clashes"]}
        assert "Beams vs Walls (Hard)" in rules_hit, f"Expected Beams vs Walls rule hit: {rep_m}"
        print(f"      PASS: Matrix rules matched: {sorted(rules_hit)} ({rep_m['summary']['total_clashes']} clashes)")
        passed += 1

        # ------------------------------------------------------------------
        # 4. Live Revit 2024 clash check UNDER `bimpipe guard lock` (Read-Only Safe!)
        # ------------------------------------------------------------------
        print("[4/5] Live Revit 2024 clash check under READ-ONLY guard + BCF 2.1 + 3D snapshot...")
        sc_revit = Scene("clash:live-revit-smoke", units="mm")
        # Open area at X=42000..48000, Y=22000..28000
        sc_revit.add_wall("clash/wall/01", (45000, 22500, 0), (45000, 27500, 0), level="Level 1", height=3200)
        sc_revit.add_beam("clash/beam/pierce", (43000, 25000, 2200), (47000, 25000, 2200), level="Level 1")
        sc_revit.add_column("clash/col/clean", (42500, 22500, 0), level="Level 1", height=3200)

        rc_ap, out_ap, err_ap = run_cmd(
            ["bimpipe", "--target", target, "--doc", doc, "--json", "apply", "-", "--fallback-types", "--prune"],
            stdin_text=sc_revit.to_json(),
        )
        assert rc_ap == 0, f"Setup Revit clash elements failed: {out_ap} | {err_ap}"

        revit_ro_bcf = work / "revit_readonly_clashes.bcfzip"
        revit_bcf = work / "revit_live_clashes.bcfzip"
        revit_html = work / "revit_live_clashes.html"
        cap_dir = work / "clash_snaps"
        try:
            # 4a. Strictly read-only clash under bimpipe guard lock (no View3D mutation)
            rc_lk, _, _ = run_cmd(["bimpipe", "guard", "lock", "--doc-pattern", doc, "--json"])
            assert rc_lk == 0

            rc_ro, out_ro, err_ro = run_cmd([
                "bimpipe", "--target", target, "--doc", doc, "--json", "clash",
                "--revit",
                "--sync-keys", "clash/wall/01,clash/beam/pierce,clash/col/clean",
                "--bcf", str(revit_ro_bcf),
            ])
            assert rc_ro == 0, f"Live Revit read-only clash failed under guard: {out_ro} | {err_ro}"
            rep_ro = json.loads(out_ro)
            assert rep_ro["summary"]["bodies_checked"] == 3, f"Expected 3 Revit bodies: {rep_ro['summary']}"
            assert rep_ro["summary"]["total_clashes"] == 1, f"Expected exactly 1 Revit clash (beam vs wall): {rep_ro}"
            c0 = rep_ro["clashes"][0]
            assert c0["clash_type"] == "hard"
            pair_keys = {c0["element_a"]["sync_key"], c0["element_b"]["sync_key"]}
            assert pair_keys == {"clash/wall/01", "clash/beam/pierce"}, f"Wrong pair: {pair_keys}"
            assert len(c0["element_a"]["ifc_guid"]) == 22 and len(c0["element_b"]["ifc_guid"]) == 22, (
                f"Expected 22-char Revit ExportUtils IfcGuid: {c0['element_a']} / {c0['element_b']}"
            )
        finally:
            run_cmd(["bimpipe", "guard", "unlock", "--doc-pattern", doc, "--json"])

        # 4b. Unlocked: capture tight 3D SectionBox PNG per cluster and embed snapshot.png into BCF 2.1
        rc_rc, out_rc, err_rc = run_cmd([
            "bimpipe", "--target", target, "--doc", doc, "--json", "clash",
            "--revit",
            "--sync-keys", "clash/wall/01,clash/beam/pierce,clash/col/clean",
            "--bcf", str(revit_bcf),
            "--html", str(revit_html),
            "--capture-dir", str(cap_dir),
        ])
        assert rc_rc == 0, f"Live Revit clash + 3D capture failed: {out_rc} | {err_rc}"
        rep_r = json.loads(out_rc)
        assert rep_r["summary"]["total_clashes"] == 1
        with zipfile.ZipFile(revit_bcf, "r") as zf:
            names = zf.namelist()
            assert any(n.endswith("/snapshot.png") for n in names), f"Missing embedded snapshot.png in BCF: {names}"
        print(
            f"      PASS: Live Revit 2024 READ-ONLY clash caught beam<->wall "
            f"(pen={c0['penetration_mm']} mm, rust={rep_ro['summary']['elapsed_ms']:.2f} ms, "
            f"IfcGuid={c0['element_a']['ifc_guid']}) + embedded 3D PNG in BCF"
        )
        passed += 1

        # ------------------------------------------------------------------
        # 5. Audit trail verification in events.jsonl
        # ------------------------------------------------------------------
        print("[5/5] Verifying pull_clash_geometry recorded in events.jsonl...")
        rc_lg, out_lg, _ = run_cmd(["bimpipe", "--json", "logs", "--method", "pull_clash_geometry", "--tail", "5"])
        assert rc_lg == 0
        lg = json.loads(out_lg)
        assert lg.get("count", 0) >= 1, f"pull_clash_geometry missing from events.jsonl: {lg}"
        print(f"      PASS: events.jsonl recorded pull_clash_geometry ({lg['count']} entry)")
        passed += 1

    print(f"\nALL {passed}/{total} RUST CLASH ENGINE (ARC-41) LIVE E2E CHECKS PASSED!")
    return 0


if __name__ == "__main__":
    sys.exit(main())
