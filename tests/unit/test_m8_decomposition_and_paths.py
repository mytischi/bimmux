"""Stage 4 (M8 / ARC-53) unit tests: Rhino decomposition, Windows Registry auto-detect,
shared geometry-defaults.json, and IR v0.2 MEP support in audit/UI/Rhino.
"""

from __future__ import annotations

import argparse
import copy
import json
import shutil
import subprocess
import sys
from pathlib import Path
from typing import Any

import jsonschema
import pytest

REPO_ROOT = Path(__file__).resolve().parents[2]
for _rel in ("adapters/rhino", "adapters/blender", "adapters/sketchup", "filters", "ui"):
    _p = str(REPO_ROOT / _rel)
    if _p not in sys.path:
        sys.path.insert(0, _p)

import bimpipe_audit  # noqa: E402
import bimpipe_blender  # noqa: E402
import bimpipe_rhino  # noqa: E402
import bimpipe_ui  # noqa: E402
import skp_capi  # noqa: E402


# ---------------------------------------------------------------------------
# Helpers: In-memory mock winreg (never touches real OS Registry)
# ---------------------------------------------------------------------------


class _FakeRegKey:
    def __init__(self, path: str, hive: int) -> None:
        self.path = path
        self.hive = hive

    def Close(self) -> None:  # noqa: N802
        return None

    def __enter__(self) -> "_FakeRegKey":
        return self

    def __exit__(self, exc_type: Any, exc: Any, tb: Any) -> None:
        self.Close()


class FakeWinReg:
    """Minimal in-memory mock implementing the winreg subset used by adapters."""

    HKEY_LOCAL_MACHINE = 0x80000002
    HKEY_CURRENT_USER = 0x80000001

    def __init__(self, tree: dict[tuple[int, str], dict[str, Any]]) -> None:
        # Normalize subkeys to lowercase for case-insensitive Windows registry lookup.
        self._tree: dict[tuple[int, str], dict[str, Any]] = {}
        self._children: dict[tuple[int, str], list[str]] = {}
        for (hive, subkey), values in tree.items():
            norm = subkey.strip("\\").lower()
            self._tree[(hive, norm)] = {k.lower(): v for k, v in values.items()}
            # Ensure intermediate parent keys exist for OpenKey + EnumKey traversal.
            parts = subkey.strip("\\").split("\\")
            for depth in range(len(parts) - 1):
                parent = "\\".join(parts[: depth + 1]).lower()
                child_orig = parts[depth + 1]
                self._tree.setdefault((hive, parent), {})
                kids = self._children.setdefault((hive, parent), [])
                if all(k.lower() != child_orig.lower() for k in kids):
                    kids.append(child_orig)

    def OpenKey(self, key: Any, sub_key: str) -> _FakeRegKey:  # noqa: N802
        if isinstance(key, _FakeRegKey):
            hive = key.hive
            full = f"{key.path}\\{sub_key}".strip("\\")
        else:
            hive = int(key)
            full = sub_key.strip("\\")
        if (hive, full.lower()) not in self._tree:
            raise FileNotFoundError(f"Registry key not found: {full}")
        return _FakeRegKey(full, hive)

    def QueryValueEx(self, key: _FakeRegKey, name: str) -> tuple[Any, int]:  # noqa: N802
        vals = self._tree.get((key.hive, key.path.lower()), {})
        low = name.lower()
        if low not in vals:
            raise FileNotFoundError(f"Registry value not found: {key.path}\\{name}")
        return vals[low], 1

    def EnumKey(self, key: _FakeRegKey, index: int) -> str:  # noqa: N802
        kids = self._children.get((key.hive, key.path.lower()), [])
        if index < 0 or index >= len(kids):
            raise OSError("No more data is available")
        return kids[index]


