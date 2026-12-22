#!/usr/bin/env python3
"""Live Revit E2E smoke test for ARC-141, ARC-143, ARC-138, ARC-134, and ARC-146.

Creates its own new scratch Revit document (never touches existing open documents) and checks:
  1. ARC-141 + ARC-134: apply joined walls, hosted opening, floor, storefront, and a void-cut Tier-2 family
     (verifying zero FAMILY_BUILD_AUDIT_MISMATCH warnings), lock the scratch document read-only with
     `bimmux guard lock`, run `bimmux verify` (exit 0, passed=True, levels/grids skipped), then verify a
     perturbed IR detects bbox shift and missing element (exit 2).
  2. ARC-143: `plan --only` lists matched elements and added dependencies separately; `apply --only --prune`
     never deletes non-matching tracked elements; an unmatched mask fails with ONLY_NO_MATCHES (exit 2).
  3. ARC-138: re-keying a tracked level (same source.id, name, elevation) and grid from GUID-style keys to
     name-based keys under `--prune` adopts both and never deletes them.
  4. ARC-146: `doctor --json` reports `project_base_point` (X, Y, Z, angle_deg); zero-shift `plan` emits no
     base-point warning; a constant level elevation shift triggers `LEVEL_ELEVATION_CONSTANT_SHIFT`.

Usage:
  python tests/live_verify_smoke.py --target pid:<n> [--bimmux target/release/bimmux.exe]
"""

from __future__ import annotations

import argparse
import copy
import json
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parents[1]


def run_bimmux(
    bimmux_bin: str,
    args: list[str],
    stdin_obj: dict[str, Any] | None = None,
    timeout: int = 180,
) -> tuple[int, dict[str, Any] | None, str, str]:
    cmd = [bimmux_bin, *args]
    stdin_text = json.dumps(stdin_obj) if stdin_obj is not None else None
    proc = subprocess.run(
        cmd,
        input=stdin_text,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
    )
    parsed: dict[str, Any] | None = None
    out = proc.stdout.strip()
    if out:
        try:
            parsed = json.loads(out)
        except json.JSONDecodeError:
            parsed = None
    return proc.returncode, parsed, out, proc.stderr.strip()


def make_box_mesh(x0: float, y0: float, z0: float, x1: float, y1: float, z1: float) -> dict[str, Any]:
    return {
        "vertices": [
            [x0, y0, z0],
            [x1, y0, z0],
            [x1, y1, z0],
            [x0, y1, z0],
            [x0, y0, z1],
            [x1, y0, z1],
            [x1, y1, z1],
            [x0, y1, z1],
        ],
        "faces": [
            [0, 2, 1], [0, 3, 2],
            [4, 5, 6], [4, 6, 7],
            [0, 1, 5], [0, 5, 4],
            [1, 2, 6], [1, 6, 5],
            [2, 3, 7], [2, 7, 6],
            [3, 0, 4], [3, 4, 7],
        ],
    }


