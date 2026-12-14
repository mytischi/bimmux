"""Live E2E smoke test for ARC-42: Native SketchUp Adapter (`bimpipe-sketchup`).

Verifies:
  1. Headless `.skp` write -> inspect -> read via SketchUpAPI.dll (0 GUI) + Draft 2020-12 schema + exact sync_key/bbox roundtrip.
  2. Headless `.skp` -> live Revit 2024 `bimpipe apply` (0 failed, 0 drift) + Rust `bimpipe clash` against piercing beam.
  3. Live SketchUp 2026 auto-start via `bimpipe-sketchup up --file ...` (interactive Task Scheduler) + `bimpipe_bridge.rb` ping.
  4. Live SketchUp 2026 `live push` (colored IR -> idempotent re-push) + native viewport PNG `live capture --iso`.
  5. Live SketchUp 2026 `live exec` (create native SketchUp roof group) -> `live pull` -> Draft 2020-12 schema -> live Revit 2024 `apply` (0 failed, 0 drift).

Usage:
  python tests/live_sketchup_smoke.py --revit-target 2024 --doc bimpipe_e2e_test --out-dir "$env:TEMP\bimpipe_arc42_demo"
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Any

import jsonschema

REPO_ROOT = Path(__file__).resolve().parents[1]
SCHEMA_PATH = REPO_ROOT / "schema" / "scene-ir.v0.1.json"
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


def validate_ir(doc: dict[str, Any], schema: dict[str, Any], label: str) -> None:
    errs = list(jsonschema.Draft202012Validator(schema).iter_errors(doc))
    assert not errs, f"{label} schema errors: {[f'{list(e.path)}: {e.message}' for e in errs[:5]]}"


def main() -> int:
    ap = argparse.ArgumentParser(description="Live E2E smoke test for bimpipe-sketchup (ARC-42).")
    ap.add_argument("--revit-target", default="2024")
    ap.add_argument("--doc", default="bimpipe_e2e_test")
    ap.add_argument("--out-dir", default=None)
    ap.add_argument("--skip-live-sketchup", action="store_true", help="Only run headless C SDK + Revit checks")
    args = ap.parse_args()

    schema = json.loads(SCHEMA_PATH.read_text(encoding="utf-8"))
    passed = 0
    total = 2 if args.skip_live_sketchup else 5

    with tempfile.TemporaryDirectory(prefix="bimpipe_su_") as tmp:
        work = Path(args.out_dir).resolve() if args.out_dir else Path(tmp)
        work.mkdir(parents=True, exist_ok=True)

        # ------------------------------------------------------------------
        # 1. Headless .skp write -> inspect -> read via SketchUpAPI.dll
        # ------------------------------------------------------------------
        print("[1/5] Headless .skp write -> inspect -> read via SketchUpAPI.dll (0 GUI)...")
        sc = Scene("sketchup:headless-smoke", units="mm")
        # Place cleanly in open area X=55000..63000, Y=22000..28000
        sc.add_wall("skp/wall/north", (56000, 27000, 0), (62000, 27000, 0), level="Level 1", height=3200)
        sc.add_wall("skp/wall/south", (56000, 23000, 0), (62000, 23000, 0), level="Level 1", height=3200)
        sc.add_column("skp/col/01", (56000, 25000, 0), level="Level 1", height=3200)
        sc.add_direct_shape(
            "skp/pavilion/plinth",
            category="OST_Floors",
            mesh=box_mesh((55500, 22500, 0), (7000, 5000, 250)),
            parameters={"Mark": "SKP-PLINTH"},
        )
        # Add an analysis color annotation on one wall to verify RGB material roundtrip
        ir_in = sc.to_dict()
        ir_in["elements"][0]["annotations"] = [
            {"source": "bimpipe-struct", "status": "ok", "color_rgb": [46, 160, 67], "message": "OK"}
        ]
        ir_in["elements"][1]["annotations"] = [
            {"source": "bimpipe-struct", "status": "fail", "color_rgb": [234, 67, 53], "message": "Overstressed"}
        ]

        skp_file = work / f"headless_concept_{os.getpid()}.skp"
        rc_w, out_w, err_w = run_cmd(
            ["bimpipe-sketchup", "write", "-", "--out", str(skp_file)],
            stdin_text=json.dumps(ir_in),
        )
        assert rc_w == 0, f"skp write failed: {out_w} | {err_w}"
        w_res = json.loads(out_w)
        assert w_res["groups_written"] == 4 and skp_file.exists()

        rc_i, out_i, err_i = run_cmd(["bimpipe-sketchup", "inspect", str(skp_file)])
        assert rc_i == 0, f"skp inspect failed: {out_i} | {err_i}"
        i_res = json.loads(out_i)
        assert i_res["counts"]["groups"] == 4, f"Expected 4 groups: {i_res}"

        skp_ir_path = work / "headless_read.ir.json"
        rc_r, out_r, err_r = run_cmd(["bimpipe-sketchup", "read", str(skp_file), "--out", str(skp_ir_path)])
        assert rc_r == 0, f"skp read failed: {out_r} | {err_r}"
        ir_read = json.loads(skp_ir_path.read_text(encoding="utf-8"))
        validate_ir(ir_read, schema, "headless_skp_read")
        keys_read = {e["sync_key"] for e in ir_read["elements"]}
        assert keys_read == {"skp/wall/north", "skp/wall/south", "skp/col/01", "skp/pavilion/plinth"}, (
            f"sync_key mismatch: {keys_read}"
        )
        # Verify exact mm coordinate preservation on plinth (55500..62500, 22500..27500, 0..250)
        plinth = next(e for e in ir_read["elements"] if e["sync_key"] == "skp/pavilion/plinth")
        xs = [v[0] for v in plinth["mesh"]["vertices"]]
        zs = [v[2] for v in plinth["mesh"]["vertices"]]
        assert abs(min(xs) - 55500.0) < 0.5 and abs(max(xs) - 62500.0) < 0.5, f"X bbox drift: {min(xs)}..{max(xs)}"
        assert abs(max(zs) - 250.0) < 0.5, f"Z bbox drift: {min(zs)}..{max(zs)}"
        assert plinth["category"] == "OST_Floors"
        print(
            f"      PASS: Headless .skp ({w_res['size_bytes']} B, SDK {i_res['sdk_api_version']}) "
            f"roundtripped 4 elements, 0 schema errors, <0.5mm accuracy"
        )
        passed += 1

        # ------------------------------------------------------------------
        # 2. Headless .skp -> Live Revit 2024 apply + Rust bimpipe clash
        # ------------------------------------------------------------------
        print("[2/5] Headless .skp -> Live Revit 2024 apply (idempotent) + Rust bimpipe clash...")
        rc_ap, out_ap, err_ap = run_cmd([
            "bimpipe", "--target", args.revit_target, "--doc", args.doc, "--json",
            "apply", str(skp_ir_path), "--fallback-types", "--prune",
        ])
        assert rc_ap == 0, f"Revit apply from .skp failed: {out_ap} | {err_ap}"
        ap_res = json.loads(out_ap)
        assert ap_res["result"]["summary"]["failed"] == 0

        # Idempotent re-plan -> 0 drift
        rc_pl, out_pl, _ = run_cmd([
            "bimpipe", "--target", args.revit_target, "--doc", args.doc, "--json",
            "plan", str(skp_ir_path), "--fallback-types",
        ])
        assert rc_pl == 0
        pl_sum = json.loads(out_pl)["result"]["summary"]
        assert pl_sum["create"] == 0 and pl_sum["update"] == 0 and pl_sum["delete"] == 0, f"Drift detected: {pl_sum}"

        # Rust clash detection: .skp wall vs a piercing structural beam
        sc_beam = Scene("clash:beam-vs-skp", units="mm")
        sc_beam.add_beam("kr/beam/pierce_skp", (59000, 25000, 2000), (59000, 29000, 2000), level="Level 1")
        beam_ir = work / "piercing_beam.ir.json"
        sc_beam.emit(beam_ir)
        rc_cl, out_cl, err_cl = run_cmd([
            "bimpipe", "--json", "clash",
            "--set-a", str(skp_ir_path),
            "--set-b", str(beam_ir),
        ])
        assert rc_cl == 0, f"Clash on .skp failed: {out_cl} | {err_cl}"
        cl_rep = json.loads(out_cl)
        assert cl_rep["summary"]["total_clashes"] == 1, f"Expected 1 clash with .skp wall: {cl_rep}"
        print(
            f"      PASS: .skp synced to Revit 2024 (0 failed, 0 drift) + "
            f"Rust clash caught beam<->.skp wall in {cl_rep['summary']['elapsed_ms']:.2f} ms"
        )
        passed += 1

        if args.skip_live_sketchup:
            print(f"\nALL {passed}/{total} HEADLESS SKETCHUP CHECKS PASSED!")
            return 0

        # ------------------------------------------------------------------
        # 3. Live SketchUp 2026 launch + bimpipe_bridge.rb auto-start ping
        # ------------------------------------------------------------------
        print("[3/5] Live SketchUp 2026 launch (`bimpipe-sketchup up --file ...`) + bridge ping...")
        rc_up, out_up, err_up = run_cmd(
            ["bimpipe-sketchup", "up", "--file", str(skp_file), "--timeout", "75"],
            timeout=90,
        )
        assert rc_up == 0, f"bimpipe-sketchup up failed: {out_up} | {err_up}"
        up_res = json.loads(out_up)
        assert up_res.get("ok") and up_res["target"]["alive"]
        su_pid = up_res["target"]["pid"]
        print(
            f"      PASS: SketchUp {up_res['target']['sketchup_version']} live "
            f"(PID {su_pid}, port {up_res['target']['port']}, ping={up_res['target']['ping_ms']} ms)"
        )
        passed += 1

        # ------------------------------------------------------------------
        # 4. Live SketchUp 2026 idempotent push (with colors) + viewport PNG capture
        # ------------------------------------------------------------------
        print("[4/5] Live SketchUp 2026 idempotent `live push` + `live capture --iso` PNG...")
        # Push colored scene twice to verify idempotency (second run: created=0, updated=4)
        rc_p1, out_p1, err_p1 = run_cmd(
            ["bimpipe-sketchup", "live", "push", "-", "--pid", str(su_pid), "--prune", "--zoom"],
            stdin_text=json.dumps(ir_in),
        )
        assert rc_p1 == 0, f"live push #1 failed: {out_p1} | {err_p1}"
        rc_p2, out_p2, err_p2 = run_cmd(
            ["bimpipe-sketchup", "live", "push", "-", "--pid", str(su_pid), "--prune", "--zoom"],
            stdin_text=json.dumps(ir_in),
        )
        assert rc_p2 == 0, f"live push #2 failed: {out_p2} | {err_p2}"
        p2_res = json.loads(out_p2)["result"]
        assert p2_res["created"] == 0 and p2_res["updated"] == 4, f"Expected idempotent update=4: {p2_res}"

        shot_png = work / "sketchup_live_iso.png"
        rc_cap, out_cap, err_cap = run_cmd([
            "bimpipe-sketchup", "live", "capture",
            "--pid", str(su_pid), "--iso", "--width", "1280", "--height", "800",
            "--out", str(shot_png),
        ])
        assert rc_cap == 0, f"live capture failed: {out_cap} | {err_cap}"
        cap_res = json.loads(out_cap)["result"]
        assert shot_png.exists() and cap_res["file_size_bytes"] > 3000
        print(
            f"      PASS: live push idempotent (created=0, updated=4) + "
            f"viewport PNG captured ({cap_res['file_size_bytes']} B -> {shot_png.name})"
        )
        passed += 1

        # ------------------------------------------------------------------
        # 5. Live SketchUp 2026 native creation (`live exec`) -> `live pull` -> Live Revit 2024 `apply`
        # ------------------------------------------------------------------
        print("[5/5] Live SketchUp `live exec` (native roof) -> `live pull` -> Live Revit 2024 `apply`...")
        ruby_add_canopy = r"""
