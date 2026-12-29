"""Sync the active BIMCraft project directly to Autodesk Revit (or preview/clash) via bimmux."""
__title__ = "Sync to Revit - bimmux"

import json
import os
import shutil
import subprocess
import tempfile
from pathlib import Path
from typing import Literal

import bimcraft as bc


def _find_bimmux() -> str:
    found = shutil.which("bimmux")
    if found:
        return found
    local_app = os.environ.get("LOCALAPPDATA", "")
    candidate = Path(local_app) / "bimmux" / "bin" / "bimmux.exe"
    if candidate.is_file():
        return str(candidate)
    raise RuntimeError(
        "bimmux.exe not found in PATH or %LOCALAPPDATA%\\bimmux\\bin. "
        "Install via: irm https://raw.githubusercontent.com/mytischi/bimmux/main/install.ps1 | iex"
    )


def _resolve_active_bimc() -> tuple[Path, bool]:
    """Return (path_to_bimc, is_temp). Uses current saved project file when available."""
    info = bc.project_info() if hasattr(bc, "project_info") else {}
    raw_path = info.get("path") or info.get("file") if isinstance(info, dict) else None
    if raw_path and Path(raw_path).is_file():
        return Path(raw_path), False

    tmp_dir = Path(tempfile.mkdtemp(prefix="bimmux_bc_"))
    tmp_bimc = tmp_dir / "snapshot.bimc"
    if hasattr(bc, "save_copy"):
        bc.save_copy(str(tmp_bimc))
        if tmp_bimc.is_file():
            return tmp_bimc, True
    raise RuntimeError(
        "Save your BIMCraft project (.bimc) first so bimmux can read it cleanly."
    )


def _discover_project_map(bimc_path: Path) -> str:
    """Auto-discover .bimmux/family-map.yaml walking up from the active .bimc directory."""
    cur = bimc_path.parent
    for _ in range(4):
        for name in ("family-map.yaml", "family_map.yaml", "family-map.yml"):
            cand = cur / ".bimmux" / name
            if cand.is_file():
                return str(cand)
        if (cur / ".git").exists() or cur.parent == cur:
            break
        cur = cur.parent
    return ""


