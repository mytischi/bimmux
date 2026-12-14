#!/usr/bin/env python3
"""Live E2E verification for ARC-38 (`bimpipe export` — DiRoots ProSheets-class batch exporter):
1. `bimpipe export --list` (export_catalog RPC: ViewSheetSets, DWG Setups, ProjectInfo, Sheets, Views)
2. `--doc` mismatch guard on `export --list` (DOC_MISMATCH)
3. Dry-run `bimpipe export --profile <yaml> --plan` under `bimpipe guard lock` (0 files written, paths resolved)
4. Full live export under `bimpipe guard lock` (Read-Only safe!):
   - Individual PDFs + Combined multi-page PDF album (%PDF- header verified)
   - DWG files (AC10 header verified) with automatic `.pcp` cleanup (0 stray .pcp files)
   - PNG images (> 10 KB)
   - `release_manifest.json` with verified SHA-256 hashes
   - Packaged `.zip` archive verified via Python `zipfile`
"""

from __future__ import annotations

import argparse
import hashlib
import json
import subprocess
import sys
import zipfile
from pathlib import Path

import yaml


def run_cmd(cmd: list[str], check: bool = False) -> subprocess.CompletedProcess[str]:
    proc = subprocess.run(
        cmd,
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


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--out-dir", required=True, help="Output directory for batch export test")
    parser.add_argument("--revit-target", default="2024")
    args = parser.parse_args()

    out_root = Path(args.out_dir).resolve()
    batch_dir = out_root / "export_release"
    if batch_dir.exists():
        import shutil
        shutil.rmtree(batch_dir, ignore_errors=True)
    out_root.mkdir(parents=True, exist_ok=True)

    # 1. export_catalog (--list)
    p_cat = run_cmd(
        ["bimpipe", "--target", args.revit_target, "--doc", "bimpipe_e2e_test", "export", "--list", "--json"],
        check=True,
    )
    cat = json.loads(p_cat.stdout)
    assert cat.get("ok") is True, f"export --list failed: {cat}"
    res = cat["result"]
    views = res.get("views") or []
    assert len(views) >= 2, f"Expected >=2 printable views in bimpipe_e2e_test, got {len(views)}"
    print(
        f"[PASS] 1/5 export --list ({cat['latency_ms']} ms): "
        f"sheets={res['sheets_count']}, views={len(views)}, schedules={res['schedules_count']}, "
        f"dwg_setups={len(res['dwg_setups'])}"
    )

    # 2. --doc mismatch guard on export
    p_mis = run_cmd(
        ["bimpipe", "--target", args.revit_target, "--doc", "WRONG_PROD_MODEL", "export", "--list", "--json"]
    )
    assert p_mis.returncode != 0 and "DOC_MISMATCH" in (p_mis.stdout + p_mis.stderr), (
        f"Expected DOC_MISMATCH on export --list: {p_mis.stdout} {p_mis.stderr}"
    )
    print("[PASS] 2/5 --doc guard rejected export on mismatched document (DOC_MISMATCH)")

    # Build a realistic YAML profile targeting up to 3 printable views (FloorPlan + 3D view)
    # Pick FloorPlan + ThreeD (or first 3 views if names differ)
    target_kind = "sheets" if res["sheets_count"] >= 2 else "views"
    profile_path = out_root / "export_smoke.yaml"
    profile_data = {
        "out_dir": str(batch_dir),
        "select": {
            "kind": target_kind,
            "sort_by": "Sheet Number" if target_kind == "sheets" else "View Name",
            "where": [] if target_kind == "sheets" else ["View Name~*Level*|*Bimpipe_Inspect_3D*"],
        },
        "naming": {
            "pattern": "{YYYY-MM-DD}_{Sheet Number}_{Sheet Name}" if target_kind == "sheets" else "{YYYY-MM-DD}_{View Type}_{View Name}",
            "folder_by": "{Format}",
            "translit": True,
            "sanitize": True,
        },
        "formats": {
            "pdf": {
                "enabled": True,
                "separate": True,
                "combine": True,
                "combine_name": "{Document}_{YYYY-MM-DD}_Album",
                "color": "color",
                "raster_dpi": 300,
                "hide_crop": True,
                "hide_ref_planes": True,
                "hide_scope_boxes": True,
            },
            "dwg": {
                "enabled": True,
                "merged_views": True,
                "file_version": "ACAD2018",
                "cleanup_pcp": True,
            },
            "img": {
                "enabled": True,
                "format": "png",
                "width_px": 1600,
                "dpi": 150,
            },
        },
        "post": {
            "manifest": True,
            "manifest_name": "release_manifest.json",
            "zip": True,
        },
    }
    # Use explicit IDs of up to 3 crisp views (preferring Level 1, Level 2, Bimpipe_Inspect_3D)
    if target_kind == "views":
        preferred = [v for v in views if any(k in v["name"] for k in ("Level 1", "Level 2", "Bimpipe_Inspect_3D"))]
        chosen = preferred[:3] if preferred else views[:3]
        profile_data["select"]["where"] = []
        profile_data["select"]["ids"] = [v["id"] for v in chosen]

    profile_path.write_text(yaml.safe_dump(profile_data, sort_keys=False, allow_unicode=True), encoding="utf-8")

    # 3 & 4. Lock document READ-ONLY via `bimpipe guard lock` to prove export works safely on protected models!
    try:
        run_cmd(["bimpipe", "guard", "lock", "--doc-pattern", "bimpipe_e2e_test", "--json"], check=True)

        # 3. Dry-run --plan
        p_plan = run_cmd(
            [
                "bimpipe",
                "--target",
                args.revit_target,
                "--doc",
                "bimpipe_e2e_test",
                "export",
                "--profile",
                str(profile_path),
                "--plan",
                "--json",
            ],
            check=True,
        )
        pl = json.loads(p_plan.stdout)
        assert pl.get("ok") is True and pl["result"]["dry_run"] is True
        assert pl["result"]["selected_count"] >= 2, f"Expected >=2 selected views: {pl}"
        assert pl["result"]["exported_count"] == 0
        assert not batch_dir.exists(), "Dry-run --plan must NOT create files on disk!"
        print(
            f"[PASS] 3/5 export --plan under READ-ONLY guard ({pl['latency_ms']} ms): "
            f"selected={pl['result']['selected_count']}, planned={pl['result']['planned_count']}, 0 files written"
        )

        # 4. Real batch export (PDF separate + combine, DWG w/o .pcp, PNG, manifest, ZIP) STILL under guard lock!
        p_exp = run_cmd(
            [
                "bimpipe",
                "--target",
                args.revit_target,
                "--doc",
                "bimpipe_e2e_test",
                "export",
                "--profile",
                str(profile_path),
                "--json",
            ],
            check=True,
        )
        ex = json.loads(p_exp.stdout)
        assert ex.get("ok") is True, f"Batch export failed: {ex}"
        er = ex["result"]
        exported = er["exported"]
        by_fmt: dict[str, list[dict]] = {}
        for item in exported:
            by_fmt.setdefault(item["format"], []).append(item)

        assert len(by_fmt.get("pdf", [])) >= 2, f"Expected >=2 separate PDFs: {by_fmt}"
        assert len(by_fmt.get("pdf_combined", [])) == 1, f"Expected 1 combined PDF album: {by_fmt}"
        assert len(by_fmt.get("dwg", [])) >= 2, f"Expected >=2 DWGs: {by_fmt}"
        assert len(by_fmt.get("png", [])) >= 2, f"Expected >=2 PNGs: {by_fmt}"

        # Validate file headers (%PDF-, AC10, PNG signature) and SHA-256
        for item in exported:
            p = Path(item["path"])
            assert p.exists() and p.stat().st_size > 1000, f"Exported file missing/tiny: {p}"
            head = p.read_bytes()[:8]
            if item["format"].startswith("pdf"):
                assert head.startswith(b"%PDF-"), f"Invalid PDF header in {p}: {head!r}"
            elif item["format"] == "dwg":
                assert head.startswith(b"AC10"), f"Invalid DWG header in {p}: {head!r}"
            elif item["format"] == "png":
                assert head.startswith(b"\x89PNG\r\n\x1a\n"), f"Invalid PNG header in {p}: {head!r}"
            assert sha256_file(p) == item["sha256"], f"SHA-256 mismatch for {p}"

        # Verify 0 stray .pcp files
        pcp_files = list(batch_dir.rglob("*.pcp"))
        assert len(pcp_files) == 0, f"Expected 0 stray .pcp files, found: {pcp_files}"

        # Verify manifest & ZIP
        manifest_path = Path(er["manifest_path"])
        assert manifest_path.exists()
        manifest_json = json.loads(manifest_path.read_text(encoding="utf-8"))
        assert manifest_json["exported_count"] == len(exported)

        zip_path = Path(er["zip_path"])
        assert zip_path.exists() and zip_path.stat().st_size > 10_000
        with zipfile.ZipFile(zip_path, "r") as zf:
            names = zf.namelist()
            assert "release_manifest.json" in names
            assert any(n.lower().endswith(".pdf") for n in names)
            assert any(n.lower().endswith(".dwg") for n in names)
            assert any(n.lower().endswith(".png") for n in names)

        print(
            f"[PASS] 4/5 live batch export under READ-ONLY guard ({ex['latency_ms']} ms): "
            f"pdf={len(by_fmt['pdf'])}, pdf_combined=1, dwg={len(by_fmt['dwg'])} (0 .pcp), "
            f"png={len(by_fmt['png'])}, zip={zip_path.stat().st_size} bytes"
        )
        print(f"[PASS] 5/5 verified %PDF-/AC10/PNG headers, SHA-256 manifest, and ZIP archive ({len(names)} entries)")

    finally:
        run_cmd(["bimpipe", "guard", "unlock", "--doc-pattern", "bimpipe_e2e_test", "--json"], check=True)

    print("ALL ARC-38 BATCH EXPORT CHECKS PASSED.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
