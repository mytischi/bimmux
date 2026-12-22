#!/usr/bin/env python3
"""Live check of applying large and pre-populated models (ARC-119, ARC-127, ARC-128) in an EMPTY TEST project:
1. levels: an existing level of the same name is adopted, plan says so first, and a second owner is a conflict
2. batches: a large IR is committed in parts, and an interrupted apply goes on where it stopped, without duplicates
3. voids: one void cuts two solids of different materials, which keep their materials

Usage: python tests/live_apply_robustness_smoke.py --target pid:<n> --doc <title> [--walls 2500]
"""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
import time
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "adapters" / "py"))

from bimmux_py import Scene  # noqa: E402

failed: list[str] = []


def check(name: str, ok: bool, detail: Any = "") -> None:
    print(f"[{'PASS' if ok else 'FAIL'}] {name}{'' if ok else f': {detail}'}")
    if not ok:
        failed.append(name)


def walls(level: str, elevation: float, count: int) -> dict[str, Any]:
    sc = Scene(source_id="live-batches", units="mm")
    sc.add_level("many/L", elevation, name=level)
    for i in range(count):
        x, y = (i % 50) * 2000.0, 60000.0 + (i // 50) * 2000.0
        sc.add_wall(f"many/w{i:04d}", [x, y, elevation], [x + 1500, y, elevation], level, height=2500)
    return sc.to_dict()


def void_family() -> dict[str, Any]:
    def box(fid: str, x0: int, x1: int, void: bool = False, material: str | None = None) -> dict[str, Any]:
        y, z0, z1 = (100, 200, 400) if void else (200, 0, 600)
        form = {"id": fid, "kind": "box_extrusion", "is_void": void, "x0": str(x0), "x1": str(x1), "y0": str(-y), "y1": str(y), "z0": str(z0), "z1": str(z1)}
        return form | ({"material": material} if material else {})

    sc = Scene(source_id="live-voids", units="mm")
    sc.define("materials", {"name": "Live stone", "color_rgb": [120, 110, 100]})
    sc.define("materials", {"name": "Live metal", "color_rgb": [60, 70, 90]})
    sc.define("family_definitions", {
        "key": "live/void", "name": "Live void two materials", "category": "OST_GenericModel", "hosting": "level",
        "types": [{"key": "t", "name": "t", "values": {}}],
        "parametric": {"forms": [
            box("stone", -500, 0, material="Live stone"), box("metal", 0, 500, material="Live metal"), box("hole", -300, 300, void=True),
        ]},
    })
    sc.add_level("void/L", 9000.0, name="Live voids")
    sc.elements.append({
        "sync_key": "void/a", "kind": "family_instance", "family_ref": "live/void", "type_ref": "t",
        "family_name": "Live void two materials", "type_name": "t", "level": "Live voids", "location": [0, 40000, 9000],
        "extensions": {"ifc": {"class": "IfcColumn"}},
    })
    return sc.to_dict()


def main() -> None:
    sys.stdout.reconfigure(encoding="utf-8")
    ap = argparse.ArgumentParser()
    ap.add_argument("--target", required=True)
    ap.add_argument("--doc", required=True)
    ap.add_argument("--bimmux", default=str(ROOT / "target" / "release" / "bimmux.exe"))
    ap.add_argument("--walls", type=int, default=2500)
    a = ap.parse_args()
    base = [a.bimmux, "--json", "--target", a.target, "--doc", a.doc]

    def run(*cmd: str, ir: dict[str, Any] | None = None) -> dict[str, Any]:
        p = subprocess.run([*base, *cmd], input=json.dumps(ir) if ir else None, capture_output=True, text=True, encoding="utf-8")
        out = p.stdout.strip() or p.stderr.strip()
        try:
            return json.loads(out)
        except json.JSONDecodeError:
            raise SystemExit(f"{cmd} -> rc={p.returncode}\n{p.stdout[-1500:]}\n{p.stderr[-1500:]}")

    def summary(ir: dict[str, Any]) -> dict[str, Any]:
        return (run("plan", "-", ir=ir).get("result") or {}).get("summary", {})

    # 1. Levels
    native = [x for x in run("pull", "--catalog").get("levels", []) if not x["name"].startswith("Live ")]
    if native:
        name, elevation = native[0]["name"], float(native[0]["elevation_mm"])

        def one_level(source: str, dz: float) -> dict[str, Any]:
            sc = Scene(source_id=source, units="mm")
            sc.add_level(f"{source}/L", elevation + dz, name=name)
            return sc.to_dict()

        plan = run("plan", "-", ir=one_level("live-own", 100)).get("result") or {}
        change = (plan.get("changes") or [{}])[0]
        check("plan adopts the project's level and says how far it moves", change.get("action") == "adopt" and change.get("move_mm") == 100.0, change)
        done = run("apply", "-", ir=one_level("live-own", 0)).get("result") or {}
        check("apply adopts it", (done.get("summary") or {}).get("adopted") == 1, done)
        check("the next plan is empty", summary(one_level("live-own", 0)).get("noop") == 1)
        plan = run("plan", "-", ir=one_level("live-other", 0)).get("result") or {}
        res = run("apply", "-", ir=one_level("live-other", 0))
        said = json.dumps(res, ensure_ascii=False)
        check("a second owner is a conflict in plan and in apply", (plan.get("summary") or {}).get("conflict") == 1 and "LEVEL_NAME_CONFLICT" in said, said[:600])
    else:
        check("the project has an untracked level to adopt", False, "use a new empty project")

    # 2. Batches
    ir = walls("Live many", 12000.0, a.walls)
    p = subprocess.Popen([*base, "apply", "-", "--batch-seconds", "1"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, encoding="utf-8")
    p.stdin.write(json.dumps(ir))
    p.stdin.close()
    time.sleep(2.0)
    p.kill()
    p.wait()
    part = summary(ir)
    check("an interrupted apply leaves its finished parts", 0 < part.get("noop", 0) < a.walls, part)
    t = time.time()
    done = run("apply", "-", "--batch-seconds", "1", ir=ir)
    res = done.get("result") or {}
    s = res.get("summary") or {}
    check("the same command finishes the rest", bool(done.get("ok")) and s.get("created") == part.get("create"), done.get("error") or s)
    check("ordinary walls build without warnings", not done.get("warnings"), str(done.get("warnings"))[:600])
    check("one result for each element", len(res.get("results", [])) == a.walls + 1, len(res.get("results", [])))
    after = summary(ir)
    check("the next plan is empty", after.get("noop") == a.walls + 1, after)
    print(f"       {part.get('noop')} elements before the interruption, {s.get('created')} after it in {time.time() - t:.1f} s; batch: {res.get('batch')}")

    # 3. Voids
    done = run("apply", "-", ir=void_family())
    check("a void across two materials builds without warnings", bool(done.get("ok")) and not done.get("warnings"), done.get("error") or done.get("warnings"))
    check("the next plan is empty", summary(void_family()).get("noop") == 2)
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