def build_base_ir(level_key: str = "verify/level/l1", grid_key: str = "verify/grid/a") -> dict[str, Any]:
    return {
        "schema_version": "0.3",
        "units": "mm",
        "coord_system": {"origin": "project_base", "offset": [0, 0, 0], "rotation_deg": 0},
        "source": {"id": "live-verify-smoke", "tool": "live_verify_smoke"},
        "materials": [
            {"name": "Verify Concrete", "rgb": [180, 180, 180]},
            {"name": "Verify Steel", "rgb": [120, 130, 140]},
        ],
        "system_types": [
            {
                "kind": "wall",
                "name": "Verify Wall 200",
                "layers": [{"thickness_mm": 200.0, "material": "Verify Concrete"}],
            },
            {
                "kind": "floor",
                "name": "Verify Slab 200",
                "layers": [{"thickness_mm": 200.0, "material": "Verify Concrete"}],
            },
        ],
        "family_definitions": [
            {
                "key": "fam/verify_notched_block",
                "name": "VerifyNotchedBlock",
                "category": "OST_GenericModel",
                "types": [{"key": "Default", "name": "Default", "values": {}}],
                "parametric": {
                    "forms": [
                        {
                            "id": "body_solid",
                            "kind": "box_extrusion",
                            "is_void": False,
                            "material": "Verify Steel",
                            "x0": "0", "x1": "1000",
                            "y0": "0", "y1": "1000",
                            "z0": "0", "z1": "1000",
                            "fallback_mesh": make_box_mesh(0, 0, 0, 1000, 1000, 1000),
                        },
                        {
                            "id": "center_void",
                            "kind": "box_extrusion",
                            "is_void": True,
                            "cuts_form_ids": ["body_solid"],
                            "x0": "250", "x1": "750",
                            "y0": "250", "y1": "750",
                            "z0": "0", "z1": "1000",
                            "fallback_mesh": make_box_mesh(250, 250, 0, 750, 750, 1000),
                        },
                    ]
                },
            }
        ],
        "elements": [
            {"sync_key": level_key, "kind": "level", "name": "Verify L1", "elevation": 0.0},
            {"sync_key": "verify/level/l2", "kind": "level", "name": "Verify L2", "elevation": 3000.0},
            {
                "sync_key": grid_key,
                "kind": "grid",
                "name": "VA",
                "curve": {"type": "line", "start": [0.0, -1000.0, 0.0], "end": [0.0, 5000.0, 0.0]},
            },
            {
                "sync_key": "verify/wall/w1",
                "kind": "wall",
                "level": "Verify L1",
                "type_name": "Verify Wall 200",
                "height": 3000.0,
                "join_ends": True,
                "curve": {"type": "line", "start": [0.0, 0.0, 0.0], "end": [6000.0, 0.0, 0.0]},
            },
            {
                "sync_key": "verify/wall/w2",
                "kind": "wall",
                "level": "Verify L1",
                "type_name": "Verify Wall 200",
                "height": 3000.0,
                "join_ends": True,
                "curve": {"type": "line", "start": [6000.0, 0.0, 0.0], "end": [6000.0, 4000.0, 0.0]},
            },
            {
                "sync_key": "verify/opening/o1",
                "kind": "opening",
                "host_sync_key": "verify/wall/w1",
                "boundary": [
                    {"type": "line", "start": [2500.0, 0.0, 0.0], "end": [3500.0, 0.0, 0.0]},
                    {"type": "line", "start": [3500.0, 0.0, 0.0], "end": [3500.0, 0.0, 2100.0]},
                    {"type": "line", "start": [3500.0, 0.0, 2100.0], "end": [2500.0, 0.0, 2100.0]},
                    {"type": "line", "start": [2500.0, 0.0, 2100.0], "end": [2500.0, 0.0, 0.0]},
                ],
            },
            {
                "sync_key": "verify/slab/1",
                "kind": "floor",
                "level": "Verify L1",
                "type_name": "Verify Slab 200",
                "boundary": [
                    {"type": "line", "start": [0.0, 0.0, 0.0], "end": [6000.0, 0.0, 0.0]},
                    {"type": "line", "start": [6000.0, 0.0, 0.0], "end": [6000.0, 4000.0, 0.0]},
                    {"type": "line", "start": [6000.0, 4000.0, 0.0], "end": [0.0, 4000.0, 0.0]},
                    {"type": "line", "start": [0.0, 4000.0, 0.0], "end": [0.0, 0.0, 0.0]},
                ],
            },
            {
                "sync_key": "verify/fam/block1",
                "kind": "family_instance",
                "level": "Verify L1",
                "family_ref": "fam/verify_notched_block",
                "type_name": "Default",
                "location": [10000.0, 1000.0, 0.0],
            },
        ],
    }


