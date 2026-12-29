"""Pull geometry and parameters from live Autodesk Revit into a BIMCraft .bimc project via bimmux."""
__title__ = "Pull from Revit - bimmux"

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


def _active_bimc_path() -> Path | None:
    info = bc.project_info() if hasattr(bc, "project_info") else {}
    raw_path = info.get("path") or info.get("file") if isinstance(info, dict) else None
    if raw_path and Path(raw_path).is_file():
        return Path(raw_path)
    return None


def main(
    target: Literal["2026", "2025", "2024"] = "2026",
    doc: str = "",
    categories: str = "Levels,Grids,Walls,Floors,Columns,Beams,FamilyInstances",
    tracked_only: bool = False,
    drawings: bool = False,
    prune_drawings: bool = False,
    merge_with_active: bool = True,
    output_path: str = "",
    timeout_sec: int = 120,
):
    """Pull elements from live Revit and write/merge into a BIMCraft .bimc project.

    Preserves bimmux_sync_key, revit_unique_id, and existing native BIMCraft families/views/sheets
    when merge_with_active=True (creates a .bak backup before overwriting an active file).
    Set drawings=True to include 2D drawing views, annotations, and annotation types (Scene/BIM IR v0.4).
    """
    bimmux_exe = _find_bimmux()
    active_path = _active_bimc_path()

    if output_path.strip():
        out_bimc = Path(output_path.strip())
    elif active_path is not None:
        out_bimc = active_path.with_name(f"{active_path.stem}_pulled{active_path.suffix}")
    else:
        out_bimc = Path(tempfile.gettempdir()) / "revit_pulled.bimc"

    work_dir = Path(tempfile.mkdtemp(prefix="bimmux_pull_"))
    ir_path = work_dir / "pulled.ir.json"

    try:
        pull_cmd = [
            bimmux_exe,
            "pull",
            "--target",
            target,
            "--origin",
            "internal",
            "--units",
            "mm",
            "--inserts-as-instances",
            "--out",
            str(ir_path),
        ]
        if categories.strip():
            pull_cmd.extend(["--categories", categories.strip()])
        if tracked_only:
            pull_cmd.append("--tracked-only")
        if drawings:
            pull_cmd.append("--drawings")
        if doc.strip():
            pull_cmd.extend(["--doc", doc.strip()])

        r_pull = subprocess.run(
            pull_cmd, capture_output=True, text=True, encoding="utf-8", timeout=max(30, timeout_sec)
        )
        if r_pull.returncode != 0:
            return f"bimmux pull failed ({r_pull.returncode}): {(r_pull.stderr or r_pull.stdout).strip()}"

        # Create a safety backup if overwriting an existing .bimc in place
        if out_bimc.is_file():
            backup = out_bimc.with_suffix(out_bimc.suffix + ".bak")
            shutil.copy2(out_bimc, backup)

        write_cmd = [bimmux_exe, "bimcraft", "write", str(out_bimc), str(ir_path), "--json"]
        if merge_with_active and active_path is not None and active_path.is_file():
            write_cmd.extend(["--base", str(active_path)])
        if drawings and prune_drawings:
            write_cmd.append("--prune-drawings")

        r_write = subprocess.run(
            write_cmd, capture_output=True, text=True, encoding="utf-8", timeout=max(30, timeout_sec)
        )
        if r_write.returncode != 0:
            return f"bimmux bimcraft write failed ({r_write.returncode}): {(r_write.stderr or r_write.stdout).strip()}"

        out_line = (r_write.stdout or "").strip().splitlines()[-1]
        res = json.loads(out_line)
        merged_note = " (merged into active base)" if (merge_with_active and active_path) else ""
        return (
            f"Pulled from Revit {target} -> {out_bimc}{merged_note}: "
            f"{res.get('elements_written', 0)} elements ({res.get('elements_updated_in_base', 0)} updated in-place). "
            f"Open/reload '{out_bimc.name}' in BIMCraft to view changes."
        )
    finally:
        shutil.rmtree(work_dir, ignore_errors=True)
