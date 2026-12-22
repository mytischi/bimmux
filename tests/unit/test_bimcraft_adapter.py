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


def _build_minimal_glb(nodes_spec: list[tuple[str, str, int, list[tuple[float, float, float]], list[tuple[int, int, int]]]]) -> bytes:
    """Build a minimal valid GLB 2.0 (Y-up metres) from Z-up mm meshes for ARC-142 CLI tests."""
    import struct

    positions = bytearray()
    indices = bytearray()
    accessors = []
    meshes = []
    nodes = []

    for guid, category, elem_id, verts_mm, tris in nodes_spec:
        pos_off = len(positions)
        gverts = [(x * 0.001, z * 0.001, -y * 0.001) for x, y, z in verts_mm]
        for gx, gy, gz in gverts:
            positions.extend(struct.pack("<3f", gx, gy, gz))
        mn = [min(v[k] for v in gverts) for k in range(3)]
        mx = [max(v[k] for v in gverts) for k in range(3)]
        pos_acc = len(accessors)
        accessors.append(
            {
                "bufferView": 0,
                "byteOffset": pos_off,
                "componentType": 5126,
                "count": len(gverts),
                "type": "VEC3",
                "min": mn,
                "max": mx,
            }
        )
        idx_off = len(indices)
        for a, b, c in tris:
            indices.extend(struct.pack("<3I", a, b, c))
        idx_acc = len(accessors)
        accessors.append(
            {
                "bufferView": 1,
                "byteOffset": idx_off,
                "componentType": 5125,
                "count": len(tris) * 3,
                "type": "SCALAR",
            }
        )
        mesh_idx = len(meshes)
        meshes.append(
            {
                "name": str(elem_id),
                "primitives": [{"attributes": {"POSITION": pos_acc}, "indices": idx_acc, "mode": 4}],
            }
        )
        nodes.append(
            {
                "name": str(elem_id),
                "mesh": mesh_idx,
                "extras": {"id": elem_id, "guid": guid, "category": category},
            }
        )

    idx_base = len(positions)
    bin_buf = bytearray(positions)
    bin_buf.extend(indices)

    doc = {
        "asset": {"version": "2.0"},
        "scene": 0,
        "scenes": [{"nodes": list(range(len(nodes)))}],
        "nodes": nodes,
        "meshes": meshes,
        "accessors": accessors,
        "bufferViews": [
            {"buffer": 0, "byteOffset": 0, "byteLength": idx_base, "byteStride": 12, "target": 34962},
            {"buffer": 0, "byteOffset": idx_base, "byteLength": len(bin_buf) - idx_base, "target": 34963},
        ],
        "buffers": [{"byteLength": len(bin_buf)}],
    }
    json_bytes = bytearray(json.dumps(doc, separators=(",", ":")).encode("utf-8"))
    while len(json_bytes) % 4:
        json_bytes.append(0x20)
    while len(bin_buf) % 4:
        bin_buf.append(0)

    total = 12 + 8 + len(json_bytes) + 8 + len(bin_buf)
    out = bytearray()
    out.extend(b"glTF")
    out.extend(struct.pack("<3I", 2, total, len(json_bytes)))
    out.extend(b"JSON")
    out.extend(json_bytes)
    out.extend(struct.pack("<I", len(bin_buf)))
    out.extend(b"BIN\x00")
    out.extend(bin_buf)
    return bytes(out)


def _box_mesh_mm(x0: float, y0: float, z0: float, x1: float, y1: float, z1: float):
    verts = [
        (x0, y0, z0), (x1, y0, z0), (x1, y1, z0), (x0, y1, z0),
        (x0, y0, z1), (x1, y0, z1), (x1, y1, z1), (x0, y1, z1),
    ]
    tris = [
        (0, 3, 2), (0, 2, 1),
        (4, 5, 6), (4, 6, 7),
        (0, 1, 5), (0, 5, 4),
        (1, 2, 6), (1, 6, 5),
        (2, 3, 7), (2, 7, 6),
        (3, 0, 4), (3, 4, 7),
    ]
    return verts, tris