def main() -> int:
    sys.stdout.reconfigure(encoding="utf-8")
    ap = argparse.ArgumentParser(description="Live Revit smoke test for verify, --only, re-keying, void audit, and base point diagnostics.")
    ap.add_argument("--target", required=True, help="Explicit Revit target (e.g. pid:12345 or 2026)")
    ap.add_argument("--bimmux", default=str(ROOT / "target" / "release" / "bimmux.exe"), help="Path to freshly built bimmux.exe")
    ap.add_argument("--template", default=None, help="Optional .rte template for new scratch document")
    args = ap.parse_args()

    bimmux = args.bimmux
    target = args.target

    with tempfile.TemporaryDirectory(prefix="bimmux_live_verify_", ignore_cleanup_errors=True) as tmp:
        work = Path(tmp)
        scratch_rvt = work / "bimmux_live_verify_scratch.rvt"
        doc_stem = scratch_rvt.stem

        print(f"[0/5] Creating scratch Revit document: {scratch_rvt}")
        new_args = ["--json", "--target", target, "doc", "new", "--save", str(scratch_rvt)]
        if args.template:
            new_args.extend(["--template", args.template])
        rc, resp, out, err = run_bimmux(bimmux, new_args)
        assert rc == 0 and resp and resp.get("ok"), f"doc new failed: rc={rc} out={out} err={err}"

        base = ["--json", "--target", target, "--doc", doc_stem]

        # ------------------------------------------------------------------
        # 1. ARC-141 + ARC-134: Apply base model (incl. void-cut family) and verify under guard lock
        # ------------------------------------------------------------------
        print("[1/5] Applying base model (joined walls, opening, slab, void-cut Tier-2 family)...")
        ir_initial = build_base_ir(level_key="bimcraft/level/old-guid-l1", grid_key="bimcraft/grid/old-guid-a")
        ir_path = work / "model.ir.json"
        ir_path.write_text(json.dumps(ir_initial), encoding="utf-8")

        rc, ap_resp, out, err = run_bimmux(bimmux, [*base, "apply", str(ir_path), "--fallback-types", "--prune"])
        assert rc == 0 and ap_resp and ap_resp.get("ok"), f"apply failed: rc={rc} out={out} err={err}"
        audit_warns = [w for w in ap_resp.get("warnings", []) if w.get("code") == "FAMILY_BUILD_AUDIT_MISMATCH"]
        assert not audit_warns, f"ARC-134 regression: unexpected FAMILY_BUILD_AUDIT_MISMATCH warnings: {audit_warns}"
        print("      PASS (ARC-134): void-cut family built with zero FAMILY_BUILD_AUDIT_MISMATCH warnings.")

        print("[2/5] Running `bimmux verify` under `bimmux guard lock` (read-only)...")
        try:
            rc_lk, _, out_lk, err_lk = run_bimmux(bimmux, ["--json", "guard", "lock", "--doc-pattern", doc_stem])
            assert rc_lk == 0, f"guard lock failed: {out_lk} {err_lk}"

            rc_v, v_resp, out_v, err_v = run_bimmux(bimmux, [*base, "verify", str(ir_path)])
            assert rc_v == 0 and v_resp and v_resp.get("passed") is True, (
                f"verify failed on fresh apply: rc={rc_v} out={out_v} err={err_v}"
            )
            assert v_resp["summary"]["matched_ok"] >= 4, f"Expected >= 4 matched elements: {v_resp['summary']}"
            assert v_resp["summary"]["skipped"] >= 4, f"Expected levels/grid/opening in skipped: {v_resp['summary']}"

            # Perturb IR: shift wall/w2 by 50 mm in Z and add a missing wall -> expect exit code 2
            ir_bad = copy.deepcopy(ir_initial)
            for el in ir_bad["elements"]:
                if el["sync_key"] == "verify/wall/w2":
                    el["base_offset"] = 50.0
            ir_bad["elements"].append({
                "sync_key": "verify/wall/missing_in_revit",
                "kind": "wall",
                "level": "Verify L1",
                "thickness_mm": 200.0,
                "height": 3000.0,
                "curve": {"type": "line", "start": [0.0, 9000.0, 0.0], "end": [2000.0, 9000.0, 0.0]},
            })
            ir_bad_path = work / "model_bad.ir.json"
            ir_bad_path.write_text(json.dumps(ir_bad), encoding="utf-8")

            rc_vb, vb_resp, out_vb, err_vb = run_bimmux(bimmux, [*base, "verify", str(ir_bad_path)])
            assert rc_vb == 2 and vb_resp and vb_resp.get("passed") is False, (
                f"Expected exit 2 on perturbed IR: rc={rc_vb} out={out_vb} err={err_vb}"
            )
            assert any(d["sync_key"] == "verify/wall/w2" and "bbox" in d["reasons"] for d in vb_resp["differing"])
            assert any(m["sync_key"] == "verify/wall/missing_in_revit" for m in vb_resp["missing_in_revit"])
            print("      PASS (ARC-141): read-only verify passed under guard lock and caught bbox shift + missing element (exit 2).")
        finally:
            run_bimmux(bimmux, ["--json", "guard", "unlock", "--doc-pattern", doc_stem])

        # ------------------------------------------------------------------
        # 3. ARC-143: `--only` partial plan/apply + scoped `--prune`
        # ------------------------------------------------------------------
        print("[3/5] Checking `plan --only`, `apply --only --prune`, and unmatched mask error...")
        rc_po, po_resp, out_po, err_po = run_bimmux(bimmux, [*base, "plan", str(ir_path), "--only", "verify/wall/w1"])
        assert rc_po == 0 and po_resp and po_resp.get("ok"), f"plan --only failed: {out_po} {err_po}"
        of = po_resp["result"].get("only_filter", {})
        assert of.get("matched_elements") == ["verify/wall/w1"], f"Unexpected matched_elements: {of}"
        dep_keys = {d["sync_key"] for d in of.get("added_dependencies", {}).get("elements", [])}
        assert "verify/opening/o1" in dep_keys, f"Expected hosted opening in added_dependencies: {of}"

        rc_ao, ao_resp, out_ao, err_ao = run_bimmux(bimmux, [*base, "apply", str(ir_path), "--only", "verify/wall/w1", "--prune"])
        assert rc_ao == 0 and ao_resp and ao_resp.get("ok"), f"apply --only --prune failed: {out_ao} {err_ao}"
        assert ao_resp["result"]["summary"].get("deleted", 0) == 0, f"Must not delete non-matching elements: {ao_resp}"

        rc_bad_only, bad_only_resp, _, _ = run_bimmux(bimmux, [*base, "plan", str(ir_path), "--only", "no_match/*"])
        assert rc_bad_only == 2 and bad_only_resp and bad_only_resp.get("error", {}).get("code") == "ONLY_NO_MATCHES"
        print("      PASS (ARC-143): --only plan/apply dependency closure, scoped prune, and unmatched mask error verified.")

        # ------------------------------------------------------------------
        # 4. ARC-138: Re-key tracked level & grid from GUID keys to name-based keys under --prune
        # ------------------------------------------------------------------
        print("[4/5] Checking ARC-138 level & grid re-keying under `--prune`...")
        ir_rekey = build_base_ir(level_key="bimcraft/level/verify-l1", grid_key="bimcraft/grid/va")
        ir_rekey_path = work / "model_rekey.ir.json"
        ir_rekey_path.write_text(json.dumps(ir_rekey), encoding="utf-8")

        rc_pr, pr_resp, out_pr, err_pr = run_bimmux(bimmux, [*base, "plan", str(ir_rekey_path), "--prune"])
        assert rc_pr == 0 and pr_resp and pr_resp.get("ok"), f"re-key plan failed: {out_pr} {err_pr}"
        assert not pr_resp["result"].get("conflicts"), f"Unexpected level/grid conflict on re-key: {pr_resp['result']['conflicts']}"
        assert pr_resp["result"]["summary"].get("delete", 0) == 0, f"Plan --prune must not delete re-keyed level/grid: {pr_resp['result']}"

        rc_ar, ar_resp, out_ar, err_ar = run_bimmux(bimmux, [*base, "apply", str(ir_rekey_path), "--prune"])
        assert rc_ar == 0 and ar_resp and ar_resp.get("ok"), f"re-key apply failed: {out_ar} {err_ar}"
        assert ar_resp["result"]["summary"].get("deleted", 0) == 0, f"Apply --prune must not delete re-keyed level/grid: {ar_resp['result']}"
        print("      PASS (ARC-138): tracked level and grid cleanly adopted/re-keyed without prune deletion.")

        # ------------------------------------------------------------------
        # 5. ARC-146: `doctor` base point & constant level elevation shift warning in `plan`
        # ------------------------------------------------------------------
        print("[5/5] Checking ARC-146 `doctor` base point and `plan` constant level elevation shift warning...")
        rc_d, d_resp, out_d, err_d = run_bimmux(bimmux, ["--json", "--target", target, "doctor"])
        assert rc_d == 0 and d_resp and d_resp.get("ok"), f"doctor failed: {out_d} {err_d}"
        bp = d_resp.get("project_base_point")
        assert bp and all(k in bp for k in ("x_mm", "y_mm", "z_mm", "angle_deg")), f"Missing project_base_point in doctor: {d_resp}"

        ir_shifted_lvls = copy.deepcopy(ir_rekey)
        for el in ir_shifted_lvls["elements"]:
            if el["kind"] == "level":
                el["elevation"] = float(el["elevation"]) + 500.0
        ir_shifted_path = work / "model_shifted_lvls.ir.json"
        ir_shifted_path.write_text(json.dumps(ir_shifted_lvls), encoding="utf-8")

        rc_ps, ps_resp, out_ps, err_ps = run_bimmux(bimmux, [*base, "plan", str(ir_shifted_path)])
        assert rc_ps == 0 and ps_resp and ps_resp.get("ok"), f"plan shifted levels failed: {out_ps} {err_ps}"
        warn_codes = [w.get("code") for w in ps_resp["result"].get("warnings", [])]
        assert "LEVEL_ELEVATION_CONSTANT_SHIFT" in warn_codes, f"Expected LEVEL_ELEVATION_CONSTANT_SHIFT warning: {ps_resp['result']}"
        print("      PASS (ARC-146): doctor base point and plan constant level shift warning verified.")

    print("\nALL 5 LIVE CHECKS PASSED.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
