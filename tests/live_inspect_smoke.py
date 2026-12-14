#!/usr/bin/env python3
"""E2E verification for ARC-35:
1. bimpipe-audit deterministic 3D calipers + --prev geometric diff + --fail-on exit code 2
2. bimpipe-inspect 6-view Set-of-Mark PNG + visual diff overlay + JSON manifest + --passthrough
3. Live Revit 2024 native PNG capture via `bimpipe --target 2024 capture` (View3D + SectionBox)
"""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Any


def make_clean_scene() -> dict[str, Any]:
    return {
        "schema_version": "0.1.0",
        "units": "mm",
        "source": {"app": "rhino", "id": "pavilion_v1.3dm"},
        "elements": [
            {"sync_key": "lvl:1", "kind": "level", "name": "Level 1", "elevation": 0.0},
            {"sync_key": "lvl:2", "kind": "level", "name": "Level 2", "elevation": 3600.0},
            {
                "sync_key": "slab:l1",
                "kind": "floor",
                "level": "Level 1",
                "boundary": [
                    {"type": "line", "start": [0, 0, 0], "end": [12000, 0, 0]},
                    {"type": "line", "start": [12000, 0, 0], "end": [12000, 8000, 0]},
                    {"type": "line", "start": [12000, 8000, 0], "end": [0, 8000, 0]},
                    {"type": "line", "start": [0, 8000, 0], "end": [0, 0, 0]},
                ],
            },
            {
                "sync_key": "slab:l2",
                "kind": "floor",
                "level": "Level 2",
                "boundary": [
                    {"type": "line", "start": [0, 0, 3600], "end": [12000, 0, 3600]},
                    {"type": "line", "start": [12000, 0, 3600], "end": [12000, 8000, 3600]},
                    {"type": "line", "start": [12000, 8000, 3600], "end": [0, 8000, 3600]},
                    {"type": "line", "start": [0, 8000, 3600], "end": [0, 0, 3600]},
                ],
            },
            {
                "sync_key": "wall:south",
                "kind": "wall",
                "level": "Level 1",
                "height": 3600.0,
                "curve": {"type": "line", "start": [0, 0, 0], "end": [12000, 0, 0]},
            },
            {
                "sync_key": "wall:east",
                "kind": "wall",
                "level": "Level 1",
                "height": 3600.0,
                "curve": {"type": "line", "start": [12000, 0, 0], "end": [12000, 8000, 0]},
            },
            {
                "sync_key": "wall:north",
                "kind": "wall",
                "level": "Level 1",
                "height": 3600.0,
                "curve": {"type": "line", "start": [12000, 8000, 0], "end": [0, 8000, 0]},
            },
            {
                "sync_key": "wall:west",
                "kind": "wall",
                "level": "Level 1",
                "height": 3600.0,
                "curve": {"type": "line", "start": [0, 8000, 0], "end": [0, 0, 0]},
            },
            {
                "sync_key": "col:c1",
                "kind": "column",
                "level": "Level 1",
                "top_level": "Level 2",
                "base_point": [4000, 4000, 0],
            },
            {
                "sync_key": "col:c2",
                "kind": "column",
                "level": "Level 1",
                "top_level": "Level 2",
                "base_point": [8000, 4000, 0],
            },
            {
                "sync_key": "beam:main",
                "kind": "beam",
                "level": "Level 2",
                "curve": {"type": "line", "start": [4000, 4000, 3600], "end": [8000, 4000, 3600]},
            },
        ],
    }