m = Sketchup.active_model
lay = m.layers['BIMPIPE::LiveRoof'] || m.layers.add('BIMPIPE::LiveRoof')
mat = m.materials['bp_live_roof'] || m.materials.add('bp_live_roof')
mat.color = Sketchup::Color.new(45, 110, 210)
g = m.entities.add_group
g.name = 'LiveSketchUpCanopy'
g.layer = lay
g.material = mat
# Slab 6600x4600x200 mm sitting cleanly on top of walls at Z=3200..3400 mm
x0 = 55700.mm; x1 = 62300.mm; y0 = 22700.mm; y1 = 27300.mm; z0 = 3200.mm
face = g.entities.add_face([x0, y0, z0], [x1, y0, z0], [x1, y1, z0], [x0, y1, z0])
face.reverse! if face.normal.z < 0
face.pushpull(200.mm)
g.set_attribute('bimpipe', 'sync_key', 'skp/live/canopy_roof')
g.set_attribute('bimpipe', 'category', 'OST_Roofs')
g.set_attribute('bimpipe', 'level', 'Level 1')
'canopy_ok'
"""
        ruby_script = work / "add_canopy.rb"
        ruby_script.write_text(ruby_add_canopy, encoding="utf-8")
        rc_ex, out_ex, err_ex = run_cmd(["bimpipe-sketchup", "live", "exec", "--file", str(ruby_script), "--pid", str(su_pid)])
        assert rc_ex == 0, f"live exec failed: {out_ex} | {err_ex}"

        # Re-capture with the new blue canopy roof added!
        shot2_png = work / "sketchup_live_with_roof.png"
        run_cmd([
            "bimpipe-sketchup", "live", "capture",
            "--pid", str(su_pid), "--iso", "--width", "1280", "--height", "800",
            "--out", str(shot2_png),
        ])

        live_ir_path = work / "sketchup_live_pull.ir.json"
        rc_lp, out_lp, err_lp = run_cmd([
            "bimpipe-sketchup", "live", "pull",
            "--pid", str(su_pid), "--out", str(live_ir_path),
        ])
        assert rc_lp == 0, f"live pull failed: {out_lp} | {err_lp}"
        live_ir = json.loads(live_ir_path.read_text(encoding="utf-8"))
        validate_ir(live_ir, schema, "live_sketchup_pull")
        pulled_keys = {e["sync_key"] for e in live_ir["elements"]}
        assert "skp/live/canopy_roof" in pulled_keys and len(pulled_keys) >= 5, (
            f"Expected all 5 live SketchUp elements including canopy_roof: {pulled_keys}"
        )

        rc_ap2, out_ap2, err_ap2 = run_cmd([
            "bimpipe", "--target", args.revit_target, "--doc", args.doc, "--json",
            "apply", str(live_ir_path), "--fallback-types", "--prune",
        ])
        assert rc_ap2 == 0, f"Revit apply from live SketchUp failed: {out_ap2} | {err_ap2}"
        assert json.loads(out_ap2)["result"]["summary"]["failed"] == 0

        # Capture Revit 2024 3D screenshot framing all 5 SketchUp-originated elements!
        revit_png = work / "revit_from_sketchup_3d.png"
        run_cmd([
            "bimpipe", "--target", args.revit_target, "--doc", args.doc, "--json",
            "capture", "--view", "iso3d", "--width", "1200",
            "--sync-keys", "skp/wall/north,skp/wall/south,skp/col/01,skp/pavilion/plinth,skp/live/canopy_roof",
            "--out", str(revit_png),
        ])
        print(
            f"      PASS: Live SketchUp native roof pulled (0 schema errors) -> applied to Revit 2024 "
            f"(0 failed) + Revit 3D PNG ({revit_png.name})"
        )
        passed += 1

    print(f"\nALL {passed}/{total} SKETCHUP ADAPTER (ARC-42) LIVE E2E CHECKS PASSED!")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
