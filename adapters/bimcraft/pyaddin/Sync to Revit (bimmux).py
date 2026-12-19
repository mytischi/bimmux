"""Sync the active BIMCraft project directly to Autodesk Revit (or preview/clash) via bimmux."""
__title__ = "Sync to Revit (bimmux)"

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


def main(
    mode: Literal["plan", "apply", "clash", "view"] = "plan",
    target: Literal["2026", "2025", "2024"] = "2026",
    doc: str = "",
    family_map: str = "",
    only_selected: bool = False,
    fallback_types: bool = True,
    prune: bool = False,
    timeout_sec: int = 120,
):
    """Push or inspect the current BIMCraft project via bimmux.

    mode: plan (dry-run diff), apply (sync into live Revit), clash (Rust clash check), or view (WebGPU viewer)
    target: Revit year (2026, 2025, 2024)
    doc: Optional Revit document title substring guard (--doc)
    family_map: Optional path to Tier 1 studio family_map.yaml
    only_selected: Export only currently selected BIMCraft elements
    fallback_types: Allow Revit fallback types when an exact type name is missing
    prune: Remove previously synced elements deleted in BIMCraft (apply mode only)
    timeout_sec: Hard subprocess timeout in seconds (prevents orphan processes on Windows)
    """
    bimmux_exe = _find_bimmux()
    bimc_path, is_temp = _resolve_active_bimc()
    work_dir = Path(tempfile.mkdtemp(prefix="bimmux_ir_"))
    ir_path = work_dir / "model.ir.json"

    try:
        read_cmd = [bimmux_exe, "bimcraft", "read", str(bimc_path), "--out", str(ir_path), "--json"]
        if family_map.strip():
            read_cmd.extend(["--map", family_map.strip()])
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
        print(
            f"[bimmux] IR v0.3 ready: {read_meta.get('elements', 0)} elements, "
            f"{read_meta.get('family_definitions', 0)} families, "
            f"{read_meta.get('system_types', 0)} system types."
        )

        if mode == "view":
            viewer_py = Path(os.environ.get("LOCALAPPDATA", "")) / "bimmux" / "app" / "ui" / "bimmux_view.py"
            if not viewer_py.is_file():
                return f"IR exported to {ir_path}, but bimmux_view.py was not found at {viewer_py}."
            subprocess.Popen(["python", str(viewer_py), str(ir_path), "--title", bimc_path.name])
            return f"Opened bimmux-view WebGPU viewer for {bimc_path.name}."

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
        if mode == "apply" and prune:
            sync_cmd.append("--prune")

        r_sync = subprocess.run(
            sync_cmd, capture_output=True, text=True, encoding="utf-8", timeout=max(30, timeout_sec)
        )
        out_line = (r_sync.stdout or "").strip().splitlines()[-1] if (r_sync.stdout or "").strip() else "{}"
        res = json.loads(out_line)
        if r_sync.returncode != 0 and not res.get("summary"):
            return f"bimmux {mode} failed ({r_sync.returncode}): {res.get('message') or r_sync.stderr.strip()}"

        summary = res.get("summary") or {}
        if mode == "plan":
            return (
                f"Plan ({res.get('document', target)}): "
                f"+{summary.get('create', 0)} create, ~{summary.get('update', 0)} update, "
                f"-{summary.get('delete', 0)} delete, ={summary.get('noop', 0)} noop "
                f"(families planned: {len(res.get('family_plan', []))})."
            )

        # Highlight any failed elements directly in BIMCraft
        failed_keys = {
            r.get("sync_key")
            for r in (res.get("results") or [])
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

        return (
            f"Applied to Revit ({res.get('document', target)}): "
            f"+{summary.get('created', 0)} created, ~{summary.get('updated', 0)} updated, "
            f"={summary.get('skipped', 0)} noop, !{summary.get('failed', 0)} failed."
        )
    finally:
        if mode != "view":
            shutil.rmtree(work_dir, ignore_errors=True)
        if is_temp:
            shutil.rmtree(bimc_path.parent, ignore_errors=True)
