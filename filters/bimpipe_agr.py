#!/usr/bin/env python3
"""bimpipe-agr: Moscow AGR / MSSK parameter readiness UNIX filter (bridges to ARC-24 agr-check)."""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path
from typing import Any

# Minimal baseline MSSK code hints by IR kind (concept pre-enrichment; full validation belongs to ARC-24 agr-check + agr-mcp)
DEFAULT_MSSK_HINT: dict[str, str] = {
    "wall": "02.01.00.00",
    "floor": "02.02.00.00",
    "roof": "02.03.00.00",
    "column": "02.04.00.00",
    "beam": "02.05.00.00",
}

MSSK_PATTERN = re.compile(r"^\d{2}(\.\d{2}){2,4}$")


def main() -> int:
    parser = argparse.ArgumentParser(
        prog="bimpipe-agr",
        description="AGR / RUS_* / MSSK parameter readiness UNIX filter over Scene/BIM IR v0.1.",
    )
    parser.add_argument("input", nargs="?", default="-", help="Input Scene/BIM IR JSON file or '-' for stdin")
    parser.add_argument("-o", "--out", help="Write enriched IR JSON to file instead of stdout")
    parser.add_argument("--stage", default="АГР", help="Default RUS_Stage value when --enrich is set")
    parser.add_argument("--enrich", action="store_true", help="Pre-populate missing RUS_Stage / MSSK hint parameters")
    parser.add_argument("--fail-on", choices=["none", "fail", "warn"], default="none")
    args = parser.parse_args()

    if args.input and args.input != "-":
        raw = Path(args.input).read_text(encoding="utf-8")
    else:
        sys.stdin.reconfigure(encoding="utf-8")
        raw = sys.stdin.read()

    doc = json.loads(raw)
    elements = doc.get("elements") or []
    ok_c = warn_c = fail_c = 0

    for el in elements:
        kind = (el.get("kind") or "").lower()
        if kind in ("level", "grid"):
            continue

        params = el.setdefault("parameters", {})
        missing: list[str] = []

        if not params.get("RUS_Stage"):
            if args.enrich:
                params["RUS_Stage"] = args.stage
            else:
                missing.append("RUS_Stage")

        mssk = str(params.get("RUS_MSSK_Code") or params.get("МССК") or "").strip()
        if not mssk:
            if args.enrich and kind in DEFAULT_MSSK_HINT:
                params["RUS_MSSK_Code"] = DEFAULT_MSSK_HINT[kind]
                mssk = params["RUS_MSSK_Code"]
            else:
                missing.append("RUS_MSSK_Code")
        elif not MSSK_PATTERN.match(mssk):
            missing.append(f"RUS_MSSK_Code(invalid:{mssk})")

        if not el.get("type_name") and kind in ("wall", "floor", "roof", "column", "beam"):
            missing.append("type_name")

        if not missing:
            status = "ok"
            ok_c += 1
            msg = f"AGR parameter readiness OK (RUS_Stage={params.get('RUS_Stage')}, MSSK={mssk})."
            rgb = [76, 183, 130]
        else:
            status = "warn"
            warn_c += 1
            msg = f"AGR pre-check missing: {', '.join(missing)}. Run agr-mcp/agr-check (ARC-24) for full IDS validation."
            rgb = [245, 166, 35]

        el.setdefault("annotations", []).append(
            {
                "filter": "bimpipe-agr",
                "domain": "agr",
                "status": status,
                "metrics": {"missing_count": len(missing), "missing": ", ".join(missing)},
                "message": msg,
                "color_rgb": rgb,
            }
        )

    doc.setdefault("diagnostics", []).append(
        {
            "filter": "bimpipe-agr",
            "level": "warn" if warn_c > 0 else "info",
            "code": "AGR_PRECHECK_SUMMARY",
            "message": f"AGR parameter readiness: {ok_c} ok, {warn_c} warn, {fail_c} fail (enrich={args.enrich}).",
            "metrics": {"ok": ok_c, "warn": warn_c, "fail": fail_c, "enriched": args.enrich},
        }
    )

    print(f"[bimpipe-agr] ok={ok_c} warn={warn_c} fail={fail_c} (enrich={args.enrich})", file=sys.stderr)

    out_text = json.dumps(doc, ensure_ascii=False, indent=2 if args.out else None)
    if args.out:
        Path(args.out).write_text(out_text, encoding="utf-8")
    else:
        sys.stdout.reconfigure(encoding="utf-8")
        print(out_text)

    if args.fail_on == "fail" and fail_c > 0:
        return 2
    if args.fail_on == "warn" and (fail_c > 0 or warn_c > 0):
        return 2
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
