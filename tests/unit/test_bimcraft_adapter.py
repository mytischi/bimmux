"""Unit & integration tests for ARC-65 (BIMCraft -> bimmux IR v0.3 adapter, family_map, PyAddin)."""

from __future__ import annotations

import ast
import json
import os
import shutil
import subprocess
import zipfile
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parents[2]
SCHEMA_V03_PATH = ROOT / "schema" / "scene-ir.v0.3.json"
PYADDIN_DIR = ROOT / "adapters" / "bimcraft" / "pyaddin"
PYADDIN_PATH = PYADDIN_DIR / "Sync to Revit - bimmux.py"
PULL_PYADDIN_PATH = PYADDIN_DIR / "Pull from Revit - bimmux.py"
EXAMPLE_MAP_PATH = ROOT / "adapters" / "bimcraft" / "family_map.example.yaml"


def _find_bimmux_bin() -> Path | None:
    env_bin = os.environ.get("BIMMUX_BIN")
    if env_bin:
        p = Path(env_bin)
        return p if p.is_file() else None
    exe_name = "bimmux.exe" if os.name == "nt" else "bimmux"
    for rel in (
        ROOT / "target" / "release" / exe_name,
        ROOT / "target" / "debug" / exe_name,
        ROOT / "cli" / "target" / "release" / exe_name,
    ):
        if rel.is_file():
            return rel
    which = shutil.which("bimmux")
    return Path(which) if which else None


def test_pyaddin_parses_and_family_map_valid_yaml():
    ast.parse(PYADDIN_PATH.read_text(encoding="utf-8"), filename=str(PYADDIN_PATH))
    ast.parse(PULL_PYADDIN_PATH.read_text(encoding="utf-8"), filename=str(PULL_PYADDIN_PATH))
    cfg = yaml.safe_load(EXAMPLE_MAP_PATH.read_text(encoding="utf-8"))
    assert isinstance(cfg, dict)
    assert cfg.get("map_version") == "0.1"
    assert "Single Door" in (cfg.get("families") or {})
    assert "door" in (cfg.get("categories") or {})


def test_bimcraft_pyaddin_script_names_match_bimcraft_rule():
    """Confirm every bundled BIMCraft PyAddin script satisfies BIMCraft's store::check_name rule."""
    scripts = sorted(PYADDIN_DIR.glob("*.py"))
    names = {p.name for p in scripts}
    assert "Sync to Revit - bimmux.py" in names
    assert "Pull from Revit - bimmux.py" in names
    assert "Sync to Revit (bimmux).py" not in names
    assert "Pull from Revit (bimmux).py" not in names

    for path in scripts:
        stem = path.stem
        assert 1 <= len(stem) <= 64, f"Script name too long or empty: {path.name}"
        assert not stem.startswith((" ", "-")), f"Script name starts with space or '-': {path.name}"
        assert not stem.endswith(" "), f"Script name ends with space: {path.name}"
        assert all(c.isalnum() or c in (" ", "_", "-") for c in stem), (
            f"Script name '{path.name}' contains characters forbidden by BIMCraft (allowed: letters, digits, space, _, -)"
        )


def test_schema_v03_is_valid_draft202012():
    jsonschema = pytest.importorskip("jsonschema")
    schema = json.loads(SCHEMA_V03_PATH.read_text(encoding="utf-8"))
    jsonschema.Draft202012Validator.check_schema(schema)
    assert "0.3" in schema["properties"]["schema_version"]["enum"]
    assert "family_definitions" in schema["properties"]
    assert "system_types" in schema["properties"]
    assert "materials" in schema["properties"]