def _make_clean_mep_v02_ir(units: str = "mm") -> dict[str, Any]:
    s = 1.0 if units == "mm" else 0.001
    return {
        "schema_version": "0.2",
        "units": units,
        "coord_system": {"origin": "project_base", "offset": [0, 0, 0], "rotation_deg": 0},
        "source": {"id": "unit:mep-v02", "tool": "pytest"},
        "elements": [
            {"sync_key": "level/L01", "kind": "level", "name": "L01", "elevation": 0.0},
            {"sync_key": "level/L02", "kind": "level", "name": "L02", "elevation": 3600.0 * s},
            {
                "sync_key": "mep/L1/pipe/cold_water_01",
                "kind": "pipe",
                "name": "CW-Main-01",
                "level": "L01",
                "system_type": "Domestic Cold Water",
                "diameter_mm": 100.0,
                "curve": {
                    "type": "line",
                    "start": [1000.0 * s, 2000.0 * s, 2800.0 * s],
                    "end": [8000.0 * s, 2000.0 * s, 2800.0 * s],
                },
                "connectors": [
                    {"id": "c0", "point": [1000.0 * s, 2000.0 * s, 2800.0 * s], "domain": "piping", "diameter_mm": 100.0},
                    {"id": "c1", "point": [8000.0 * s, 2000.0 * s, 2800.0 * s], "domain": "piping", "diameter_mm": 100.0},
                ],
            },
            {
                "sync_key": "mep/L1/duct/supply_01",
                "kind": "duct",
                "name": "SA-Trunk-01",
                "level": "L01",
                "system_type": "Supply Air",
                "shape": "rectangular",
                "width_mm": 500.0,
                "height_mm": 300.0,
                "curve": {
                    "type": "line",
                    "start": [1000.0 * s, 4000.0 * s, 3000.0 * s],
                    "end": [9000.0 * s, 4000.0 * s, 3000.0 * s],
                },
            },
            {
                "sync_key": "mep/L1/tray/power_01",
                "kind": "cable_tray",
                "name": "CT-Power-01",
                "level": "L01",
                "system_type": "Power",
                "width_mm": 300.0,
                "height_mm": 100.0,
                "curve": {
                    "type": "line",
                    "start": [1000.0 * s, 5500.0 * s, 2900.0 * s],
                    "end": [8500.0 * s, 5500.0 * s, 2900.0 * s],
                },
            },
            {
                "sync_key": "mep/L1/conduit/lighting_01",
                "kind": "conduit",
                "name": "CND-01",
                "level": "L01",
                "diameter_mm": 32.0,
                "curve": {
                    "type": "line",
                    "start": [2000.0 * s, 6200.0 * s, 2950.0 * s],
                    "end": [6000.0 * s, 6200.0 * s, 2950.0 * s],
                },
            },
            {
                "sync_key": "mep/L1/equip/ahu_01",
                "kind": "mep_equipment",
                "name": "AHU-01",
                "level": "L01",
                "category": "OST_MechanicalEquipment",
                "system_type": "Supply Air",
                "location": [1000.0 * s, 4000.0 * s, 0.0],
                "width_mm": 1200.0,
                "depth_mm": 900.0,
                "height_mm": 1500.0,
            },
        ],
    }


# ---------------------------------------------------------------------------
# 1. Rhino adapter decomposition, backwards compatibility & MEP .3dm roundtrip
# ---------------------------------------------------------------------------


def test_rhino_adapter_submodules_and_lean_entrypoint() -> None:
    import rhino_adapter
    from rhino_adapter import geometry, ir_export, ir_import, live_bridge, paths

    # All 5 decomposed submodules exist and expose expected functions
    assert callable(paths.find_rhinocode_exe)
    assert callable(paths.find_rhino_exe)
    assert callable(geometry.curve_to_ir_segments)
    assert callable(geometry.ir_curve_to_rhino)
    assert callable(geometry.unit_scale_factor)
    assert callable(ir_export.cmd_read)
    assert callable(ir_export.cmd_init_map)
    assert callable(ir_import.cmd_write)
    assert callable(ir_import.write_ir_to_3dm)
    assert callable(live_bridge.cmd_live)
    assert callable(live_bridge.resolve_live_transport)

    # Backwards-compatible symbols remain re-exported from bimpipe_rhino
    for sym in (
        "UNIT_TO_MM",
        "LAYER_COLORS",
        "slugify",
        "unit_scale_factor",
        "pt3",
        "curve_to_ir_segments",
        "ir_curve_to_rhino",
        "mesh_to_ir",
        "match_rule",
        "infer_default_rule",
        "cmd_read",
        "cmd_write",
        "cmd_init_map",
        "find_rhinocode_exe",
        "find_rhino_exe",
        "resolve_live_transport",
        "cmd_live",
        "build_parser",
        "main",
    ):
        assert hasattr(bimpipe_rhino, sym), f"Missing re-export bimpipe_rhino.{sym}"

    assert bimpipe_rhino.find_rhinocode_exe is paths.find_rhinocode_exe
    assert bimpipe_rhino.cmd_read is ir_export.cmd_read
    assert bimpipe_rhino.cmd_write is ir_import.cmd_write
    assert bimpipe_rhino.cmd_live is live_bridge.cmd_live
    assert "BIMPIPE::MEP" in rhino_adapter.LAYER_COLORS

    # Entrypoint stays lean (~150-250 LOC)
    entry_lines = (REPO_ROOT / "adapters" / "rhino" / "bimpipe_rhino.py").read_text(encoding="utf-8").splitlines()
    assert len(entry_lines) <= 250, f"bimpipe_rhino.py should be <= 250 LOC, got {len(entry_lines)}"