def make_defective_scene() -> dict[str, Any]:
    """Introduces realistic 3D AI modeling errors vs make_clean_scene():
    - wall:north moved +1000mm in Y (and still under slab? wait: let's keep it under slab at Y=7200 so Z_GAP_TO_SLAB triggers!)
      and shortened to 3000mm (600mm Z_GAP_TO_SLAB below slab:l2 at Z=3600)
    - wall:east starts at Y=180mm instead of 0 -> 180mm WALL_CORNER_GAP with wall:south
    - wall:south_dup overlaps wall:south by 40mm -> DUPLICATE_OVERLAP (fail)
    - beam:orphan floats at Z=5200mm with no supports -> FLOATING_ELEMENT (fail)
    - col:c2 deleted -> visible as red dashed deleted marker in --diff
    """
    doc = make_clean_scene()
    doc["source"]["id"] = "pavilion_v2_edit.3dm"
    elems = []
    for el in doc["elements"]:
        sk = el["sync_key"]
        if sk == "col:c2":
            # Deleted in v2
            continue
        if sk == "wall:north":
            # Shifted inward by 800mm (moved) AND stopped 600mm short of Level 2 slab (Z_GAP_TO_SLAB)
            el = dict(el)
            el["height"] = 3000.0
            el["curve"] = {"type": "line", "start": [12000, 7200, 0], "end": [0, 7200, 0]}
        elif sk == "wall:east":
            # 180mm unclosed corner gap at SE corner (12000, 0) vs (12000, 180)
            el = dict(el)
            el["curve"] = {"type": "line", "start": [12000, 180, 0], "end": [12000, 8000, 0]}
        elems.append(el)

    # Duplicate wall overlapping wall:south with 40mm offset
    elems.append(
        {
            "sync_key": "wall:south_dup",
            "kind": "wall",
            "level": "Level 1",
            "height": 3600.0,
            "curve": {"type": "line", "start": [0, 40, 0], "end": [12000, 40, 0]},
        }
    )
    # Floating unsupported beam in mid-air
    elems.append(
        {
            "sync_key": "beam:orphan",
            "kind": "beam",
            "level": "Level 2",
            "curve": {"type": "line", "start": [2500, 2200, 5200], "end": [9500, 2200, 5200]},
        }
    )
    doc["elements"] = elems
    return doc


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


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--out-dir", required=True, help="Directory to save generated PNGs & JSONs")
    parser.add_argument("--revit-target", default="2024", help="Revit daemon target for capture test")
    parser.add_argument("--skip-revit", action="store_true", help="Skip live Revit capture step")
    args = parser.parse_args()

    out_dir = Path(args.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)

    with tempfile.TemporaryDirectory(prefix="bimpipe_inspect_test_") as tmp:
        tmp_path = Path(tmp)
        prev_ir = tmp_path / "prev.ir.json"
        broken_ir = tmp_path / "broken.ir.json"
        clean_ir = tmp_path / "clean.ir.json"
        audit_report_path = out_dir / "audit_report.json"
        inspect_png = out_dir / "inspect_6view_som.png"
        inspect_manifest = out_dir / "inspect_manifest.json"

        prev_ir.write_text(json.dumps(make_clean_scene(), indent=2), encoding="utf-8")
        clean_ir.write_text(json.dumps(make_clean_scene(), indent=2), encoding="utf-8")
        broken_ir.write_text(json.dumps(make_defective_scene(), indent=2), encoding="utf-8")

        # 1. Clean scene audit -> 0 fail, 0 warn, exit 0
        p_clean = run_cmd(
            ["bimpipe-audit.cmd", str(clean_ir), "--fail-on", "warn"],
            check=True,
        )
        assert p_clean.returncode == 0
        print("[PASS] 1/5 clean scene bimpipe-audit: 0 defects, exit 0")

        # 2. Defective scene audit with --prev diff & --fail-on fail -> exit 2 + all 4 codes
        p_audit = run_cmd(
            [
                "bimpipe-audit.cmd",
                str(broken_ir),
                "--prev",
                str(prev_ir),
                "--report",
                str(audit_report_path),
                "--fail-on",
                "fail",
            ]
        )
        assert p_audit.returncode == 2, f"Expected exit code 2, got {p_audit.returncode}\n{p_audit.stderr}"
        report = json.loads(audit_report_path.read_text(encoding="utf-8"))
        codes = set(report["summary"]["by_code"].keys())
        expected_codes = {"Z_GAP_TO_SLAB", "WALL_CORNER_GAP", "FLOATING_ELEMENT", "DUPLICATE_OVERLAP"}
        missing = expected_codes - codes
        assert not missing, f"Missing expected defect codes: {missing} (got {codes})"
        assert "col:c2" in report["diff"]["removed"], f"Expected col:c2 in diff.removed: {report['diff']}"
        assert "beam:orphan" in report["diff"]["added"], f"Expected beam:orphan in diff.added: {report['diff']}"
        moved_keys = {m["sync_key"] for m in report["diff"]["moved"]}
        assert "wall:north" in moved_keys, f"Expected wall:north in diff.moved: {moved_keys}"
        print(f"[PASS] 2/5 defective scene bimpipe-audit: exit=2, codes={sorted(codes)}, diff ok")

        # 3. bimpipe-inspect reading audited IR via stdin + --diff + --manifest + --passthrough
        p_insp = run_cmd(
            [
                "bimpipe-inspect.cmd",
                "-",
                "--diff",
                str(prev_ir),
                "--out",
                str(inspect_png),
                "--manifest",
                str(inspect_manifest),
                "--title",
                "Pavilion v2 Self-Check (Diff vs v1)",
                "--passthrough",
            ],
            stdin_text=p_audit.stdout,
            check=True,
        )
        assert inspect_png.exists() and inspect_png.stat().st_size > 50_000, "Inspect PNG missing or too small"
        manifest = json.loads(inspect_manifest.read_text(encoding="utf-8"))
        assert len(manifest["elements"]) >= 9, f"Expected >=9 elements in manifest, got {len(manifest['elements'])}"
        assert "col:c2" in manifest["deleted"], f"Expected col:c2 in manifest.deleted"
        by_sk = {e["sync_key"]: e for e in manifest["elements"]}
        assert by_sk["wall:north"]["diff_state"] == "moved"
        assert by_sk["beam:orphan"]["diff_state"] == "new"
        # Verify --passthrough stdout is valid Scene/BIM IR JSON
        passthrough_doc = json.loads(p_insp.stdout)
        assert passthrough_doc.get("schema_version") == "0.1.0"
        print(
            f"[PASS] 3/5 bimpipe-inspect: {inspect_png.stat().st_size} bytes PNG, "
            f"{len(manifest['elements'])} SoM badges, manifest & passthrough verified"
        )

        # 4 & 5. Live Revit capture (SE iso3d + SW iso3d_sw)
        if not args.skip_revit:
            revit_se = out_dir / "revit_live_iso3d.png"
            p_cap1 = run_cmd(
                [
                    "bimpipe",
                    "--target",
                    args.revit_target,
                    "capture",
                    "--out",
                    str(revit_se),
                    "--view",
                    "iso3d",
                    "--width",
                    "1600",
                    "--json",
                ],
                check=True,
            )
            c1 = json.loads(p_cap1.stdout)
            assert c1.get("ok") is True, f"Revit capture iso3d failed: {c1}"
            assert revit_se.exists() and revit_se.stat().st_size > 10_000, f"Revit SE PNG too small: {c1}"
            print(
                f"[PASS] 4/5 live Revit capture (iso3d): {c1['result']['file_size_bytes']} bytes, "
                f"view='{c1['result']['view_name']}', section_box={c1['result']['section_box_applied']}, "
                f"{c1['latency_ms']} ms"
            )

            revit_sw = out_dir / "revit_live_iso3d_sw.png"
            p_cap2 = run_cmd(
                [
                    "bimpipe",
                    "--target",
                    args.revit_target,
                    "capture",
                    "--out",
                    str(revit_sw),
                    "--view",
                    "iso3d_sw",
                    "--width",
                    "1600",
                    "--style",
                    "shaded",
                    "--json",
                ],
                check=True,
            )
            c2 = json.loads(p_cap2.stdout)
            assert c2.get("ok") is True, f"Revit capture iso3d_sw failed: {c2}"
            assert revit_sw.exists() and revit_sw.stat().st_size > 10_000, f"Revit SW PNG too small: {c2}"
            print(
                f"[PASS] 5/5 live Revit capture (iso3d_sw): {c2['result']['file_size_bytes']} bytes, "
                f"view='{c2['result']['view_name']}', {c2['latency_ms']} ms"
            )

    print("ALL ARC-35 INSPECT & CAPTURE CHECKS PASSED.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