def test_bimmux_bimcraft_read_zip_and_init_map_validate_against_ir_v03(tmp_path: Path):
    exe = _find_bimmux_bin()
    if exe is None:
        pytest.skip("bimmux Rust binary not available in this environment")
    jsonschema = pytest.importorskip("jsonschema")

    # 1. Seed family_map.yaml from a synthetic families.csv via `bimmux bimcraft init-map`
    csv_file = tmp_path / "families.csv"
    csv_file.write_text(
        "id,lib,rev,status,path,file,title,category,revit_ver\n"
        "DR-001,NWDS,v1.0,stamped,2026/NWDS/Двери/NWDS_Door.rfa,NWDS_Door.rfa,NWDS_Door,Двери,2026\n"
        "WN-001,EN,v1.0,stamped,2026/EN/Windows/Window_1Sash.rfa,Window_1Sash.rfa,Window_1Sash,Окна,2026\n",
        encoding="utf-8",
    )
    map_out = tmp_path / "family_map.yaml"
    r_init = subprocess.run(
        [str(exe), "bimcraft", "init-map", "--csv", str(csv_file), "--out", str(map_out), "--revit-ver", "2026", "--json"],
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=True,
    )
    init_meta = json.loads(r_init.stdout.strip())
    assert init_meta["ok"] is True
    assert init_meta["categories_mapped"] == 2
    assert map_out.is_file()

    # 2. Build a ZIP-compressed .bimc (matching BIMCraft's PK\x03\x04 project.json format)
    project = {
        "uid": 987654321,
        "materials": {"Concrete": {"color": [180, 180, 180], "density": 2400.0}},
        "types": {
            "wall": {
                "Ext 250": {
                    "thickness": 250.0,
                    "layers": [
                        {"function": "finish", "material": "m-conc", "thickness": 50.0},
                        {"function": "structure", "material": "m-conc", "thickness": 200.0},
                    ],
                }
            }
        },
        "library": {
            "1": {"kind": "material", "name": "Concrete", "guid": "m-conc"},
            "2": {"kind": "type:wall", "name": "Ext 250", "guid": "wt-250"},
            "3": {"kind": "family", "name": "Single Door", "guid": "f-door"},
            "4": {"kind": "family-type", "name": "Single Door: 900 x 2100", "guid": "ft-door-900"},
        },
        "families": {
            "Single Door": {
                "category": "door",
                "parameters": [
                    {"name": "Width", "kind": "length", "value": 900.0},
                    {"name": "Height", "kind": "length", "value": 2100.0},
                    {"name": "Frame Width", "kind": "length", "value": 50.0},
                ],
                "types": {"900 x 2100": {"Width": 900.0, "Height": 2100.0}},
                "symbols": [
                    {
                        "line": [["-Width / 2 + Frame Width", "0"], ["-Width / 2 + Frame Width", "Width - 2 * Frame Width"]],
                        "subcategory": "Opening",
                    }
                ],
            }
        },
        "elements": {
            "100000": {"guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0},
            "100001": {
                "guid": "wall-1",
                "category": "wall",
                "type": "wt-250",
                "level": "lvl-1",
                "start": [0.0, 0.0],
                "end": [5000.0, 0.0],
                "height": 3000.0,
            },
            "100002": {
                "guid": "door-1",
                "category": "door",
                "family": "f-door",
                "type": "ft-door-900",
                "host": "wall-1",
                "offset": 2500.0,
                "sill": 0.0,
                "mark": "Д-1",
            },
        },
    }
    bimc_zip = tmp_path / "test_project.bimc"
    with zipfile.ZipFile(bimc_zip, "w", compression=zipfile.ZIP_DEFLATED) as zf:
        zf.writestr("project.json", json.dumps(project))

    ir_out = tmp_path / "model.ir.json"
    r_read = subprocess.run(
        [str(exe), "bimcraft", "read", str(bimc_zip), "--map", str(map_out), "--out", str(ir_out), "--json"],
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=True,
    )
    read_meta = json.loads(r_read.stdout.strip())
    assert read_meta["ok"] is True
    assert read_meta["elements"] == 3
    assert read_meta["family_definitions"] == 1
    assert read_meta["system_types"] == 1

    ir_doc = json.loads(ir_out.read_text(encoding="utf-8"))
    schema = json.loads(SCHEMA_V03_PATH.read_text(encoding="utf-8"))
    validator = jsonschema.Draft202012Validator(schema)
    errs = list(validator.iter_errors(ir_doc))
    assert not errs, f"IR v0.3 schema errors: {[e.message for e in errs]}"

    fdef = ir_doc["family_definitions"][0]
    assert fdef["resolve"]["target_family"] == "NWDS_Door"
    assert "NWDS_Door.rfa" in fdef["resolve"]["library_path"]


def test_bimmux_bimcraft_room_boundary_validates_against_schema_v03(tmp_path: Path):
    """ARC-136: room boundary must be emitted as a closed curve_loop (lines + arcs) passing scene-ir.v0.3.json."""
    exe = _find_bimmux_bin()
    if exe is None:
        pytest.skip("bimmux Rust binary not available in this environment")
    jsonschema = pytest.importorskip("jsonschema")

    project = {
        "uid": 13602,
        "room_area": "centerline",
        "types": {"wall": {"W200": {"thickness": 200.0}}},
        "library": {"1": {"kind": "type:wall", "name": "W200", "guid": "wt-200"}},
        "elements": {
            "1": {"guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0},
            "10": {"guid": "w1", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [0.0, 0.0], "end": [4000.0, 0.0]},
            "11": {"guid": "w2", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [4000.0, 0.0], "end": [4000.0, 3000.0]},
            "12": {"guid": "w3", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [0.0, 3000.0], "end": [4000.0, 3000.0], "arc": -90.0},
            "13": {"guid": "w4", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [0.0, 3000.0], "end": [0.0, 0.0]},
            "14": {"guid": "rm-1", "category": "room", "level": "lvl-1", "point": [2000.0, 1500.0], "name": "Bay Room", "number": "101"},
        },
    }
    bimc = tmp_path / "room_test.bimc"
    bimc.write_text(json.dumps(project), encoding="utf-8")
    ir_out = tmp_path / "room_test.ir.json"

    subprocess.run(
        [str(exe), "bimcraft", "read", str(bimc), "--no-auto-map", "--out", str(ir_out), "--json"],
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=True,
    )

    ir_doc = json.loads(ir_out.read_text(encoding="utf-8"))
    schema = json.loads(SCHEMA_V03_PATH.read_text(encoding="utf-8"))
    validator = jsonschema.Draft202012Validator(schema)
    errs = list(validator.iter_errors(ir_doc))
    assert not errs, f"IR v0.3 schema errors for room boundary: {[e.message for e in errs]}"

    rooms = [e for e in ir_doc["elements"] if e["kind"] == "room"]
    assert len(rooms) == 1
    bnd = rooms[0]["boundary"]
    assert isinstance(bnd, list) and len(bnd) == 4
    assert sum(1 for seg in bnd if seg["type"] == "arc") == 1
    assert sum(1 for seg in bnd if seg["type"] == "line") == 3