def test_rhino_3dm_mep_v02_export_to_mep_layer_and_roundtrip(tmp_path: Path) -> None:
    rhino3dm = pytest.importorskip("rhino3dm")
    pytest.importorskip("yaml")

    schema_v02 = json.loads((REPO_ROOT / "schema" / "scene-ir.v0.2.json").read_text(encoding="utf-8"))
    validator_v02 = jsonschema.Draft202012Validator(schema_v02)

    mep_doc = _make_clean_mep_v02_ir("mm")
    assert list(validator_v02.iter_errors(mep_doc)) == []

    in_json = tmp_path / "mep_in.ir.json"
    in_json.write_text(json.dumps(mep_doc, indent=2), encoding="utf-8")
    out_3dm = tmp_path / "mep_out.3dm"
    out_json = tmp_path / "mep_rt.ir.json"

    rc_w = bimpipe_rhino.cmd_write(argparse.Namespace(out=str(out_3dm), input=str(in_json), no_analysis=True))
    assert rc_w == 0
    assert out_3dm.is_file()

    # Inspect .3dm directly: all 5 MEP objects are placed on BIMPIPE::MEP
    model = rhino3dm.File3dm.Read(str(out_3dm))
    assert model is not None
    layer_by_idx = {lyr.Index: lyr.FullPath for lyr in model.Layers}
    mep_objs = [obj for obj in model.Objects if layer_by_idx.get(obj.Attributes.LayerIndex) == "BIMPIPE::MEP"]
    assert len(mep_objs) == 5

    # Curves for pipe/duct/cable_tray/conduit and Mesh box for mep_equipment
    mep_by_kind = {obj.Attributes.GetUserString("bimpipe_kind"): obj.Geometry for obj in mep_objs}
    for lin_kind in ("pipe", "duct", "cable_tray", "conduit"):
        assert isinstance(mep_by_kind[lin_kind], rhino3dm.Curve)
    assert isinstance(mep_by_kind["mep_equipment"], rhino3dm.Mesh)

    # Read back into IR v0.2 and validate against scene-ir.v0.2.json
    rc_r = bimpipe_rhino.cmd_read(
        argparse.Namespace(
            file=str(out_3dm),
            map=None,
            units="mm",
            source_id="unit:rhino-mep-rt",
            blobs_dir=str(tmp_path / "blobs"),
            include_hidden=False,
            out=str(out_json),
        )
    )
    assert rc_r == 0
    rt_doc = json.loads(out_json.read_text(encoding="utf-8"))
    assert rt_doc["schema_version"] == "0.2"
    errors = list(validator_v02.iter_errors(rt_doc))
    assert not errors, f"Roundtrip MEP IR failed v0.2 validation: {errors[:3]}"
    by_key = {el["sync_key"]: el for el in rt_doc["elements"]}
    assert by_key["mep/L1/pipe/cold_water_01"]["diameter_mm"] == 100.0
    assert by_key["mep/L1/duct/supply_01"]["width_mm"] == 500.0
    assert by_key["mep/L1/equip/ahu_01"]["kind"] == "mep_equipment"


