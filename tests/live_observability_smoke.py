"""Live E2E smoke test for ARC-40: Structured Observability, Audit Logging & Agent-Actionable Errors.

Verifies on a running Revit instance:
  1. Instant client-side pre-flight IR validation (SHORT_CURVE & UNCLOSED_LOOP, exit_code=2, JSONPath + hint).
  2. Structured JSON error envelope on DOC_MISMATCH (exit_code=4, req_id, retryable=False, hint, context).
  3. Structured JSON error envelope on READ_ONLY_GUARD (lock -> apply rejected -> unlock).
  4. Live partial apply failure returning MISSING_TYPE & MISSING_LEVEL with real context.available[] & hint (exit_code=5).
  5. Unified audit log (%LOCALAPPDATA%\\bimpipe\\events.jsonl) & `bimpipe logs` CLI filters (--tail, --errors, --method, --since, --daemon).

Usage:
  python tests/live_observability_smoke.py --revit-target 2024 --doc bimpipe_e2e_test
"""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from typing import Any


def run_bimpipe(args: list[str]) -> tuple[int, dict[str, Any], str, float]:
    t0 = time.perf_counter()
    proc = subprocess.run(
        ["bimpipe"] + args,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    elapsed_ms = (time.perf_counter() - t0) * 1000.0
    stdout = proc.stdout.strip()
    stderr = proc.stderr.strip()
    data: dict[str, Any] = {}
    if stdout:
        try:
            data = json.loads(stdout)
        except json.JSONDecodeError:
            data = {"_raw_stdout": stdout}
    return proc.returncode, data, stderr, elapsed_ms


def write_json(path: Path, payload: dict[str, Any]) -> None:
    path.write_text(json.dumps(payload, ensure_ascii=False, indent=2), encoding="utf-8")


def main() -> int:
    parser = argparse.ArgumentParser(description="Live E2E test for ARC-40 observability & agent-actionable errors.")
    parser.add_argument("--revit-target", default="2024", help="Revit year or pid (default: 2024)")
    parser.add_argument("--doc", default="bimpipe_e2e_test", help="Expected active Revit document title")
    args = parser.parse_args()

    target = args.revit_target
    doc = args.doc
    passed = 0
    total = 5

    with tempfile.TemporaryDirectory(prefix="bimpipe_arc40_") as tmp:
        tmp_dir = Path(tmp)

        # ------------------------------------------------------------------
        # 1. Pre-flight IR geometry validation (SHORT_CURVE & UNCLOSED_LOOP)
        # ------------------------------------------------------------------
        print("[1/5] Pre-flight IR geometry validation (SHORT_CURVE & UNCLOSED_LOOP)...")
        short_ir = tmp_dir / "short_curve.ir.json"
        write_json(short_ir, {
            "schema_version": "0.1",
            "units": "mm",
            "source": {"app": "test", "id": "arc40-preflight"},
            "elements": [{
                "sync_key": "arc40:short-wall",
                "kind": "wall",
                "level": "Level 1",
                "curve": {"type": "line", "start": [0, 0, 0], "end": [0.3, 0, 0]},
                "height": 3000,
            }],
        })
        rc1, d1, err1, ms1 = run_bimpipe(["--target", target, "--json", "plan", str(short_ir)])
        assert rc1 == 2, f"Expected exit_code=2 for SHORT_CURVE, got {rc1}: {d1} / {err1}"
        assert d1.get("ok") is False, f"Expected ok=False: {d1}"
        assert d1.get("error", {}).get("code") == "SHORT_CURVE", f"Wrong error code: {d1}"
        assert d1.get("error", {}).get("retryable") is False
        assert d1.get("error", {}).get("hint"), f"Missing hint: {d1}"
        assert "$.elements[0]" in str(d1.get("error", {}).get("context", {}).get("path", "")), f"Missing JSONPath: {d1}"

        unclosed_ir = tmp_dir / "unclosed_loop.ir.json"
        write_json(unclosed_ir, {
            "schema_version": "0.1",
            "units": "mm",
            "source": {"app": "test", "id": "arc40-preflight"},
            "elements": [{
                "sync_key": "arc40:open-floor",
                "kind": "floor",
                "level": "Level 1",
                "boundary": [
                    {"type": "line", "start": [0, 0, 0], "end": [4000, 0, 0]},
                    {"type": "line", "start": [4000, 0, 0], "end": [4000, 3000, 0]},
                    {"type": "line", "start": [4000, 3000, 0], "end": [0, 2000, 0]},
                ],
            }],
        })
        rc2, d2, err2, ms2 = run_bimpipe(["--target", target, "--json", "plan", str(unclosed_ir)])
        assert rc2 == 2, f"Expected exit_code=2 for UNCLOSED_LOOP, got {rc2}: {d2} / {err2}"
        assert d2.get("error", {}).get("code") == "UNCLOSED_LOOP", f"Wrong error code: {d2}"
        assert float(d2.get("error", {}).get("context", {}).get("gap_mm", 0)) > 100.0
        assert d2.get("error", {}).get("hint")
        print(f"      PASS: SHORT_CURVE ({ms1:.0f} ms) & UNCLOSED_LOOP ({ms2:.0f} ms, gap={d2['error']['context']['gap_mm']} mm)")
        passed += 1

        # ------------------------------------------------------------------
        # 2. Structured JSON error envelope on DOC_MISMATCH
        # ------------------------------------------------------------------
        print("[2/5] Structured JSON error envelope on DOC_MISMATCH...")
        rc, d_mis, err, ms = run_bimpipe([
            "--target", target, "--doc", "WRONG_NONEXISTENT_DOC_XYZ", "--json", "pull", "--catalog"
        ])
        assert rc == 4, f"Expected exit_code=4 for DOC_MISMATCH, got {rc}: {d_mis} / {err}"
        assert d_mis.get("ok") is False
        assert str(d_mis.get("req_id", "")).startswith("cli-"), f"Expected cli-* req_id: {d_mis}"
        err_obj = d_mis.get("error", {})
        assert err_obj.get("code") == "DOC_MISMATCH", f"Wrong error code: {d_mis}"
        assert err_obj.get("retryable") is False
        assert err_obj.get("hint"), f"Missing hint: {d_mis}"
        assert doc.lower() in str(err_obj.get("context", {}).get("active_document", "")).lower(), f"Bad context: {d_mis}"
        mismatch_req_id = d_mis["req_id"]
        print(f"      PASS: DOC_MISMATCH req_id={mismatch_req_id} ({ms:.0f} ms), active={err_obj['context']['active_document']}")
        passed += 1

        # ------------------------------------------------------------------
        # 3. Structured JSON error envelope on READ_ONLY_GUARD
        # ------------------------------------------------------------------
        print("[3/5] Structured JSON error envelope on READ_ONLY_GUARD...")
        valid_small_ir = tmp_dir / "valid_noop.ir.json"
        write_json(valid_small_ir, {
            "schema_version": "0.1",
            "units": "mm",
            "source": {"app": "test", "id": "arc40-guard-test"},
            "elements": [],
        })
        try:
            rc_lk, _, _, _ = run_bimpipe(["guard", "lock", "--doc-pattern", doc, "--json"])
            assert rc_lk == 0
            rc_ro, d_ro, err_ro, ms_ro = run_bimpipe([
                "--target", target, "--doc", doc, "--json", "apply", str(valid_small_ir)
            ])
            assert rc_ro == 4, f"Expected exit_code=4 for READ_ONLY_GUARD, got {rc_ro}: {d_ro} / {err_ro}"
            assert d_ro.get("error", {}).get("code") == "READ_ONLY_GUARD", f"Wrong code: {d_ro}"
            assert d_ro.get("error", {}).get("retryable") is False
            assert "guard unlock" in str(d_ro.get("error", {}).get("hint", "")).lower(), f"Hint missing unlock guidance: {d_ro}"
            print(f"      PASS: READ_ONLY_GUARD blocked apply ({ms_ro:.0f} ms) with actionable unlock hint")
            passed += 1
        finally:
            run_bimpipe(["guard", "unlock", "--doc-pattern", doc, "--json"])

        # ------------------------------------------------------------------
        # 4. Live partial apply -> MISSING_TYPE & MISSING_LEVEL with available[]
        # ------------------------------------------------------------------
        print("[4/5] Live partial apply -> MISSING_TYPE & MISSING_LEVEL with context.available[]...")
        missing_ir = tmp_dir / "missing_refs.ir.json"
        write_json(missing_ir, {
            "schema_version": "0.1",
            "units": "mm",
            "source": {"app": "test", "id": "arc40-missing-refs"},
            "elements": [
                {
                    "sync_key": "arc40:bad-type-wall",
                    "kind": "wall",
                    "level": "Level 1",
                    "type_name": "NONEXISTENT_WALL_TYPE_999",
                    "curve": {"type": "line", "start": [0, 0, 0], "end": [3000, 0, 0]},
                    "height": 3000,
                },
                {
                    "sync_key": "arc40:bad-level-wall",
                    "kind": "wall",
                    "level": "Level_999_Ghost",
                    "curve": {"type": "line", "start": [0, 3000, 0], "end": [3000, 3000, 0]},
                    "height": 3000,
                },
            ],
        })
        rc_ap, d_ap, err_ap, ms_ap = run_bimpipe([
            "--target", target, "--doc", doc, "--json", "apply", str(missing_ir)
        ])
        assert rc_ap == 5, f"Expected exit_code=5 (EXIT_PARTIAL), got {rc_ap}: {d_ap} / {err_ap}"
        assert d_ap.get("ok") is True
        apply_req_id = d_ap.get("id")
        assert str(apply_req_id).startswith("cli-"), f"Expected cli-* req_id on apply response: {d_ap}"
        summary = d_ap.get("result", {}).get("summary", {})
        assert summary.get("failed") == 2, f"Expected 2 failed items: {summary}"

        by_key = {r["sync_key"]: r for r in d_ap["result"]["results"]}
        bad_type = by_key["arc40:bad-type-wall"]
        bad_lvl = by_key["arc40:bad-level-wall"]
        assert bad_type.get("error_code") == "MISSING_TYPE", f"Expected MISSING_TYPE: {bad_type}"
        assert bad_type.get("hint") and "fallback-types" in bad_type["hint"].lower(), f"Bad hint: {bad_type}"
        avail_types = bad_type.get("context", {}).get("available", [])
        assert isinstance(avail_types, list) and len(avail_types) > 0, f"Expected non-empty available types: {bad_type}"

        assert bad_lvl.get("error_code") == "MISSING_LEVEL", f"Expected MISSING_LEVEL: {bad_lvl}"
        assert bad_lvl.get("hint") and "available" in bad_lvl["hint"].lower(), f"Bad hint: {bad_lvl}"
        avail_lvls = bad_lvl.get("context", {}).get("available", [])
        assert isinstance(avail_lvls, list) and len(avail_lvls) > 0, f"Expected non-empty available levels: {bad_lvl}"

        print(
            f"      PASS: Partial apply ({ms_ap:.0f} ms, req_id={apply_req_id}): "
            f"MISSING_TYPE (available={len(avail_types)} wall types) & "
            f"MISSING_LEVEL (available={avail_lvls})"
        )
        passed += 1

        # ------------------------------------------------------------------
        # 5. Unified events.jsonl audit trail & `bimpipe logs` CLI filters
        # ------------------------------------------------------------------
        print("[5/5] Unified events.jsonl audit trail & `bimpipe logs` filters...")
        rc_l1, d_l1, _, _ = run_bimpipe(["logs", "--tail", "30", "--json"])
        assert rc_l1 == 0 and d_l1.get("ok") is True, f"logs failed: {d_l1}"
        entries = d_l1.get("entries", [])
        req_ids = {e.get("req_id") for e in entries}
        assert mismatch_req_id in req_ids, f"DOC_MISMATCH req_id {mismatch_req_id} missing from events.jsonl"
        assert apply_req_id in req_ids, f"apply req_id {apply_req_id} missing from events.jsonl"

        apply_ev = next(e for e in entries if e.get("req_id") == apply_req_id)
        assert set(apply_ev.get("failed_keys", [])) == {"arc40:bad-type-wall", "arc40:bad-level-wall"}, f"Bad failed_keys: {apply_ev}"
        assert apply_ev.get("warnings_count", 0) >= 2

        cli_codes = {e.get("error_code") for e in entries if e.get("source") == "cli"}
        assert "SHORT_CURVE" in cli_codes and "UNCLOSED_LOOP" in cli_codes, f"CLI preflight errors missing: {cli_codes}"

        rc_le, d_le, _, _ = run_bimpipe(["logs", "--errors", "--since", "1h", "--json"])
        assert rc_le == 0 and d_le.get("count", 0) >= 4, f"logs --errors --since 1h unexpected: {d_le}"
        for ev in d_le["entries"]:
            assert (
                ev.get("ok") is False
                or int(ev.get("warnings_count", 0)) > 0
                or len(ev.get("failed_keys", [])) > 0
            ), f"Non-error entry returned by --errors: {ev}"

        rc_lm, d_lm, _, _ = run_bimpipe(["logs", "--method", "apply", "--json"])
        assert rc_lm == 0 and d_lm.get("count", 0) >= 1
        assert all(str(ev.get("method", "")).lower() == "apply" for ev in d_lm["entries"])

        rc_ld, d_ld, _, _ = run_bimpipe(["logs", "--daemon", "--tail", "10", "--json"])
        assert rc_ld == 0 and d_ld.get("count", 0) > 0, f"logs --daemon empty: {d_ld}"

        print(
            f"      PASS: events.jsonl has daemon + CLI entries ({d_l1['count']} recent, "
            f"{d_le['count']} error/warn in 1h, {d_ld['count']} daemon.log lines)"
        )
        passed += 1

    print(f"\nALL {passed}/{total} LIVE OBSERVABILITY & ERROR-HANDLING CHECKS PASSED!")
    return 0


if __name__ == "__main__":
    sys.exit(main())
