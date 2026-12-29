#!/usr/bin/env python3
"""Deterministic Live Drawings Visual & Geometric QA Runner (B1/B2/B7/B8 + R1-R7 + I1-I7).

Orchestrates:
  1. `bimmux audit` (optional, when --bimmux-bin is provided) on --ir and/or --pulled-ir
  2. Live Revit `bimmux verify --drawings --json` (optional, when --bimmux-bin and --revit-target are provided)
  3. `tests/visual/sheet_oracle.py` checks (PRECONDITION_RESOLUTION, I1-I7, B7)
  4. Crisp ASCII summary table + structured JSON report (--out-report)

Exits 0 if ALL checks pass, 1 if ANY check fails.
"""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
from pathlib import Path
from typing import Any, Sequence

ROOT = Path(__file__).resolve().parent.parent
VISUAL_DIR = ROOT / "tests" / "visual"
if str(VISUAL_DIR) not in sys.path:
    sys.path.insert(0, str(VISUAL_DIR))

import sheet_oracle as oracle  # noqa: E402


def _resolve_path(raw: str | Path, base_dir: Path) -> Path:
    p = Path(raw)
    if p.is_absolute() or p.exists():
        return p
    candidate = base_dir / p
    return candidate if candidate.exists() else p


def _parse_roi4(raw: str) -> tuple[float, float, float, float]:
    parts = [float(x.strip()) for x in raw.split(",")]
    if len(parts) != 4:
        raise ValueError(f"Expected 4 comma-separated floats for ROI, got {raw!r}")
    return (parts[0], parts[1], parts[2], parts[3])


def run_bimmux_audit(bimmux_bin: Path, ir_path: Path, label: str) -> dict[str, Any]:
    """Run `bimmux audit --report-only` on an IR JSON file and convert to a QA check entry."""
    cmd = [str(bimmux_bin), "audit", "--report-only", str(ir_path)]
    proc = subprocess.run(cmd, capture_output=True, text=True, check=False)
    failures: list[str] = []
    report_data: dict[str, Any] = {}
    if proc.stdout.strip():
        try:
            report_data = json.loads(proc.stdout)
        except json.JSONDecodeError as exc:
            err_summary = oracle.extract_cli_error_summary(proc.stderr, proc.stdout)
            detail = f" ({err_summary})" if err_summary else ""
            failures.append(f"AUDIT '{label}': invalid JSON from bimmux audit: {exc}{detail}")
    else:
        err_summary = oracle.extract_cli_error_summary(proc.stderr, proc.stdout)
        failures.append(
            f"AUDIT '{label}': bimmux audit produced empty stdout (rc={proc.returncode}, error={err_summary})."
        )

    defects = report_data.get("defects") or []
    fail_defects = [d for d in defects if d.get("status") == "fail"]
    warn_defects = [d for d in defects if d.get("status") == "warn"]
    drawing_defects = [d for d in defects if str(d.get("code", "")).startswith("DRAWING_")]

    for d in fail_defects:
        failures.append(
            f"AUDIT '{label}' [{d.get('code')}]: {d.get('sync_key')} - {d.get('message')}"
        )

    if proc.returncode not in (0, 2) and not failures:
        err_summary = oracle.extract_cli_error_summary(proc.stderr, proc.stdout)
        detail = f": {err_summary}" if err_summary else ""
        failures.append(
            f"AUDIT '{label}': bimmux audit exited unexpectedly with code {proc.returncode}{detail}."
        )

    return {
        "id": "B1_B2_B8_IR_AUDIT",
        "label": label,
        "ir_path": str(ir_path),
        "passed": len(failures) == 0,
        "fail_count": len(fail_defects),
        "warn_count": len(warn_defects),
        "drawing_defect_count": len(drawing_defects),
        "by_code": (report_data.get("summary") or {}).get("by_code", {}),
        "defects": drawing_defects,
        "failures": failures,
    }


