#!/usr/bin/env python3
"""End-to-end live integration test for bimpipe CLI + C# Revit Daemon."""

from __future__ import annotations

import copy
import json
import subprocess
import sys
import tempfile
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[1]
BIMPIPE_EXE = REPO_ROOT / "cli" / "target" / "release" / "bimpipe.exe"
SIMPLE_BOX = REPO_ROOT / "schema" / "examples" / "simple-box.ir.json"
DEFAULT_TEMPLATE = Path(r"C:\ProgramData\Autodesk\RVT 2024\Templates\Default_M_ENU.rte")


def run_cli(args: list[str], stdin_json: dict | None = None, expect_codes: tuple[int, ...] = (0,)) -> tuple[int, dict]:
    cmd = [str(BIMPIPE_EXE), *args]
    stdin_bytes = json.dumps(stdin_json).encode("utf-8") if stdin_json is not None else None
    proc = subprocess.run(cmd, input=stdin_bytes, capture_output=True, check=False)
    stdout = proc.stdout.decode("utf-8", errors="replace").strip()
    stderr = proc.stderr.decode("utf-8", errors="replace").strip()
    if proc.returncode not in expect_codes:
        raise AssertionError(
            f"Command {args} exited {proc.returncode} (expected {expect_codes})\n"
            f"STDOUT: {stdout}\nSTDERR: {stderr}"
        )
    data = json.loads(stdout) if stdout else {}
    return proc.returncode, data


