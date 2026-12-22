#!/usr/bin/env python3
"""Live check of a storefront with separate doors (curtain wall cells) in a scratch Revit document.

Usage: python tests/live_curtain_door_smoke.py --target pid:<n> [--bimmux path] [--doc title]
It writes only elements of source "live-storefront" and leaves them in the document for a visual check.
"""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "adapters" / "py"))

from bimmux_py import Scene  # noqa: E402

FRONT = "live/storefront"


def scene(step: str) -> dict[str, Any]:
    sc = Scene("live-storefront", schema_version="0.3")
    sc.define("materials", {"name": "SF frame", "color_rgb": [60, 60, 60]})
    sc.define("materials", {"name": "SF glass", "color_rgb": [150, 200, 220], "transparency": 60})
    sc.add_level("live/L1", 0.0, name="Storefront L1")
    columns, hinge, swing = [800.0, 1000.0, 1200.0], "start", "left"
    doors: list[dict[str, Any]] = []
    if step == "flipped":
        hinge, swing = "end", "right"
    if step == "wider":
        columns = [700.0, 1200.0, 1100.0]
    doors.append({"column": 1, "row": 0, "hinge": hinge, "swing": swing, "sync_key": "live/door-a"})
    if step == "two":
        columns = [800.0, 1000.0, 500.0, 700.0]
        doors.append({"column": 3, "row": 0, "hinge": "end", "sill": True, "sync_key": "live/door-b"})
    if step == "traded":
        columns = [800.0, 1000.0, 500.0, 700.0]
        doors = [
            {"column": 3, "row": 0, "sync_key": "live/door-a"},
            {"column": 1, "row": 0, "sync_key": "live/door-b"},
        ]
    if step == "none":
        doors = []
    # Off the axes, so that a swapped X/Y or start/end shows up.
    sc.add_storefront(
        FRONT, [20000, 5000, 0], [20000 + 3000 * 0.8, 5000 + 3000 * 0.6, 0], "Storefront L1",
        columns=columns, rows=[2150.0, 650.0], doors=doors, type_name="SF test",
        frame_material="SF frame", glass_material="SF glass", base_offset=100.0,
    )
    return sc.to_dict()


def run(cmd: list[str], ir: dict[str, Any]) -> dict[str, Any]:
    p = subprocess.run(cmd, input=json.dumps(ir), capture_output=True, text=True, encoding="utf-8")
    try:
        return json.loads(p.stdout)
    except json.JSONDecodeError as exc:
        raise SystemExit(f"{' '.join(cmd)} -> rc={p.returncode}\n{p.stdout[-2000:]}\n{p.stderr[-2000:]}") from exc


def main() -> None:
    sys.stdout.reconfigure(encoding="utf-8")
    ap = argparse.ArgumentParser()
    ap.add_argument("--target", required=True)
    ap.add_argument("--doc")
    ap.add_argument("--bimmux", default=str(ROOT / "target" / "release" / "bimmux.exe"))
    ap.add_argument("--step", action="append", help="run only these steps")
    ap.add_argument("--verbose", action="store_true")
    a = ap.parse_args()
    base = [a.bimmux, "--json", "--target", a.target] + (["--doc", a.doc] if a.doc else [])

    ids: dict[str, int] = {}
    failed = 0
    for step in a.step or ["first", "flipped", "wider", "two", "traded", "none", "first"]:
        ir = scene(step)
        res = run([*base, "apply", "-", "--prune"], ir)
        plan = run([*base, "plan", "-", "--prune"], ir)
        if a.verbose:
            print(json.dumps(res, ensure_ascii=False, indent=1)[:6000])
        done, plan_done = res.get("result") or {}, plan.get("result") or {}
        items = {r.get("sync_key"): r for r in done.get("results", [])}
        now = {k: r.get("element_id") for k, r in items.items() if r.get("action") != "deleted"}
        problems = [w for w in res.get("warnings", []) if w.get("source") not in ("placement_verifier",)]
        # The API cannot put a border mullion back: without the door its sill is missing, and the user must be told.
        expected = ["CURTAIN_BORDER_MULLION_NOT_RESTORED"] if step == "none" else []
        told = [w.get("code") for w in problems if w.get("code") in expected]
        problems = [w for w in problems if w.get("code") not in expected] + [
            {"code": "MISSING_WARNING", "message": c} for c in expected if c not in told and not a.step
        ]
        actions = {k: r.get("action") for k, r in items.items()}
        summary = plan_done.get("summary", {})
        again = sum(int(summary.get(k, 0) or 0) for k in ("create", "update", "delete", "recreate"))
        moved = [k for k in ids if k in now and ids[k] != now[k] and step not in ("traded",)]
        ok = bool(res.get("ok") and plan.get("ok") and items) and not problems and not moved and again == 0
        failed += not ok
        print(f"[{'PASS' if ok else 'FAIL'}] {step}: {actions} ids={now}")
        for w in problems:
            print("   warning:", w.get("code"), w.get("message"))
        if moved:
            print("   changed ids:", moved)
        if again:
            print("   second plan is not empty:", summary)
        if not items:
            print(json.dumps(res.get("error"), ensure_ascii=False)[:1500])
        ids.update(now)
        for gone in [k for k in ids if k not in now]:
            ids.pop(gone)
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