def run_bimmux_drawing_qa(
    bimmux_bin: Path,
    revit_target: str,
    revit_doc: str | None = None,
) -> dict[str, Any]:
    """Run live Revit `bimmux verify --drawings --json` (R1-R7) and convert to a QA check entry."""
    cmd = [str(bimmux_bin), "--target", revit_target]
    if revit_doc:
        cmd.extend(["--doc", revit_doc])
    cmd.extend(["verify", "--drawings", "--json"])
    proc = subprocess.run(cmd, capture_output=True, text=True, check=False)

    label = f"revit:{revit_target}" + (f"/{revit_doc}" if revit_doc else "")
    failures: list[str] = []
    warnings: list[str] = []
    report_data: dict[str, Any] = {}

    if proc.stdout.strip():
        try:
            report_data = json.loads(proc.stdout)
        except json.JSONDecodeError as exc:
            err_summary = oracle.extract_cli_error_summary(proc.stderr, proc.stdout)
            detail = f" ({err_summary})" if err_summary else ""
            failures.append(
                f"DRAWING_QA '{label}': invalid JSON from bimmux verify --drawings: {exc}{detail}"
            )
    else:
        err_summary = oracle.extract_cli_error_summary(proc.stderr, proc.stdout)
        failures.append(
            f"DRAWING_QA '{label}': bimmux verify --drawings produced empty stdout "
            f"(rc={proc.returncode}, error={err_summary})."
        )

    if report_data and report_data.get("ok") is False:
        err = report_data.get("error") or {}
        failures.append(
            f"DRAWING_QA '{label}' [{err.get('code', 'RPC_ERROR')}]: {err.get('message', 'RPC failed')}"
        )

    summary = report_data.get("summary") or {}
    findings = report_data.get("findings") or []
    for f in findings:
        if not isinstance(f, dict):
            continue
        sev = str(f.get("severity", "warning")).strip().lower()
        rule = f.get("rule", "?")
        code = f.get("code", "FINDING")
        msg = f.get("message", "")
        entry = f"DRAWING_QA '{label}' [{rule}/{code}]: {msg}"
        if sev == "error":
            failures.append(entry)
        else:
            warnings.append(entry)

    err_count = int(summary.get("errors", 0))
    warn_count = int(summary.get("warnings", 0))
    if (err_count > 0 or report_data.get("passed") is False) and not failures:
        failures.append(
            f"DRAWING_QA '{label}': live drawing_qa reported passed={report_data.get('passed')} errors={err_count}."
        )
    if proc.returncode not in (0, 2) and not failures:
        err_summary = oracle.extract_cli_error_summary(proc.stderr, proc.stdout)
        detail = f": {err_summary}" if err_summary else ""
        failures.append(
            f"DRAWING_QA '{label}': bimmux verify --drawings exited unexpectedly with code {proc.returncode}{detail}."
        )

    return {
        "id": "R1_R7_REVIT_DRAWING_QA",
        "label": label,
        "document": str(report_data.get("document", "")),
        "passed": len(failures) == 0,
        "errors": err_count,
        "warnings_count": warn_count,
        "sheets_checked": int(summary.get("sheets_checked", 0)),
        "views_checked": int(summary.get("views_checked", 0)),
        "door_hinges_count": len(report_data.get("door_hinges") or []),
        "findings": findings,
        "warnings": warnings,
        "failures": failures,
    }