def main(
    mode: Literal["plan", "apply", "map_check", "clash", "view"] = "plan",
    target: Literal["2026", "2025", "2024"] = "2026",
    doc: str = "",
    family_map: str = "",
    only_selected: bool = False,
    drawings: bool = False,
    fallback_types: bool = True,
    prune: bool = False,
    no_annotations: bool = False,
    colors: bool = False,
    timeout_sec: int = 120,
):
    """Push or inspect the current BIMCraft project via bimmux.

    mode: plan (dry-run diff), apply (sync into live Revit), map_check (audit studio family map against live Revit),
          clash (Rust clash check), or view (WebGPU viewer)
    target: Revit year (2026, 2025, 2024)
    doc: Optional Revit document title substring guard (--doc)
    family_map: Optional path to family-map.v1.yaml (auto-discovers .bimmux/family-map.yaml & %BIMMUX_FAMILY_MAP% when empty)
    only_selected: Export only currently selected BIMCraft elements
    drawings: Include 2D drawing views, annotations, and annotation types (Scene/BIM IR v0.4, passes --drawings)
    fallback_types: Allow Revit fallback types when an exact type name is missing
    prune: Remove previously synced elements deleted in BIMCraft (apply mode only)
    no_annotations: Skip writing annotations[].write_parameters into Revit parameters (plan/apply)
    colors: Apply annotations[].color_rgb graphic overrides in the active Revit view (apply mode only)
    timeout_sec: Hard subprocess timeout in seconds (prevents orphan processes on Windows)
    """
    bimmux_exe = _find_bimmux()
    bimc_path, is_temp = _resolve_active_bimc()
    work_dir = Path(tempfile.mkdtemp(prefix="bimmux_ir_"))
    ir_path = work_dir / "model.ir.json"
    effective_map = family_map.strip() or ("" if is_temp else _discover_project_map(bimc_path))

    try:
        if mode == "map_check":
            check_cmd = [bimmux_exe, "map", "check", str(bimc_path), "--target", target, "--json"]
            if doc.strip():
                check_cmd.extend(["--doc", doc.strip()])
            if effective_map:
                check_cmd.extend(["--map", effective_map])
            r_chk = subprocess.run(
                check_cmd, capture_output=True, text=True, encoding="utf-8", timeout=max(30, timeout_sec)
            )
            raw_out = (r_chk.stdout or "").strip()
            if not raw_out:
                return f"bimmux map check failed ({r_chk.returncode}): {(r_chk.stderr or '').strip()}"
            report = json.loads(raw_out)
            summary = report.get("summary") or {}
            tiers = summary.get("tiers") or {}
            tiers_txt = ", ".join(f"{k}={v}" for k, v in tiers.items()) if tiers else "none"
            return (
                f"Family map check: {summary.get('matched_rules', 0)}/{summary.get('total_families', 0)} matched, "
                f"{summary.get('issues', 0)} issue(s) [{tiers_txt}]."
            )

        read_cmd = [bimmux_exe, "bimcraft", "read", str(bimc_path), "--out", str(ir_path), "--json"]
        if drawings:
            read_cmd.append("--drawings")
        if effective_map:
            read_cmd.extend(["--map", effective_map])
        if only_selected:
            sel = bc.selection()
            if not sel:
                return "No elements selected in BIMCraft."
            read_cmd.extend(["--only-ids", ",".join(str(i) for i in sel)])

        r_read = subprocess.run(
            read_cmd, capture_output=True, text=True, encoding="utf-8", timeout=max(10, timeout_sec)
        )
        if r_read.returncode != 0:
            return f"bimmux bimcraft read failed ({r_read.returncode}): {(r_read.stderr or r_read.stdout).strip()}"

        read_meta = json.loads(r_read.stdout.strip().splitlines()[-1])
        ir_ver = read_meta.get("schema_version") or ("0.4" if drawings else "0.3")
        drawings_note = (
            f", {read_meta.get('drawing_views', 0)} drawing views, {read_meta.get('drawing_items', 0)} drawing items"
            if drawings
            else ""
        )
        print(
            f"[bimmux] IR v{ir_ver} ready: {read_meta.get('elements', 0)} elements, "
            f"{read_meta.get('family_definitions', 0)} families, "
            f"{read_meta.get('system_types', 0)} system types{drawings_note}."
        )

        if mode == "view":
            open_target = ir_path if is_temp else bimc_path
            subprocess.Popen([bimmux_exe, "cockpit", str(open_target)])
            return f"Opened {bimc_path.name} in bimmux Cockpit."

        if mode == "clash":
            r_clash = subprocess.run(
                [bimmux_exe, "clash", str(ir_path), "--json"],
                capture_output=True, text=True, encoding="utf-8", timeout=max(10, timeout_sec),
            )
            payload = json.loads((r_clash.stdout or "{}").strip().splitlines()[-1])
            clashes = payload.get("clashes") or []
            if not clashes:
                return "Clash check PASS: 0 collisions detected."
            # Map clashing sync_keys back to BIMCraft numeric IDs and highlight them in the viewport
            ir_doc = json.loads(ir_path.read_text(encoding="utf-8"))
            sk_to_id = {}
            for el in ir_doc.get("elements", []):
                bid = (el.get("extensions") or {}).get("bimcraft_id")
                if bid is not None:
                    try:
                        sk_to_id[el["sync_key"]] = int(bid)
                    except (ValueError, TypeError):
                        pass
            hit_ids = sorted({
                sk_to_id[k]
                for c in clashes
                for k in (
                    (c.get("element_a") or {}).get("sync_key") or c.get("a_sync_key"),
                    (c.get("element_b") or {}).get("sync_key") or c.get("b_sync_key"),
                )
                if k in sk_to_id
            })
            if hit_ids:
                bc.select(hit_ids)
            return f"Detected {len(clashes)} clash(es); selected {len(hit_ids)} element(s) in BIMCraft."

        # plan or apply against live RevitDaemon
        sync_cmd = [bimmux_exe, mode, str(ir_path), "--target", target, "--json"]
        if doc.strip():
            sync_cmd.extend(["--doc", doc.strip()])
        if fallback_types:
            sync_cmd.append("--fallback-types")
        if no_annotations:
            sync_cmd.append("--no-annotations")
        if mode == "apply" and prune:
            sync_cmd.append("--prune")
        if mode == "apply" and colors:
            sync_cmd.append("--colors")

        r_sync = subprocess.run(
            sync_cmd, capture_output=True, text=True, encoding="utf-8", timeout=max(30, timeout_sec)
        )
        out_line = (r_sync.stdout or "").strip().splitlines()[-1] if (r_sync.stdout or "").strip() else "{}"
        res = json.loads(out_line)
        payload = res.get("result") if isinstance(res.get("result"), dict) else res
        if r_sync.returncode != 0 and not payload.get("summary"):
            err_obj = res.get("error") if isinstance(res.get("error"), dict) else {}
            err_msg = err_obj.get("message") or res.get("message") or r_sync.stderr.strip()
            return f"bimmux {mode} failed ({r_sync.returncode}): {err_msg}"

        summary = payload.get("summary") or {}
        drw_obj = payload.get("drawings") or {}
        drw_sum = (
            drw_obj.get("summary")
            if isinstance(drw_obj, dict) and isinstance(drw_obj.get("summary"), dict)
            else drw_obj
        )
        if mode == "plan":
            drw_txt = ""
            if drawings and isinstance(drw_sum, dict) and drw_sum:
                drw_txt = (
                    f"; drawings: +{drw_sum.get('create', 0)} ~{drw_sum.get('update', 0)} "
                    f"-{drw_sum.get('delete', 0)} ={drw_sum.get('noop', 0)}"
                )
            return (
                f"Plan ({payload.get('document', target)}): "
                f"+{summary.get('create', 0)} create, ~{summary.get('update', 0)} update, "
                f"-{summary.get('delete', 0)} delete, ={summary.get('noop', 0)} noop "
                f"(families planned: {len(payload.get('family_plan', []))}{drw_txt})."
            )

        # Highlight any failed elements directly in BIMCraft
        failed_keys = {
            r.get("sync_key")
            for r in (payload.get("results") or [])
            if r.get("action") == "failed"
        }
        if failed_keys:
            ir_doc = json.loads(ir_path.read_text(encoding="utf-8"))
            bad_ids = [
                int(el["extensions"]["bimcraft_id"])
                for el in ir_doc.get("elements", [])
                if el.get("sync_key") in failed_keys and (el.get("extensions") or {}).get("bimcraft_id")
            ]
            if bad_ids:
                bc.select(bad_ids)

        drw_txt = ""
        if drawings and isinstance(drw_sum, dict) and drw_sum:
            drw_txt = (
                f" (drawings: +{drw_sum.get('created', 0)} ~{drw_sum.get('updated', 0)} "
                f"={drw_sum.get('skipped', 0)} !{drw_sum.get('failed', 0)})"
            )
        return (
            f"Applied to Revit ({payload.get('document', target)}): "
            f"+{summary.get('created', 0)} created, ~{summary.get('updated', 0)} updated, "
            f"={summary.get('skipped', 0)} noop, !{summary.get('failed', 0)} failed{drw_txt}."
        )
    finally:
        if mode != "view":
            shutil.rmtree(work_dir, ignore_errors=True)
        if is_temp:
            shutil.rmtree(bimc_path.parent, ignore_errors=True)
