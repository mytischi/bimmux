#!/usr/bin/env python3
"""Optional regional UNIX plugin: Moscow AGR / RUS_* / MSSK parameter readiness filter.

Not bundled into core `bimmux.exe` and not installed by default. Install as an opt-in
git-style plugin (`bimmux-agr.cmd` -> `bimmux agr ...`) or invoke directly with custom
rules (`--rules <path.json>`). Stdlib-only (zero external pip dependencies).
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path
from typing import Any

DEFAULT_RULES_PATH = Path(__file__).resolve().parent / "agr-rules.json"


def _configure_stdio() -> None:
    for stream in (sys.stdin, sys.stdout, sys.stderr):
        if hasattr(stream, "reconfigure"):
            try:
                stream.reconfigure(encoding="utf-8")
            except Exception:
                pass


def load_rules(path: Path | None) -> dict[str, Any]:
    target = path or DEFAULT_RULES_PATH
    return json.loads(target.read_text(encoding="utf-8"))


def is_valid_mssk(code: str, seg_min: int, seg_max: int) -> bool:
    pat = rf"^\d{{2}}(\.\d{{2}}){{{max(0, seg_min - 1)},{max(0, seg_max - 1)}}}$"
    return bool(re.match(pat, code))


def agr_check(doc: dict[str, Any], rules: dict[str, Any], stage: str | None, enrich: bool) -> dict[str, Any]:
    default_stage = (stage or "").strip() or str(rules.get("default_stage", "АГР"))
    seg_min = int(rules.get("mssk_segment_min", 3))
    seg_max = int(rules.get("mssk_segment_max", 5))
    hints: dict[str, str] = {str(k).lower(): str(v) for k, v in (rules.get("default_mssk_hints") or {}).items()}
    type_req = {str(k).lower() for k in (rules.get("type_name_required_kinds") or [])}
    skip_kinds = {str(k).lower() for k in (rules.get("skip_kinds") or ["level", "grid"])}

    ok_c = 0
    warn_c = 0
    fail_c = 0

    for el in doc.get("elements") or []:
        if not isinstance(el, dict):
            continue
        kind = str(el.get("kind") or "").lower()
        if kind in skip_kinds:
            continue

        params = el.setdefault("parameters", {})
        if not isinstance(params, dict):
            params = {}
            el["parameters"] = params

        if enrich:
            if not str(params.get("RUS_Stage") or "").strip():
                params["RUS_Stage"] = default_stage
            if not str(params.get("RUS_MSSK_Code") or "").strip() and kind in hints:
                params["RUS_MSSK_Code"] = hints[kind]

        missing: list[str] = []
        stage_val = str(params.get("RUS_Stage") or "").strip()
        if not stage_val:
            missing.append("RUS_Stage")

        mssk_val = str(params.get("RUS_MSSK_Code") or "").strip()
        if not mssk_val:
            missing.append("RUS_MSSK_Code")
        elif not is_valid_mssk(mssk_val, seg_min, seg_max):
            missing.append(f"RUS_MSSK_Code(invalid:{mssk_val})")

        if kind in type_req and not str(el.get("type_name") or "").strip():
            missing.append("type_name")

        if missing:
            warn_c += 1
            status = "warn"
            color = [230, 170, 50]
            msg = f"AGR pre-check missing: {', '.join(missing)}. Run agr-mcp/agr-check (ARC-24) for full IDS validation."
        else:
            ok_c += 1
            status = "ok"
            color = [80, 180, 110]
            msg = f"AGR params present (Stage={stage_val}, MSSK={mssk_val})."

        anns = el.setdefault("annotations", [])
        if isinstance(anns, list):
            anns.append(
                {
                    "filter": "bimmux-agr",
                    "domain": "agr",
                    "status": status,
                    "message": msg,
                    "color_rgb": color,
                    "metrics": {
                        "missing_count": len(missing),
                        "missing": ", ".join(missing),
                        "stage": stage_val,
                        "mssk_code": mssk_val,
                    },
                }
            )

    diags = doc.setdefault("diagnostics", [])
    if isinstance(diags, list):
        diags.append(
            {
                "filter": "bimmux-agr",
                "level": "warn" if (warn_c or fail_c) else "info",
                "code": "AGR_PRECHECK_SUMMARY",
                "message": f"AGR pre-check: {ok_c} ok, {warn_c} warn, {fail_c} fail (enrich={str(enrich).lower()}).",
                "metrics": {"ok": ok_c, "warn": warn_c, "fail": fail_c, "enriched": enrich},
            }
        )

    return {"ok": ok_c, "warn": warn_c, "fail": fail_c, "enriched": enrich}


def main(argv: list[str] | None = None) -> int:
    _configure_stdio()
    parser = argparse.ArgumentParser(
        prog="bimmux-agr",
        description="Optional regional Moscow AGR / RUS_* / MSSK parameter readiness filter over Scene/BIM IR.",
    )
    parser.add_argument("input", nargs="?", default="-", help="Input Scene/BIM IR JSON file or '-' for stdin")
    parser.add_argument("-o", "--out", help="Write enriched IR JSON to file instead of stdout")
    parser.add_argument("--stage", default=None, help="Default RUS_Stage value when --enrich is set")
    parser.add_argument("--enrich", action="store_true", help="Pre-populate missing RUS_Stage / MSSK hint parameters")
    parser.add_argument("--rules", default=None, help="Custom AGR rules JSON file (defaults to extras/agr/agr-rules.json)")
    parser.add_argument("--fail-on", choices=["none", "fail", "warn"], default="none")
    args = parser.parse_args(argv)

    rules = load_rules(Path(args.rules) if args.rules else None)
    raw = sys.stdin.read() if args.input == "-" else Path(args.input).read_text(encoding="utf-8")
    doc = json.loads(raw)

    rep = agr_check(doc, rules, stage=args.stage, enrich=args.enrich)
    sys.stderr.write(
        f"[bimmux-agr] ok={rep['ok']} warn={rep['warn']} fail={rep['fail']} (enrich={str(rep['enriched']).lower()})\n"
    )
    sys.stderr.flush()

    if args.out:
        out_path = Path(args.out)
        out_path.parent.mkdir(parents=True, exist_ok=True)
        out_path.write_text(json.dumps(doc, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    else:
        sys.stdout.write(json.dumps(doc, ensure_ascii=False) + "\n")
        sys.stdout.flush()

    if args.fail_on == "fail" and rep["fail"] > 0:
        return 2
    if args.fail_on == "warn" and (rep["fail"] > 0 or rep["warn"] > 0):
        return 2
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