def _check_metric_summary(chk: dict[str, Any]) -> str:
    cid = chk.get("id", "")
    if cid == "PRECONDITION_RESOLUTION":
        return f"{chk.get('px_per_mm_x', 0):.2f}x{chk.get('px_per_mm_y', 0):.2f} px/mm (min {chk.get('min_px_per_mm')})"
    if cid == "I1_VIEWPORT_INK":
        vps = chk.get("viewports") or []
        bad = sum(1 for v in vps if not v.get("passed"))
        return f"{len(vps) - bad}/{len(vps)} viewports ok"
    if cid == "I2_TITLEBLOCK_INK":
        return (
            f"revit={chk.get('revit_ink_mm2', 0):.1f} mm2, "
            f"bimcraft={chk.get('bimcraft_ink_mm2', 0):.1f} mm2, "
            f"ratio={chk.get('ratio', 0):.3f}"
        )
    if cid == "I3_BORDER_CLIPPING":
        if chk.get("code") == "MISSING_EXPECTED_PNG":
            return "MISSING_EXPECTED_PNG"
        base = f"border_ink={chk.get('border_ink_px', 0)} px (margin {chk.get('margin_px', 2)} px)"
        if "inner_border_ink_px" in chk:
            base += f", inner={chk.get('inner_border_ink_px', 0)} px (pad {chk.get('expected_pad_px', 0)} px)"
        return base
    if cid == "I5_I6_ALIGNED_OVERLAP":
        if chk.get("code") == "MISSING_EXPECTED_PNG":
            return "MISSING_EXPECTED_PNG"
        boundary_tag = " [BOUNDARY HIT]" if chk.get("hit_search_boundary") else ""
        return (
            f"recall={chk.get('best_recall', 0):.3f}, "
            f"shift=({chk.get('best_shift_mm_x', 0):+.2f}, {chk.get('best_shift_mm_y', 0):+.2f}) mm "
            f"({chk.get('shift_dist_mm', 0):.2f} mm){boundary_tag}"
        )
    if cid == "I7_COLOR_ISOLATION":
        if chk.get("code") == "MISSING_EXPECTED_PNG":
            return "MISSING_EXPECTED_PNG"
        return (
            f"inside={chk.get('inside_changed_px', 0)} px, "
            f"outside={chk.get('outside_changed_px', 0)} px"
        )
    if cid == "B7_BIMCRAFT_CLI_GATE":
        return f"findings={len(chk.get('findings') or [])}"
    if cid == "B3_B4_BIMC_GEOMETRY_PARITY":
        return (
            f"thickness={chk.get('checked_thickness', 0)}, "
            f"openings={chk.get('checked_openings', 0)}, "
            f"hinges={chk.get('checked_hinges', 0)}, "
            f"mismatches={len(chk.get('mismatches') or [])}"
        )
    if cid == "B1_B2_B8_IR_AUDIT":
        return (
            f"fail={chk.get('fail_count', 0)}, warn={chk.get('warn_count', 0)}, "
            f"drawing_defects={chk.get('drawing_defect_count', 0)}"
        )
    if cid == "R1_R7_REVIT_DRAWING_QA":
        return (
            f"sheets={chk.get('sheets_checked', 0)}, views={chk.get('views_checked', 0)}, "
            f"err={chk.get('errors', 0)}, warn={chk.get('warnings_count', 0)}"
        )
    return ""


def format_summary_table(report: dict[str, Any]) -> str:
    rows: list[tuple[str, str, str, str]] = []
    for chk in report.get("checks") or []:
        status = "PASS" if chk.get("passed") else "FAIL"
        cid = str(chk.get("id", ""))
        label = str(chk.get("label", "-"))
        detail = _check_metric_summary(chk)
        rows.append((status, cid, label, detail))

    headers = ("STATUS", "CHECK", "TARGET", "METRICS")
    widths = [
        max(len(headers[i]), *(len(r[i]) for r in rows)) if rows else len(headers[i])
        for i in range(4)
    ]
    sep = "+-" + "-+-".join("-" * w for w in widths) + "-+"
    lines = [
        sep,
        "| " + " | ".join(headers[i].ljust(widths[i]) for i in range(4)) + " |",
        sep,
    ]
    for r in rows:
        lines.append("| " + " | ".join(r[i].ljust(widths[i]) for i in range(4)) + " |")
    lines.append(sep)
    overall = "PASS" if report.get("passed") else "FAIL"
    lines.append(
        f"OVERALL: {overall} ({report.get('checks_total', 0) - report.get('checks_failed', 0)}/"
        f"{report.get('checks_total', 0)} checks passed, {len(report.get('failures') or [])} failure(s))"
    )
    if report.get("accepted_exceptions"):
        lines.append("")
        lines.append("Accepted Exceptions:")
        for exc in report["accepted_exceptions"]:
            lines.append(
                f"  - {exc.get('sync_key')} ({exc.get('view_kind')}): "
                f"revit_ink={exc.get('revit_ink_mm2', 0):.1f} mm2, "
                f"bimcraft_ink={exc.get('bimcraft_ink_mm2', 0):.1f} mm2 ({exc.get('reason', '')})"
            )
    if report.get("warnings"):
        lines.append("")
        lines.append("Warnings:")
        for w in report["warnings"]:
            lines.append(f"  - {w}")
    if report.get("failures"):
        lines.append("")
        lines.append("Failures:")
        for f in report["failures"]:
            lines.append(f"  - {f}")
    return "\n".join(lines)