def main() -> int:
    target_arg = ["--target", sys.argv[1] if len(sys.argv) > 1 else "2024"]
    assert BIMPIPE_EXE.exists(), f"Missing {BIMPIPE_EXE}"

    # 1. Ping & Info
    _, ping = run_cli([*target_arg, "ping", "--json"])
    assert ping["ok"] is True
    print(f"[1/7] ping OK ({ping['latency_ms']} ms) pid={ping['result']['pid']} revit={ping['result']['revit_version']}")

    # 2. Create and activate clean test project
    test_rvt = Path(tempfile.gettempdir()) / "bimpipe_e2e_test.rvt"
    new_args = [*target_arg, "doc", "new", "--save", str(test_rvt), "--json"]
    if DEFAULT_TEMPLATE.exists():
        new_args.extend(["--template", str(DEFAULT_TEMPLATE)])
    _, doc_res = run_cli(new_args)
    assert doc_res["ok"] is True
    print(f"[2/7] doc new OK -> {doc_res['result']['path']}")

    # 3. Pull catalog
    _, catalog = run_cli([*target_arg, "pull", "--catalog"])
    assert catalog["levels_count"] >= 1
    assert catalog["wall_types_count"] >= 1
    assert catalog["floor_types_count"] >= 1
    print(
        f"[3/7] pull --catalog OK: {catalog['levels_count']} levels, "
        f"{catalog['wall_types_count']} wall types, {catalog['floor_types_count']} floor types, "
        f"{catalog['family_symbols_count']} family symbols"
    )

    # 4. Plan & Apply simple-box.ir.json via UNIX stdin pipe
    ir = json.loads(SIMPLE_BOX.read_text(encoding="utf-8"))
    code, plan1 = run_cli(
        [*target_arg, "plan", "-", "--fallback-types", "--detailed-exitcode", "--json"],
        stdin_json=ir,
        expect_codes=(2,),
    )
    assert code == 2
    assert plan1["result"]["summary"]["create"] == 10
    print(f"[4/7] plan (stdin) OK: +{plan1['result']['summary']['create']} create (exit=2 as expected)")

    _, apply1 = run_cli(
        [*target_arg, "apply", "-", "--fallback-types", "--json"],
        stdin_json=ir,
    )
    s1 = apply1["result"]["summary"]
    assert s1["failed"] == 0, f"Apply 1 had failures: {apply1}"
    assert s1["created"] + s1["updated"] == 10
    by_key_1 = {r["sync_key"]: r for r in apply1["result"]["results"]}
    south_wall_id_1 = by_key_1["core/wall/south"]["element_id"]
    print(
        f"      apply #1 OK ({apply1['latency_ms']} ms): +{s1['created']} created, ~{s1['updated']} updated, "
        f"!{s1['failed']} failed | core/wall/south ElementId={south_wall_id_1}"
    )

    # 5. Idempotent re-apply (must skip all 10)
    _, apply2 = run_cli(
        [*target_arg, "apply", "-", "--fallback-types", "--json"],
        stdin_json=ir,
    )
    s2 = apply2["result"]["summary"]
    assert s2["created"] == 0 and s2["updated"] == 0 and s2["recreated"] == 0 and s2["deleted"] == 0 and s2["skipped"] == 10, (
        f"Idempotency failed: {s2}"
    )
    print(f"[5/7] idempotent apply #2 OK ({apply2['latency_ms']} ms): 0 changes, 10 skipped!")

    # 6. In-place wall update + inline-mesh DirectShape
    ir_v2 = copy.deepcopy(ir)
    for el in ir_v2["elements"]:
        if el["sync_key"] == "core/wall/south":
            el["curve"]["end"] = [14000, 0, 0]
            el.setdefault("parameters", {})["Comments"] = "Updated in-place by bimpipe"

    ir_v2["elements"].append(
        {
            "sync_key": "massing/canopy_mesh",
            "kind": "direct_shape",
            "name": "Canopy Mesh Test",
            "category": "OST_GenericModel",
            "mesh": {
                "vertices": [
                    [0, -2000, 3600],
                    [6000, -2000, 3600],
                    [6000, 0, 3900],
                    [0, 0, 3900],
                ],
                "faces": [[0, 1, 2], [0, 2, 3]],
            },
        }
    )

    _, plan2 = run_cli([*target_arg, "plan", "-", "--fallback-types", "--json"], stdin_json=ir_v2)
    ps2 = plan2["result"]["summary"]
    assert ps2["create"] == 1 and ps2["update"] == 1 and ps2["noop"] == 9, f"Unexpected plan2: {ps2}"

    _, apply3 = run_cli([*target_arg, "apply", "-", "--fallback-types", "--json"], stdin_json=ir_v2)
    s3 = apply3["result"]["summary"]
    assert s3["failed"] == 0 and s3["created"] == 1 and s3["updated"] == 1 and s3["skipped"] == 9, f"Unexpected apply3: {apply3}"
    by_key_3 = {r["sync_key"]: r for r in apply3["result"]["results"]}
    south_wall_id_3 = by_key_3["core/wall/south"]["element_id"]
    assert south_wall_id_3 == south_wall_id_1, f"Wall ElementId changed! {south_wall_id_1} -> {south_wall_id_3}"
    assert by_key_3["core/wall/south"]["action"] == "updated_in_place"
    assert by_key_3["massing/canopy_mesh"]["action"] == "created"
    print(
        f"[6/7] in-place update + DirectShape mesh OK: core/wall/south kept ElementId={south_wall_id_3}, "
        f"massing/canopy_mesh ElementId={by_key_3['massing/canopy_mesh']['element_id']}"
    )

    # 7. Prune orphaned element + save + pull --tracked-only
    ir_v3 = copy.deepcopy(ir_v2)
    ir_v3["elements"] = [e for e in ir_v3["elements"] if e["sync_key"] != "struct/col/C1"]
    _, apply4 = run_cli([*target_arg, "apply", "-", "--prune", "--fallback-types", "--json"], stdin_json=ir_v3)
    s4 = apply4["result"]["summary"]
    assert s4["deleted"] == 1 and s4["skipped"] == 10 and s4["failed"] == 0, f"Unexpected prune apply4: {apply4}"

    _, save_res = run_cli([*target_arg, "doc", "save", "--json"])
    assert save_res["ok"] is True

    _, pulled = run_cli([*target_arg, "pull", "--tracked-only"])
    pulled_keys = {e["sync_key"] for e in pulled["elements"]}
    assert "core/wall/south" in pulled_keys
    assert "massing/canopy_mesh" in pulled_keys
    assert "struct/col/C1" not in pulled_keys
    south_pulled = next(e for e in pulled["elements"] if e["sync_key"] == "core/wall/south")
    assert south_pulled["parameters"].get("Comments") == "Updated in-place by bimpipe"
    assert abs(south_pulled["curve"]["end"][0] - 14000.0) < 0.5, f"Unexpected wall end: {south_pulled['curve']['end']}"
    slab_pulled = next(e for e in pulled["elements"] if e["sync_key"] == "slab/L02")
    assert len(slab_pulled.get("openings", [])) == 1, f"Expected 1 slab opening, got: {slab_pulled}"
    print(
        f"[7/7] prune (-1) + doc save + pull --tracked-only OK: {len(pulled['elements'])} tracked elements "
        f"verified (updated wall end={south_pulled['curve']['end']}, slab openings=1, Comments='{south_pulled['parameters'].get('Comments')}')"
    )

    print("\nALL 7 LIVE REVIT E2E CHECKS PASSED!")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