# ---------------------------------------------------------------------------
# 2. Path auto-detection: Rhino, Blender, SketchUp (env + mocked Registry + fallback)
# ---------------------------------------------------------------------------


def test_rhino_paths_env_registry_which_and_fallback(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    from rhino_adapter import paths as rhino_paths

    # Clear env overrides & isolate ProgramFiles
    for var in ("BIMPIPE_RHINO_EXE", "BIMPIPE_RHINOCODE_EXE", "RHINOCODE_EXE", "ProgramFiles", "ProgramW6432"):
        monkeypatch.delenv(var, raising=False)
    monkeypatch.setattr(shutil, "which", lambda _name: None)

    # 1. Env override precedence (BIMPIPE_RHINOCODE_EXE & RHINOCODE_EXE & BIMPIPE_RHINO_EXE)
    env_dir = tmp_path / "env_rhino"
    env_dir.mkdir()
    env_rc = env_dir / "rhinocode.exe"
    env_rh = env_dir / "Rhino.exe"
    env_rc.write_bytes(b"")
    env_rh.write_bytes(b"")

    monkeypatch.setattr(rhino_paths, "winreg", None)
    monkeypatch.setenv("RHINOCODE_EXE", str(env_rc))
    assert rhino_paths.find_rhinocode_exe() == env_rc
    assert rhino_paths.find_rhino_exe() == env_rh

    monkeypatch.delenv("RHINOCODE_EXE")
    monkeypatch.setenv("BIMPIPE_RHINO_EXE", str(env_rh))
    assert rhino_paths.find_rhino_exe() == env_rh
    assert rhino_paths.find_rhinocode_exe() == env_rc
    monkeypatch.delenv("BIMPIPE_RHINO_EXE")

    # 2. Mocked Windows Registry (prefers Rhino 9.0 over 8.0, handles InstallPath + Path + App Paths)
    r8_sys = tmp_path / "reg" / "Rhino 8" / "System"
    r9_sys = tmp_path / "reg" / "Rhino 9" / "System"
    r8_sys.mkdir(parents=True)
    r9_sys.mkdir(parents=True)
    r8_rc = r8_sys / "rhinocode.exe"
    r9_rc = r9_sys / "rhinocode.exe"
    r9_exe = r9_sys / "Rhino.exe"
    r8_rc.write_bytes(b"")
    r9_rc.write_bytes(b"")
    r9_exe.write_bytes(b"")

    fake_reg = FakeWinReg(
        {
            (FakeWinReg.HKEY_LOCAL_MACHINE, r"SOFTWARE\McNeel\Rhinoceros\8.0\Install"): {
                "InstallPath": str(r8_sys.parent),
            },
            (FakeWinReg.HKEY_LOCAL_MACHINE, r"SOFTWARE\McNeel\Rhinoceros\9.0\Install"): {
                "Path": str(r9_sys),
            },
        }
    )
    monkeypatch.setattr(rhino_paths, "winreg", fake_reg)
    assert rhino_paths.find_rhinocode_exe() == r9_rc
    assert rhino_paths.find_rhino_exe() == r9_exe

    # App Paths\Rhino.exe fallback when McNeel keys absent
    app_reg = FakeWinReg(
        {
            (FakeWinReg.HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\Rhino.exe"): {
                "": str(r9_exe),
            }
        }
    )
    monkeypatch.setattr(rhino_paths, "winreg", app_reg)
    assert rhino_paths.find_rhino_exe() == r9_exe
    assert rhino_paths.find_rhinocode_exe() == r9_rc

    # 3. Linux/macOS CI (winreg=None) -> shutil.which -> dynamic %ProgramFiles% fallback
    monkeypatch.setattr(rhino_paths, "winreg", None)
    which_rc = tmp_path / "bin" / "rhinocode"
    which_rc.parent.mkdir()
    which_rc.write_bytes(b"")
    monkeypatch.setattr(shutil, "which", lambda name: str(which_rc) if name == "rhinocode" else None)
    assert rhino_paths.find_rhinocode_exe() == which_rc

    monkeypatch.setattr(shutil, "which", lambda _name: None)
    pf_dir = tmp_path / "PF"
    pf_rc = pf_dir / "Rhino 8" / "System" / "rhinocode.exe"
    pf_rc.parent.mkdir(parents=True)
    pf_rc.write_bytes(b"")
    monkeypatch.setenv("ProgramFiles", str(pf_dir))
    assert rhino_paths.find_rhinocode_exe() == pf_rc


def test_blender_paths_env_registry_and_fallback(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    for var in ("BIMPIPE_BLENDER_EXE", "BLENDER_EXE", "ProgramFiles", "ProgramW6432", "LOCALAPPDATA", "LocalAppData"):
        monkeypatch.delenv(var, raising=False)
    monkeypatch.setattr(shutil, "which", lambda _name: None)
    monkeypatch.setattr(bimpipe_blender, "winreg", None)

    # 1. Env var override (BIMPIPE_BLENDER_EXE and BLENDER_EXE)
    env_b = tmp_path / "env_blender" / "blender.exe"
    env_b.parent.mkdir()
    env_b.write_bytes(b"")
    monkeypatch.setenv("BIMPIPE_BLENDER_EXE", str(env_b))
    assert bimpipe_blender.find_blender_exe() == env_b
    monkeypatch.delenv("BIMPIPE_BLENDER_EXE")

    monkeypatch.setenv("BLENDER_EXE", str(env_b))
    assert bimpipe_blender.find_blender_exe() == env_b
    monkeypatch.delenv("BLENDER_EXE")

    # 2. Mocked Registry: BlenderFoundation + Uninstall + App Paths
    b42 = tmp_path / "reg_b" / "Blender 4.2" / "blender.exe"
    b50 = tmp_path / "reg_b" / "Blender 5.0" / "blender.exe"
    b42.parent.mkdir(parents=True)
    b50.parent.mkdir(parents=True)
    b42.write_bytes(b"")
    b50.write_bytes(b"")

    fake_reg = FakeWinReg(
        {
            (FakeWinReg.HKEY_LOCAL_MACHINE, r"SOFTWARE\BlenderFoundation"): {
                "Install_Dir": str(b42.parent),
            },
            (
                FakeWinReg.HKEY_LOCAL_MACHINE,
                r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\{BLENDER-50}",
            ): {
                "DisplayName": "Blender 5.0",
                "InstallLocation": str(b50.parent),
            },
        }
    )
    monkeypatch.setattr(bimpipe_blender, "winreg", fake_reg)
    # Newest version (5.0) is preferred over 4.2
    assert bimpipe_blender.find_blender_exe() == b50
    discovered = bimpipe_blender.discover_blenders()
    assert discovered == [b50, b42]

    # 3. Dynamic %ProgramFiles% / %LocalAppData% fallback when winreg=None
    monkeypatch.setattr(bimpipe_blender, "winreg", None)
    la_root = tmp_path / "LocalApp"
    la_b = la_root / "Programs" / "Blender Foundation" / "Blender 4.3" / "blender.exe"
    la_b.parent.mkdir(parents=True)
    la_b.write_bytes(b"")
    monkeypatch.setenv("LOCALAPPDATA", str(la_root))
    assert bimpipe_blender.find_blender_exe() == la_b


def test_sketchup_paths_env_registry_and_fallback(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    for var in ("BIMPIPE_SKETCHUP_API_DLL", "BIMPIPE_SKETCHUP_EXE", "ProgramFiles", "ProgramW6432"):
        monkeypatch.delenv(var, raising=False)
    monkeypatch.setattr(skp_capi, "winreg", None)

    # 1. Env var overrides (BIMPIPE_SKETCHUP_API_DLL & BIMPIPE_SKETCHUP_EXE)
    env_su = tmp_path / "env_su"
    env_su.mkdir()
    env_dll = env_su / "SketchUpAPI.dll"
    env_exe = env_su / "SketchUp.exe"
    env_dll.write_bytes(b"")
    env_exe.write_bytes(b"")

    monkeypatch.setenv("BIMPIPE_SKETCHUP_API_DLL", str(env_dll))
    monkeypatch.setenv("BIMPIPE_SKETCHUP_EXE", str(env_exe))
    assert skp_capi.resolve_sdk_dll() == env_dll
    installs = skp_capi.discover_sketchup_installs()
    assert installs[0]["sdk_dll"] == str(env_dll)
    assert installs[0]["exe"] == str(env_exe)

    monkeypatch.delenv("BIMPIPE_SKETCHUP_API_DLL")
    monkeypatch.delenv("BIMPIPE_SKETCHUP_EXE")

    # 2. Mocked Registry: HKLM\SOFTWARE\SketchUp, HKLM\SOFTWARE\Trimble, Uninstall
    su24_dir = tmp_path / "reg_su" / "SketchUp 2024" / "SketchUp"
    su26_dir = tmp_path / "reg_su" / "Trimble" / "SketchUp 2026" / "SketchUp"
    su24_dir.mkdir(parents=True)
    su26_dir.mkdir(parents=True)
    su24_dll = su24_dir / "SketchUpAPI.dll"
    su26_dll = su26_dir / "SketchUpAPI.dll"
    su26_exe = su26_dir / "SketchUp.exe"
    su24_dll.write_bytes(b"")
    su26_dll.write_bytes(b"")
    su26_exe.write_bytes(b"")

    fake_reg = FakeWinReg(
        {
            (FakeWinReg.HKEY_LOCAL_MACHINE, r"SOFTWARE\SketchUp\SketchUp 2024"): {
                "InstallLocation": str(su24_dir.parent),
            },
            (FakeWinReg.HKEY_LOCAL_MACHINE, r"SOFTWARE\Trimble\SketchUp 2026"): {
                "InstallPath": str(su26_dir.parent),
            },
        }
    )
    monkeypatch.setattr(skp_capi, "winreg", fake_reg)
    assert skp_capi.resolve_sdk_dll() == su26_dll
    reg_installs = skp_capi.discover_sketchup_installs()
    assert [i["version"] for i in reg_installs] == ["2026", "2024"]
    assert reg_installs[0]["exe"] == str(su26_exe)

    # 3. Dynamic %ProgramFiles% fallback when winreg=None
    monkeypatch.setattr(skp_capi, "winreg", None)
    pf_dir = tmp_path / "PF_SU"
    pf_dll = pf_dir / "SketchUp" / "SketchUp 2025" / "SketchUp" / "SketchUpAPI.dll"
    pf_dll.parent.mkdir(parents=True)
    pf_dll.write_bytes(b"")
    monkeypatch.setenv("ProgramFiles", str(pf_dir))
    assert skp_capi.resolve_sdk_dll() == pf_dll


# ---------------------------------------------------------------------------
# 3. Single Source of Truth schema/geometry-defaults.json in audit, UI & Rhino
# ---------------------------------------------------------------------------


def test_geometry_defaults_single_source_of_truth() -> None:
    from rhino_adapter import geometry as rhino_geom

    canonical = json.loads((REPO_ROOT / "schema" / "geometry-defaults.json").read_text(encoding="utf-8"))

    numeric_keys = [
        "wall_thickness_mm",
        "wall_default_height_mm",
        "floor_thickness_mm",
        "roof_thickness_mm",
        "ceiling_thickness_mm",
        "column_width_mm",
        "column_depth_mm",
        "column_default_height_mm",
        "beam_width_mm",
        "beam_height_mm",
        "pipe_diameter_mm",
        "duct_width_mm",
        "duct_height_mm",
        "duct_diameter_mm",
        "cable_tray_width_mm",
        "cable_tray_height_mm",
        "conduit_diameter_mm",
        "mep_equipment_size_mm",
        "short_segment_min_mm",
        "loop_closure_max_gap_mm",
        "large_coord_max_m",
    ]
    for k in numeric_keys:
        assert bimpipe_audit.GEOMETRY_DEFAULTS[k] == canonical[k], f"audit mismatch on {k}"
        assert bimpipe_ui.GEOMETRY_DEFAULTS[k] == canonical[k], f"ui mismatch on {k}"
        assert rhino_geom.GEOMETRY_DEFAULTS[k] == canonical[k], f"rhino mismatch on {k}"

    assert bimpipe_audit.MAX_ORIGIN_DISTANCE_M == canonical["large_coord_max_m"]
    assert bimpipe_audit.MIN_SEGMENT_LENGTH_M == pytest.approx(canonical["short_segment_min_mm"] / 1000.0)
    assert bimpipe_audit.LOOP_CLOSURE_MAX_GAP_M == pytest.approx(canonical["loop_closure_max_gap_mm"] / 1000.0)
    assert bimpipe_audit.WALL_THICKNESS_M == pytest.approx(canonical["wall_thickness_mm"] / 1000.0)
    assert bimpipe_audit.FLOOR_THICKNESS_M == pytest.approx(canonical["floor_thickness_mm"] / 1000.0)
    assert bimpipe_audit.COLUMN_WIDTH_M == pytest.approx(canonical["column_width_mm"] / 1000.0)
    assert bimpipe_audit.BEAM_WIDTH_M == pytest.approx(canonical["beam_width_mm"] / 1000.0)
    assert bimpipe_audit.BEAM_HEIGHT_M == pytest.approx(canonical["beam_height_mm"] / 1000.0)


def test_ui_renders_mep_v02_elements_with_shared_defaults_and_distinct_colors() -> None:
    mep_doc = _make_clean_mep_v02_ir("mm")
    # Also add a wall + column with omitted height/dims to confirm geometry-defaults.json sizes are used
    mep_doc["elements"].extend(
        [
            {
                "sync_key": "arch/L1/wall/sample",
                "kind": "wall",
                "level": "L01",
                "curve": {"type": "line", "start": [0, 0, 0], "end": [4000, 0, 0]},
            },
            {
                "sync_key": "str/L1/col/sample",
                "kind": "column",
                "level": "L01",
                "base_point": [2000, 2000, 0],
            },
        ]
    )

    lite = bimpipe_ui._extract_lite_geometry(mep_doc)
    by_key = {it["sync_key"]: it for it in lite["items"]}

    mep_keys = [
        "mep/L1/pipe/cold_water_01",
        "mep/L1/duct/supply_01",
        "mep/L1/tray/power_01",
        "mep/L1/conduit/lighting_01",
        "mep/L1/equip/ahu_01",
    ]
    colors_seen: set[tuple[int, int, int]] = set()
    for mk in mep_keys:
        assert mk in by_key, f"MEP element {mk} missing from UI preview"
        assert len(by_key[mk]["segments"]) >= 12
        col = by_key[mk]["color"]
        assert isinstance(col, list) and len(col) == 3
        colors_seen.add((col[0], col[1], col[2]))
    assert len(colors_seen) == 5, "Each MEP kind should have a distinct preview RGB color"

    # Verify wall default thickness/height and column default width/height match geometry-defaults.json
    wall_pts = [pt for seg in by_key["arch/L1/wall/sample"]["segments"] for pt in seg]
    assert max(p[2] for p in wall_pts) == pytest.approx(bimpipe_ui.GEOMETRY_DEFAULTS["wall_default_height_mm"])
    assert max(p[1] for p in wall_pts) - min(p[1] for p in wall_pts) == pytest.approx(
        bimpipe_ui.GEOMETRY_DEFAULTS["wall_thickness_mm"]
    )

    col_pts = [pt for seg in by_key["str/L1/col/sample"]["segments"] for pt in seg]
    assert max(p[0] for p in col_pts) - min(p[0] for p in col_pts) == pytest.approx(
        bimpipe_ui.GEOMETRY_DEFAULTS["column_width_mm"]
    )
    assert max(p[2] for p in col_pts) == pytest.approx(bimpipe_ui.GEOMETRY_DEFAULTS["column_default_height_mm"])

    # Also verify units="m" scales mm dimensions cleanly without blowing up bbox
    lite_m = bimpipe_ui._extract_lite_geometry(_make_clean_mep_v02_ir("m"))
    assert lite_m["bbox"]["max"][0] < 20.0
    assert lite_m["bbox"]["max"][2] < 5.0


# ---------------------------------------------------------------------------
# 4. bimpipe_audit --profile bim-ready on IR v0.2 MEP scenes
# ---------------------------------------------------------------------------


def test_audit_bim_ready_passes_on_clean_mep_v02_scene_and_cli() -> None:
    schema_v02 = json.loads((REPO_ROOT / "schema" / "scene-ir.v0.2.json").read_text(encoding="utf-8"))
    validator_v02 = jsonschema.Draft202012Validator(schema_v02)
    doc = _make_clean_mep_v02_ir("mm")
    assert list(validator_v02.iter_errors(doc)) == []

    # Standard profile
    std_rep = bimpipe_audit.audit_scene(copy.deepcopy(doc), profile="standard")
    assert std_rep["ok"] is True
    assert std_rep["summary"]["fail"] == 0
    assert std_rep["summary"]["warn"] == 0
    assert std_rep["summary"]["scene_bbox_m"] is not None

    # BIM-ready profile
    bim_rep = bimpipe_audit.audit_scene(copy.deepcopy(doc), profile="bim-ready")
    assert bim_rep["ok"] is True
    assert bim_rep["summary"]["fail"] == 0
    assert bim_rep["summary"]["warn"] == 0
    assert bim_rep["defects"] == []

    # CLI execution with --profile bim-ready --fail-on warn -> exit 0
    script = REPO_ROOT / "filters" / "bimpipe_audit.py"
    proc = subprocess.run(
        [sys.executable, str(script), "-", "--profile", "bim-ready", "--fail-on", "warn"],
        input=json.dumps(doc),
        capture_output=True,
        text=True,
        encoding="utf-8",
        timeout=30,
    )
    assert proc.returncode == 0, proc.stderr


def test_audit_bim_ready_catches_mep_short_segment_large_coords_key_and_level() -> None:
    doc = _make_clean_mep_v02_ir("mm")
    doc["elements"].extend(
        [
            # 1. SHORT_SEGMENT (fail): 2mm pipe
            {
                "sync_key": "mep/L1/pipe/micro_stub",
                "kind": "pipe",
                "level": "L01",
                "diameter_mm": 50.0,
                "curve": {"type": "line", "start": [3000, 3000, 2800], "end": [3002, 3000, 2800]},
            },
            # 2. LARGE_COORDINATES (fail): duct at 600m from origin
            {
                "sync_key": "mep/L1/duct/far_out",
                "kind": "duct",
                "level": "L01",
                "width_mm": 400.0,
                "height_mm": 250.0,
                "curve": {"type": "line", "start": [600000, 0, 3000], "end": [605000, 0, 3000]},
            },
            # 3. LARGE_COORDINATES (fail) on mep_equipment + MISSING_LEVEL_DECLARATION (warn)
            {
                "sync_key": "mep/L99/equip/far_chiller",
                "kind": "mep_equipment",
                "level": "L99_Undeclared",
                "location": [0, 550000, 0],
            },
            # 4. NON_DETERMINISTIC_KEY (warn) + LARGE_COORDINATES on connector point
            {
                "sync_key": "550e8400-e29b-41d4-a716-446655440000",
                "kind": "conduit",
                "level": "L01",
                "curve": {"type": "line", "start": [1000, 1000, 2900], "end": [3000, 1000, 2900]},
                "connectors": [{"id": "far_port", "point": [520000, 1000, 2900], "domain": "conduit"}],
            },
        ]
    )

    rep = bimpipe_audit.audit_scene(doc, profile="bim-ready")
    assert rep["ok"] is False

    short_hits = [d for d in rep["defects"] if d["code"] == "SHORT_SEGMENT"]
    assert len(short_hits) == 1
    assert short_hits[0]["sync_key"] == "mep/L1/pipe/micro_stub"
    assert short_hits[0]["status"] == "fail"
    assert short_hits[0]["metrics"]["length_mm"] == 2.0

    large_keys = {d["sync_key"] for d in rep["defects"] if d["code"] == "LARGE_COORDINATES"}
    assert {
        "mep/L1/duct/far_out",
        "mep/L99/equip/far_chiller",
        "550e8400-e29b-41d4-a716-446655440000",
    }.issubset(large_keys)

    lvl_hits = [d for d in rep["defects"] if d["code"] == "MISSING_LEVEL_DECLARATION"]
    assert any(d["sync_key"] == "mep/L99/equip/far_chiller" for d in lvl_hits)

    key_hits = [d for d in rep["defects"] if d["code"] == "NON_DETERMINISTIC_KEY"]
    assert any(d["sync_key"] == "550e8400-e29b-41d4-a716-446655440000" for d in key_hits)