def _parse_args(argv: Sequence[str] | None = None) -> argparse.Namespace:
    p = argparse.ArgumentParser(
        description="Deterministic live drawings visual & geometric QA harness (B1-B4/B7/B8 + I1-I7)."
    )
    p.add_argument("--ir", type=Path, help="Input IR v0.4 JSON file.")
    p.add_argument("--pulled-ir", type=Path, help="Pulled IR v0.4 JSON file.")
    p.add_argument("--bimc", type=Path, help="Optional BIMCraft .bimc file for B3/B4 geometry parity check.")
    p.add_argument("--revit-sheet", type=Path, help="Revit exported sheet PNG.")
    p.add_argument("--bimcraft-sheet", type=Path, help="BIMCraft exported sheet PNG.")
    p.add_argument(
        "--views-json",
        type=Path,
        help="JSON manifest of standalone views (border_views, view_pairs, color_diffs, bimcraft_logs).",
    )
    p.add_argument("--bimmux-bin", type=Path, help="Optional path to bimmux CLI binary for `bimmux audit` and `bimmux verify --drawings`.")
    p.add_argument("--revit-target", help="Optional Revit daemon target (e.g. '2026' or 'pid:1234') to run live `bimmux verify --drawings` (R1-R7).")
    p.add_argument("--revit-doc", help="Optional Revit document title/path filter passed as `--doc` to live `bimmux verify --drawings`.")
    p.add_argument("--sheet-key", help="Optional sheet sync_key or number (defaults to first sheet).")
    p.add_argument(
        "--accept-unsupported-view-kind",
        action="append",
        default=[],
        help="Explicitly accepted unsupported view kind (e.g. 'drafting') reported in accepted_exceptions[].",
    )
    p.add_argument(
        "--bimcraft-log",
        action="append",
        default=[],
        help="Path to bimcraft-cli log file for B7 check (repeatable).",
    )
    p.add_argument(
        "--allowlist",
        action="append",
        default=[],
        help="Allowlisted warning substring for B7 check (repeatable).",
    )
    p.add_argument("--out-report", type=Path, help="Optional path to write full JSON QA report.")
    p.add_argument("--min-px-per-mm", type=float, default=oracle.DEFAULT_MIN_PX_PER_MM)
    p.add_argument("--min-ink-mm2", type=float, default=oracle.DEFAULT_MIN_INK_MM2)
    p.add_argument("--min-recall", type=float, default=oracle.DEFAULT_MIN_RECALL)
    p.add_argument("--max-shift-mm", type=float, default=oracle.DEFAULT_MAX_SHIFT_MM)
    p.add_argument(
        "--max-registration-shift-mm",
        type=float,
        default=oracle.DEFAULT_MAX_REGISTRATION_SHIFT_MM,
    )
    p.add_argument(
        "--warn-registration-shift-mm",
        type=float,
        default=oracle.DEFAULT_WARN_REGISTRATION_SHIFT_MM,
    )
    p.add_argument("--border-expected-pad-px", type=int, default=0)
    p.add_argument(
        "--titleblock-roi-mm",
        help="Optional titleblock ROI override as 'x0,y0,x1,y1' in bottom-up paper mm.",
    )
    return p.parse_args(argv)