def test_bimmux_bimcraft_read_verify_cli_modes(tmp_path: Path):
    """ARC-142: `bimmux bimcraft read --verify` checks counts, bbox, closed-body volume, and missing reference."""
    exe = _find_bimmux_bin()
    if exe is None:
        pytest.skip("bimmux Rust binary not available in this environment")

    project = {
        "uid": 14210,
        "types": {"wall": {"W200": {"thickness": 200.0}}},
        "library": {
            "1": {"kind": "type:wall", "name": "W200", "guid": "wt-200"},
            "2": {"kind": "family", "name": "WallHole", "guid": "f-hole"},
            "3": {"kind": "family-type", "name": "WallHole: 1000x2000", "guid": "ft-hole"},
        },
        "families": {
            "WallHole": {
                "category": "window",
                "parameters": [
                    {"name": "Width", "kind": "length", "value": None},
                    {"name": "Height", "kind": "length", "value": None},
                ],
                "types": {"1000x2000": {"Width": 1000.0, "Height": 2000.0}},
                "forms": [],
            }
        },
        "elements": {
            "1": {"guid": "lvl-1", "category": "level", "name": "Этаж 1", "elevation": 0.0},
            "2": {"guid": "g-1", "category": "grid", "name": "А", "start": [0.0, 0.0], "end": [5000.0, 0.0]},
            "10": {
                "guid": "w-ext",
                "category": "wall",
                "type": "wt-200",
                "level": "lvl-1",
                "start": [0.0, 0.0],
                "end": [4000.0, 0.0],
                "height": 3000.0,
                "location": "exterior-finish",
                "params": {"bimmux_sync_key": "wall/front_ext"},
            },
        },
    }
    bimc = tmp_path / "verify_model.bimc"
    bimc.write_text(json.dumps(project), encoding="utf-8")

    # 1. Matching GLB (exterior-finish wall of thickness 200 sits at Y in [-200, 0]) -> exit 0
    w_verts, w_tris = _box_mesh_mm(0.0, -200.0, 0.0, 4000.0, 0.0, 3000.0)
    match_glb = tmp_path / "match.glb"
    match_glb.write_bytes(_build_minimal_glb([("w-ext", "wall", 10, w_verts, w_tris)]))

    r_ok = subprocess.run(
        [str(exe), "bimcraft", "read", str(bimc), "--no-auto-map", "--verify", "--verify-glb", str(match_glb), "--json"],
        capture_output=True,
        text=True,
        encoding="utf-8",
    )
    assert r_ok.returncode == 0, f"stdout={r_ok.stdout}\nstderr={r_ok.stderr}"
    ok_payload = json.loads(r_ok.stdout.strip())
    assert ok_payload["ok"] is True
    assert ok_payload["verify"]["performed"] is True
    assert ok_payload["verify"]["passed"] is True
    assert ok_payload["verify"]["summary"]["matched_ok"] == 1
    assert ok_payload["verify"]["summary"]["volume_compared"] == 1

    # 2. Missing element in IR (extra stair in GLB) -> exit 2
    s_verts, s_tris = _box_mesh_mm(1000.0, 1000.0, 0.0, 3000.0, 2000.0, 3000.0)
    extra_glb = tmp_path / "extra.glb"
    extra_glb.write_bytes(
        _build_minimal_glb(
            [
                ("w-ext", "wall", 10, w_verts, w_tris),
                ("st-missing", "stair", 99, s_verts, s_tris),
            ]
        )
    )
    r_miss = subprocess.run(
        [str(exe), "bimcraft", "read", str(bimc), "--no-auto-map", "--verify", "--verify-glb", str(extra_glb), "--json"],
        capture_output=True,
        text=True,
        encoding="utf-8",
    )
    assert r_miss.returncode == 2
    miss_payload = json.loads(r_miss.stdout.strip())
    assert miss_payload["ok"] is False
    assert miss_payload["verify"]["performed"] is True
    assert miss_payload["verify"]["passed"] is False
    assert miss_payload["verify"]["summary"]["missing_in_ir"] == 1
    assert miss_payload["verify"]["missing_in_ir"][0]["guid"] == "st-missing"

    # 3. Missing reference GLB -> NOT performed, exit 2, never ok
    r_noref = subprocess.run(
        [
            str(exe),
            "bimcraft",
            "read",
            str(bimc),
            "--no-auto-map",
            "--verify",
            "--verify-glb",
            str(tmp_path / "does_not_exist.glb"),
            "--json",
        ],
        capture_output=True,
        text=True,
        encoding="utf-8",
    )
    assert r_noref.returncode == 2
    noref_payload = json.loads(r_noref.stdout.strip())
    assert noref_payload["ok"] is False
    assert noref_payload["verify"]["performed"] is False
    assert noref_payload["verify"]["passed"] is False
    assert "NOT performed" in noref_payload["verify"]["reason"]