def main(argv: Sequence[str] | None = None) -> int:
    args = _parse_args(argv)
    checks: list[dict[str, Any]] = []
    accepted_exceptions: list[dict[str, Any]] = []

    # 1. Optional Rust `bimmux audit` on --ir and/or --pulled-ir
    if args.bimmux_bin:
        if args.ir:
            checks.append(run_bimmux_audit(args.bimmux_bin, args.ir, label=f"ir:{args.ir.name}"))
        if args.pulled_ir:
            checks.append(
                run_bimmux_audit(
                    args.bimmux_bin, args.pulled_ir, label=f"pulled_ir:{args.pulled_ir.name}"
                )
            )

    # 1a. Optional live Revit `bimmux verify --drawings` (R1-R7)
    if args.revit_target:
        if not args.bimmux_bin:
            print("ERROR: --bimmux-bin is required when using --revit-target.", file=sys.stderr)
            return 2
        checks.append(
            run_bimmux_drawing_qa(
                args.bimmux_bin,
                args.revit_target,
                revit_doc=args.revit_doc,
            )
        )

    ir_for_checks_path = args.pulled_ir or args.ir
    ir_doc: dict[str, Any] | None = None
    if ir_for_checks_path:
        ir_doc = json.loads(ir_for_checks_path.read_text(encoding="utf-8"))

    # 1b. Optional B3/B4 deterministic `.bimc` thickness, opening size & hinge parity check
    if args.bimc:
        if ir_doc is None:
            print("ERROR: --ir or --pulled-ir is required when using --bimc.", file=sys.stderr)
            return 2
        checks.append(oracle.check_bimc_geometry_parity(ir_doc, args.bimc))

    # 2. Sheet comparison checks (PRECONDITION_RESOLUTION, I1, I2, I5/I6 per viewport)
    if args.revit_sheet and args.bimcraft_sheet:
        if ir_doc is None:
            print("ERROR: --ir or --pulled-ir is required when comparing sheets.", file=sys.stderr)
            return 2
        extracted = oracle.extract_sheet_viewports_from_ir(ir_doc, sheet_key=args.sheet_key)
        tb_roi = _parse_roi4(args.titleblock_roi_mm) if args.titleblock_roi_mm else None
        sheet_rep = oracle.evaluate_sheet_pair(
            sheet_size_mm=extracted["sheet_size_mm"],
            viewports=extracted["viewports"],
            revit_sheet_png=args.revit_sheet,
            bimcraft_sheet_png=args.bimcraft_sheet,
            titleblock_roi_mm=tb_roi,
            min_px_per_mm=args.min_px_per_mm,
            min_ink_mm2=args.min_ink_mm2,
            min_recall=args.min_recall,
            max_shift_mm=args.max_shift_mm,
            max_registration_shift_mm=args.max_registration_shift_mm,
            warn_registration_shift_mm=args.warn_registration_shift_mm,
            accepted_unsupported_view_kinds=args.accept_unsupported_view_kind,
        )
        checks.extend(sheet_rep["checks"])
        accepted_exceptions.extend(sheet_rep.get("accepted_exceptions") or [])

    # 3. Standalone views, cross-engine view pairs, color diffs, and logs from --views-json
    if args.views_json:
        manifest_dir = args.views_json.resolve().parent
        raw_manifest = json.loads(args.views_json.read_text(encoding="utf-8"))
        if isinstance(raw_manifest, list):
            manifest: dict[str, Any] = {"border_views": raw_manifest}
        elif isinstance(raw_manifest, dict):
            manifest = raw_manifest
        else:
            print("ERROR: --views-json must be a JSON object or array.", file=sys.stderr)
            return 2

        for entry in manifest.get("border_views") or []:
            v_path = _resolve_path(entry["path"], manifest_dir)
            checks.append(
                oracle.check_border_clipping(
                    v_path,
                    margin_px=int(entry.get("margin_px", oracle.DEFAULT_BORDER_MARGIN_PX)),
                    max_border_ink_px=int(entry.get("max_border_ink_px", 0)),
                    label=str(entry.get("label", v_path.name)),
                    expected_pad_px=int(entry.get("expected_pad_px", args.border_expected_pad_px)),
                )
            )

        for entry in manifest.get("view_pairs") or []:
            r_path = _resolve_path(entry["revit_png"], manifest_dir)
            b_path = _resolve_path(entry["bimcraft_png"], manifest_dir)
            phys = entry["physical_size_mm"]
            checks.append(
                oracle.check_aligned_overlap(
                    revit_png=r_path,
                    bimcraft_png=b_path,
                    physical_size_mm=(float(phys[0]), float(phys[1])),
                    min_recall=float(entry.get("min_recall", args.min_recall)),
                    max_shift_mm=float(entry.get("max_shift_mm", args.max_shift_mm)),
                    max_registration_shift_mm=entry.get(
                        "max_registration_shift_mm", args.max_registration_shift_mm
                    ),
                    warn_registration_shift_mm=entry.get(
                        "warn_registration_shift_mm", args.warn_registration_shift_mm
                    ),
                    label=str(entry.get("label", r_path.name)),
                )
            )

        for entry in manifest.get("color_diffs") or []:
            before_p = _resolve_path(entry["before_png"], manifest_dir)
            after_p = _resolve_path(entry["after_png"], manifest_dir)
            roi = entry["expected_roi"]
            checks.append(
                oracle.check_color_change_isolation(
                    before_png=before_p,
                    after_png=after_p,
                    expected_roi=(float(roi[0]), float(roi[1]), float(roi[2]), float(roi[3])),
                    normalized=bool(entry.get("normalized", True)),
                    min_changed_px=int(entry.get("min_changed_px", 10)),
                    max_outside_changed_px=int(entry.get("max_outside_changed_px", 0)),
                    label=str(entry.get("label", before_p.name)),
                )
            )

        for entry in manifest.get("bimcraft_logs") or []:
            log_p = _resolve_path(entry["path"], manifest_dir)
            allow = list(args.allowlist) + list(entry.get("allowlist") or [])
            lbl = str(entry.get("label", log_p.name))
            if not log_p.is_file():
                checks.append(
                    {
                        "id": "B7_BIMCRAFT_CLI_GATE",
                        "code": "MISSING_LOG_FILE",
                        "label": lbl,
                        "passed": False,
                        "findings": [],
                        "allowlist": allow,
                        "failures": [f"MISSING_LOG_FILE (B7 '{lbl}'): file not found: {log_p}"],
                    }
                )
                continue
            checks.append(
                oracle.check_bimcraft_cli_output(
                    log_p.read_text(encoding="utf-8", errors="replace"),
                    allowlist=allow,
                    label=lbl,
                )
            )

    # 4. Direct --bimcraft-log flags
    for raw_log in args.bimcraft_log:
        log_p = Path(raw_log)
        if not log_p.is_file():
            checks.append(
                {
                    "id": "B7_BIMCRAFT_CLI_GATE",
                    "code": "MISSING_LOG_FILE",
                    "label": log_p.name,
                    "passed": False,
                    "findings": [],
                    "allowlist": list(args.allowlist),
                    "failures": [f"MISSING_LOG_FILE (B7 '{log_p.name}'): file not found: {log_p}"],
                }
            )
            continue
        checks.append(
            oracle.check_bimcraft_cli_output(
                log_p.read_text(encoding="utf-8", errors="replace"),
                allowlist=args.allowlist,
                label=log_p.name,
            )
        )

    failures: list[str] = []
    warnings: list[str] = []
    for chk in checks:
        failures.extend(chk.get("failures") or [])
        warnings.extend(chk.get("warnings") or [])

    report: dict[str, Any] = {
        "passed": len(failures) == 0,
        "checks_total": len(checks),
        "checks_failed": sum(1 for c in checks if not c.get("passed", False)),
        "accepted_exceptions": accepted_exceptions,
        "warnings": warnings,
        "checks": checks,
        "failures": failures,
    }

    if args.out_report:
        args.out_report.parent.mkdir(parents=True, exist_ok=True)
        args.out_report.write_text(
            json.dumps(report, indent=2, ensure_ascii=False) + "\n",
            encoding="utf-8",
        )

    print(format_summary_table(report))
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
