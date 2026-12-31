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
SCHEMA_V04_PATH = ROOT / "schema" / "scene-ir.v0.4.json"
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


def test_pyaddin_sync_unwraps_rpc_envelope_with_drawings(tmp_path: Path, monkeypatch: pytest.MonkeyPatch):
    """Sync PyAddin must unwrap `result` and `error` from bimmux plan/apply --json RPC envelopes."""
    import importlib.util
    import sys
    import types

    bimc_file = tmp_path / "sample.bimc"
    bimc_file.write_text("{}", encoding="utf-8")

    selected_ids: list[list[int]] = []
    fake_bc = types.ModuleType("bimcraft")
    fake_bc.project_info = lambda: {"path": str(bimc_file)}
    fake_bc.select = lambda ids: selected_ids.append(list(ids))
    fake_bc.selection = lambda: []
    monkeypatch.setitem(sys.modules, "bimcraft", fake_bc)

    spec = importlib.util.spec_from_file_location("bimmux_sync_pyaddin", PYADDIN_PATH)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    monkeypatch.setattr(mod, "_find_bimmux", lambda: "bimmux")

    recorded_cmds: list[list[str]] = []

    def _run_with_envelope(sync_returncode: int, sync_stdout: str):
        recorded_cmds.clear()

        def fake_run(cmd, **kwargs):
            recorded_cmds.append(list(cmd))
            if cmd[1:3] == ["bimcraft", "read"]:
                out_idx = cmd.index("--out") + 1
                Path(cmd[out_idx]).write_text(
                    json.dumps(
                        {
                            "schema_version": "0.4",
                            "elements": [
                                {"sync_key": "wall/W1", "extensions": {"bimcraft_id": 42}},
                            ],
                        }
                    ),
                    encoding="utf-8",
                )
                return subprocess.CompletedProcess(
                    cmd,
                    0,
                    stdout=json.dumps(
                        {
                            "ok": True,
                            "schema_version": "0.4",
                            "elements": 1,
                            "family_definitions": 0,
                            "system_types": 1,
                            "drawing_views": 2,
                            "drawing_items": 5,
                        }
                    ),
                    stderr="",
                )
            return subprocess.CompletedProcess(cmd, sync_returncode, stdout=sync_stdout, stderr="")

        monkeypatch.setattr(mod.subprocess, "run", fake_run)

    # 1. Plan mode with wrapped RPC envelope and drawings=True
    plan_envelope = json.dumps(
        {
            "id": 1,
            "ok": True,
            "latency_ms": 12.5,
            "result": {
                "document": "SampleRevitDoc",
                "summary": {"create": 3, "update": 1, "delete": 0, "noop": 4},
                "family_plan": [{"name": "DoorA"}],
                "drawings": {"summary": {"create": 2, "update": 1, "delete": 0, "noop": 3}},
            },
        }
    )
    _run_with_envelope(0, plan_envelope)
    plan_msg = mod.main(mode="plan", target="2026", drawings=True, no_annotations=True)
    assert "--drawings" in recorded_cmds[0]
    assert "--no-annotations" in recorded_cmds[1]
    assert "Plan (SampleRevitDoc):" in plan_msg
    assert "+3 create, ~1 update, -0 delete, =4 noop" in plan_msg
    assert "families planned: 1" in plan_msg
    assert "drawings: +2 ~1 -0 =3" in plan_msg

    # 2. Apply mode with wrapped RPC envelope, drawings=True, colors=True, and failed element highlight
    selected_ids.clear()
    apply_envelope = json.dumps(
        {
            "id": 2,
            "ok": True,
            "latency_ms": 48.0,
            "result": {
                "document": "SampleRevitDoc",
                "summary": {"created": 2, "updated": 1, "skipped": 0, "failed": 1},
                "results": [{"sync_key": "wall/W1", "action": "failed"}],
                "drawings": {"summary": {"created": 4, "updated": 2, "skipped": 1, "failed": 0}},
            },
        }
    )
    _run_with_envelope(5, apply_envelope)
    apply_msg = mod.main(mode="apply", target="2026", drawings=True, colors=True)
    assert "--colors" in recorded_cmds[1]
    assert "Applied to Revit (SampleRevitDoc):" in apply_msg
    assert "+2 created, ~1 updated, =0 noop, !1 failed" in apply_msg
    assert "(drawings: +4 ~2 =1 !0)" in apply_msg
    assert selected_ids == [[42]]

    # 3. Error RPC envelope unwraps error.message
    error_envelope = json.dumps(
        {
            "ok": False,
            "error": {"code": "DOC_MISMATCH", "message": "Active document does not match."},
        }
    )
    _run_with_envelope(4, error_envelope)
    err_msg = mod.main(mode="apply", target="2026", doc="OtherDoc", drawings=True)
    assert "bimmux apply failed (4): Active document does not match." == err_msg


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


def _find_bimcraft_plugin_bin() -> Path | None:
    exe_name = "bimmux-bimcraft.exe" if os.name == "nt" else "bimmux-bimcraft"
    for rel in (
        ROOT / "target" / "debug" / exe_name,
        ROOT / "target" / "release" / exe_name,
    ):
        if rel.is_file():
            return rel
    return None


def test_bimcraft_drawings_read_write_and_schema_v04(tmp_path: Path):
    """ARC-214b-1: `--drawings` emits schema-valid IR v0.4, passes `--verify`, and round-trips via `--base`."""
    plugin = _find_bimcraft_plugin_bin()
    if plugin is None:
        pytest.skip("bimmux-bimcraft Rust binary not built in target/")
    jsonschema = pytest.importorskip("jsonschema")

    lvl_guid = "11111111-1111-4111-8111-111111111111"
    wall_guid = "22222222-2222-4222-8222-222222222222"
    sec_guid = "33333333-3333-4333-8333-333333333333"
    note_guid = "55555555-5555-4555-8555-555555555555"
    line_guid = "66666666-6666-4666-8666-666666666661"
    cloud_guid = "66666666-6666-4666-8666-666666666664"
    reg_guid = "77777777-7777-4777-8777-777777777771"

    project = {
        "format": 22,
        "uid": 21499,
        "types": {"wall": {"W200": {"thickness": 200.0}}},
        "text_types": {
            "Note 2.5": {
                "font": "Arial",
                "size": 2.5,
                "color": [0, 0, 0],
                "border_offset": 1.0,
                "border_pen": 1,
            }
        },
        "line_patterns": {"Dash": [{"dash": 3.0}, {"space": 1.5}]},
        "line_styles": {
            "Thin Dash": {"pen": 2, "color": [0, 0, 0], "pattern": "lp-dash"},
            "Thin Lines": {"pen": 1, "color": [0, 0, 0]},
        },
        "fill_patterns": {
            "Diagonal Up": {"target": "drafting", "lines": [{"angle": 45.0, "spacing": 1.5}]}
        },
        "region_types": {
            "Hatch": {
                "foreground": "fp-diag",
                "foreground_color": [0, 0, 0],
                "background_color": [255, 255, 255],
                "masking": False,
            }
        },
        "library": {
            "1": {"kind": "type:wall", "name": "W200", "guid": "wt-200"},
            "2": {"kind": "text-type", "name": "Note 2.5", "guid": "tt-25"},
            "3": {"kind": "line-pattern", "name": "Dash", "guid": "lp-dash"},
            "4": {"kind": "line-style", "name": "Thin Dash", "guid": "ls-dash"},
            "5": {"kind": "line-style", "name": "Thin Lines", "guid": "ls-thin"},
            "6": {"kind": "fill-pattern", "name": "Diagonal Up", "guid": "fp-diag"},
            "7": {"kind": "filled-region-type", "name": "Hatch", "guid": "rt-hatch"},
        },
        "elements": {
            "10": {"guid": lvl_guid, "category": "level", "name": "Level 1", "elevation": 0.0},
            "11": {
                "guid": wall_guid,
                "category": "wall",
                "type": "wt-200",
                "level": lvl_guid,
                "start": [0.0, 0.0],
                "end": [4000.0, 0.0],
                "height": 3000.0,
            },
            "20": {
                "guid": sec_guid,
                "category": "section",
                "name": "Section 1",
                "start": [0.0, 1500.0],
                "end": [4000.0, 1500.0],
                "depth": 3000.0,
                "crop": [-200.0, 3200.0],
                "graphics": {"scale": 50.0},
            },
            "21": {
                "guid": note_guid,
                "category": "text",
                "view": lvl_guid,
                "at": [1000.0, 1000.0],
                "text": "Sample note",
                "type": "tt-25",
                "leader": [500.0, 800.0],
                "leader_kind": "straight",
                "override_format": True,
                "runs": [{"from": 0, "to": 6, "bold": True}],
            },
            "22": {
                "guid": line_guid,
                "category": "line",
                "view": lvl_guid,
                "style": "ls-dash",
                "start": [0.0, 2000.0],
                "end": [2000.0, 2000.0],
            },
            "23": {
                "guid": cloud_guid,
                "category": "line",
                "view": lvl_guid,
                "style": "ls-dash",
                "points": [[0.0, 0.0], [1000.0, 0.0], [1000.0, 1000.0], [0.0, 1000.0]],
                "closed": True,
                "cloud": 200.0,
                "revision": "A",
            },
            "24": {
                "guid": reg_guid,
                "category": "region",
                "view": lvl_guid,
                "type": "rt-hatch",
                "line_style": "ls-thin",
                "sketch": [
                    {"start": [2000.0, 0.0], "end": [3000.0, 0.0]},
                    {"start": [3000.0, 0.0], "end": [3000.0, 1000.0]},
                    {"start": [3000.0, 1000.0], "end": [2000.0, 1000.0]},
                    {"start": [2000.0, 1000.0], "end": [2000.0, 0.0]},
                ],
            },
        },
    }
    bimc = tmp_path / "drawings.bimc"
    bimc.write_text(json.dumps(project), encoding="utf-8")

    # 1. Without --drawings -> IR v0.3 with zero drawing keys
    ir_v03_path = tmp_path / "out_v03.json"
    subprocess.run(
        [str(plugin), "read", str(bimc), "--no-auto-map", "--out", str(ir_v03_path), "--json"],
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=True,
    )
    ir_v03 = json.loads(ir_v03_path.read_text(encoding="utf-8"))
    assert ir_v03["schema_version"] == "0.3"
    assert "drawings" not in ir_v03
    assert "annotation_types" not in ir_v03

    # 2. With --drawings -> IR v0.4 validated against schema/scene-ir.v0.4.json
    ir_v04_path = tmp_path / "out_v04.json"
    r_v04 = subprocess.run(
        [str(plugin), "read", str(bimc), "--no-auto-map", "--drawings", "--out", str(ir_v04_path), "--json"],
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=True,
    )
    meta = json.loads(r_v04.stdout.strip())
    assert meta["ok"] is True
    assert meta["schema_version"] == "0.4"
    assert meta["drawing_views"] == 2
    assert meta["drawing_items"] == 4

    ir_v04 = json.loads(ir_v04_path.read_text(encoding="utf-8"))
    schema_v04 = json.loads(SCHEMA_V04_PATH.read_text(encoding="utf-8"))
    validator_v04 = jsonschema.Draft202012Validator(schema_v04)
    errs = list(validator_v04.iter_errors(ir_v04))
    assert not errs, f"IR v0.4 schema errors: {[e.message for e in errs]}"
    assert ir_v04["drawings"]["complete"] is True

    # 3. With --drawings --verify -> passes cleanly against wall GLB
    w_verts, w_tris = _box_mesh_mm(0.0, -100.0, 0.0, 4000.0, 100.0, 3000.0)
    glb_path = tmp_path / "wall.glb"
    glb_path.write_bytes(_build_minimal_glb([(wall_guid, "wall", 11, w_verts, w_tris)]))
    r_ver = subprocess.run(
        [
            str(plugin),
            "read",
            str(bimc),
            "--no-auto-map",
            "--drawings",
            "--verify",
            "--verify-glb",
            str(glb_path),
            "--json",
        ],
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=True,
    )
    assert json.loads(r_ver.stdout.strip())["ok"] is True

    # 4. Write back with --base after editing note text -> runs survive
    for item in ir_v04["drawings"]["items"]:
        if item["kind"] == "text_note":
            item["text"] = "Sample edited note"
    ir_edited_path = tmp_path / "edited_v04.json"
    ir_edited_path.write_text(json.dumps(ir_v04), encoding="utf-8")
    out_bimc = tmp_path / "roundtrip.bimc"
    subprocess.run(
        [
            str(plugin),
            "write",
            str(out_bimc),
            str(ir_edited_path),
            "--base",
            str(bimc),
            "--plain-json",
            "--json",
        ],
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=True,
    )
    written_proj = json.loads(out_bimc.read_text(encoding="utf-8"))
    assert written_proj["elements"]["21"]["text"] == "Sample edited note"
    assert written_proj["elements"]["21"]["runs"] == [{"from": 0, "to": 6, "bold": True}]


def test_bimcraft_phase2a_tags_spots_dimensions_schema_v04_and_roundtrip(tmp_path: Path):
    """ARC-215a: tags, spots (elevation/coordinate/slope), and linear/aligned dimensions validate
    against schema/scene-ir.v0.4.json and round-trip via `--base` preserving GUIDs and `locked`."""
    plugin = _find_bimcraft_plugin_bin()
    if plugin is None:
        pytest.skip("bimmux-bimcraft Rust binary not built in target/")
    jsonschema = pytest.importorskip("jsonschema")

    lvl_guid = "11111111-1111-4111-8111-111111111111"
    grid_a = "11111101-2222-4111-8111-111111111101"
    grid_b = "11111102-2222-4111-8111-111111111102"
    wall1 = "22222201-2222-4222-8222-222222222201"
    wall2 = "22222202-2222-4222-8222-222222222202"
    door1 = "22222210-2222-4222-8222-222222222210"
    floor1 = "22222220-2222-4222-8222-222222222220"
    room1 = "22222230-2222-4222-8222-222222222230"
    sec1 = "33333333-3333-4333-8333-333333333333"
    tag_door = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaa01"
    tag_room = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaa02"
    spot_elev = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbb01"
    spot_coord = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbb02"
    spot_slope = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbb03"
    dim_aligned = "cccccccc-cccc-4ccc-8ccc-cccccccccc01"
    dim_linear = "cccccccc-cccc-4ccc-8ccc-cccccccccc02"

    project = {
        "format": 22,
        "uid": 21599,
        "coordinates": {"base": [5000.0, 8000.0, 200.0], "survey": [0.0, 0.0, 0.0]},
        "types": {
            "wall": {"W200": {"thickness": 200.0}},
            "floor": {"F200": {"thickness": 200.0}},
        },
        "families": {
            "Single Door": {
                "category": "door",
                "parameters": [
                    {"name": "Width", "kind": "length", "value": 900.0},
                    {"name": "Height", "kind": "length", "value": 2100.0},
                ],
                "types": {"900x2100": {"Width": 900.0, "Height": 2100.0}},
            }
        },
        "library": {
            "1": {"kind": "type:wall", "name": "W200", "guid": "wt-200"},
            "2": {"kind": "type:floor", "name": "F200", "guid": "fl-200"},
            "3": {"kind": "family", "name": "Single Door", "guid": "f-door"},
            "4": {"kind": "family-type", "name": "Single Door: 900x2100", "guid": "ft-door"},
        },
        "elements": {
            "10": {"guid": lvl_guid, "category": "level", "name": "Level 1", "elevation": 200.0},
            "11": {"guid": grid_a, "category": "grid", "name": "A", "start": [5000.0, 7000.0], "end": [5000.0, 13000.0]},
            "12": {"guid": grid_b, "category": "grid", "name": "B", "start": [11000.0, 7000.0], "end": [11000.0, 13000.0]},
            "13": {
                "guid": wall1,
                "category": "wall",
                "type": "wt-200",
                "level": lvl_guid,
                "start": [5000.0, 8000.0],
                "end": [11000.0, 8000.0],
                "height": 3000.0,
            },
            "14": {
                "guid": wall2,
                "category": "wall",
                "type": "wt-200",
                "level": lvl_guid,
                "start": [5000.0, 12000.0],
                "end": [11000.0, 12000.0],
                "height": 3000.0,
            },
            "15": {
                "guid": door1,
                "category": "door",
                "family": "f-door",
                "type": "ft-door",
                "host": wall1,
                "offset": 2500.0,
                "sill": 0.0,
                "mark": "D-01",
            },
            "16": {
                "guid": floor1,
                "category": "floor",
                "type": "fl-200",
                "level": lvl_guid,
                "offset": 0.0,
                "boundary": [[5000.0, 8000.0], [11000.0, 8000.0], [11000.0, 12000.0], [5000.0, 12000.0]],
            },
            "17": {
                "guid": room1,
                "category": "room",
                "level": lvl_guid,
                "point": [8000.0, 10000.0],
                "name": "Office",
                "number": "101",
            },
            "20": {
                "guid": sec1,
                "category": "section",
                "name": "Section 1",
                "start": [5000.0, 10000.0],
                "end": [11000.0, 10000.0],
                "depth": 4000.0,
                "crop": [-200.0, 3600.0],
            },
            "30": {"guid": tag_door, "category": "tag", "host": door1, "offset": [0.0, 400.0], "leader": True, "label": "Mark"},
            "31": {"guid": tag_room, "category": "tag", "host": room1, "offset": [100.0, -150.0], "leader": False},
            "32": {"guid": spot_elev, "category": "spot", "view": lvl_guid, "host": floor1, "at": [6500.0, 9500.0]},
            "33": {"guid": spot_coord, "category": "spot", "view": lvl_guid, "at": [5500.0, 8500.0], "end": [5900.0, 8900.0], "coordinate": True},
            "34": {"guid": spot_slope, "category": "spot", "view": lvl_guid, "host": floor1, "at": [9500.0, 10500.0], "slope": True},
            "35": {
                "guid": dim_aligned,
                "category": "dimension",
                "level": lvl_guid,
                "kind": "aligned",
                "refs": [{"id": wall1, "face": "left"}, {"id": wall2, "face": "right"}],
                "at": [12000.0, 10000.0],
                "type": "Diagonal - 2.5mm Arial",
                "locked": True,
            },
            "36": {
                "guid": dim_linear,
                "category": "dimension",
                "level": lvl_guid,
                "kind": "linear",
                "orient": "horizontal",
                "refs": [
                    {"id": grid_a, "face": "centre"},
                    {"id": door1, "face": "centre"},
                    {"id": grid_b, "face": "centre"},
                ],
                "at": [8000.0, 6800.0],
                "type": "Diagonal - 2.5mm Arial",
                "texts": [
                    {"segment": 0, "prefix": "CLR ", "suffix": " mm"},
                    {"segment": 1, "replace": "EQ-OPEN"},
                ],
            },
        },
    }
    bimc = tmp_path / "phase2a.bimc"
    bimc.write_text(json.dumps(project), encoding="utf-8")

    ir_path = tmp_path / "phase2a.v04.json"
    r_read = subprocess.run(
        [
            str(plugin),
            "read",
            str(bimc),
            "--origin",
            "project_base",
            "--no-auto-map",
            "--drawings",
            "--out",
            str(ir_path),
            "--json",
        ],
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=True,
    )
    meta = json.loads(r_read.stdout.strip())
    assert meta["ok"] is True
    assert meta["schema_version"] == "0.4"
    assert meta["drawing_items"] == 7

    ir_doc = json.loads(ir_path.read_text(encoding="utf-8"))
    schema_v04 = json.loads(SCHEMA_V04_PATH.read_text(encoding="utf-8"))
    errs = list(jsonschema.Draft202012Validator(schema_v04).iter_errors(ir_doc))
    assert not errs, f"IR v0.4 Phase 2a schema errors: {[e.message for e in errs]}"
    assert ir_doc["drawings"]["complete"] is True

    out_bimc = tmp_path / "phase2a_rt.bimc"
    subprocess.run(
        [
            str(plugin),
            "write",
            str(out_bimc),
            str(ir_path),
            "--base",
            str(bimc),
            "--plain-json",
            "--json",
        ],
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=True,
    )
    rt_proj = json.loads(out_bimc.read_text(encoding="utf-8"))
    for elem_id in ("30", "31", "32", "33", "34", "35", "36"):
        assert rt_proj["elements"][elem_id] == project["elements"][elem_id], (
            f"Phase 2a record id={elem_id} changed during --base round-trip"
        )
    assert rt_proj["elements"]["35"]["locked"] is True


def test_bimcraft_phase2b_drawings_cli_schema_and_roundtrip(tmp_path: Path) -> None:
    """ARC-216a: CLI read --drawings emits valid IR v0.4 for Phase 2b (elevation, detail,
    sheet + titleblock, viewport, annotation_symbol, sheet-hosted 2D items) and round-trips
    onto --base while keeping paper-mm coordinates invariant under project_base shift."""
    plugin = _find_bimcraft_plugin_bin()
    if plugin is None:
        pytest.skip("bimmux-bimcraft Rust binary not built in target/")
    jsonschema = pytest.importorskip("jsonschema")

    lvl_guid = "11111111-1111-4111-8111-111111112b01"
    sec_guid = "22222222-2222-4222-8222-222222222b02"
    elev_guid = "33333333-3333-4333-8333-333333332b03"
    det_plan_guid = "44444444-4444-4444-8444-444444442b04"
    det_sec_guid = "55555555-5555-4555-8555-555555552b05"
    sheet_guid = "66666666-6666-4666-8666-666666662b06"
    tb_guid = "77777777-7777-4777-8777-777777772b07"
    vp_plan_guid = "88888888-8888-4888-8888-888888882b08"
    vp_sec_guid = "99999999-9999-4999-8999-999999992b09"
    sym_plan_guid = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaa2b10"
    sym_sheet_guid = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbb2b11"
    note_sheet_guid = "cccccccc-cccc-4ccc-8ccc-cccccccc2b12"
    line_sheet_guid = "dddddddd-dddd-4ddd-8ddd-dddddddd2b13"

    bx, by, bz = 5000.0, 8000.0, 300.0
    project = {
        "format": 22,
        "name": "Phase 2b Test",
        "uid": 21601,
        "next_id": 200,
        "units": "mm",
        "coordinates": {"base": [bx, by, bz], "survey": [0.0, 0.0, 0.0]},
        "types": {"wall": {"W200": {"thickness": 200.0}}},
        "text_types": {"Note 2.5": {"font": "Arial", "size": 2.5, "color": [0, 0, 0]}},
        "line_styles": {"Thin Lines": {"pen": 1, "color": [0, 0, 0]}},
        "parameters": {
            "Checked By": {"kind": "text", "scope": "instance", "categories": ["sheet"]},
        },
        "families": {
            "Basic Title Block": {
                "category": "title_block",
                "parameters": [
                    {"name": "Sheet Width", "kind": "length", "value": 841.0},
                    {"name": "Sheet Height", "kind": "length", "value": 594.0},
                ],
                "types": {"A1": {"Sheet Width": 841.0, "Sheet Height": 594.0}},
                "symbols": [
                    {
                        "line": [
                            [10.0, 10.0],
                            ["Sheet Width - 10", 10.0],
                            ["Sheet Width - 10", "Sheet Height - 10"],
                            [10.0, "Sheet Height - 10"],
                            [10.0, 10.0],
                        ]
                    }
                ],
            },
            "Key Tag": {
                "category": "annotation",
                "parameters": [{"name": "Key Code", "kind": "text", "instance": True, "value": ""}],
                "types": {"Standard": {}},
                "symbols": [{"line": [[-2.0, 0.0], [2.0, 0.0]]}, {"line": [[0.0, -2.0], [0.0, 2.0]]}],
            },
        },
        "library": {
            "999901": {"kind": "type:wall", "name": "W200", "guid": "wt-200"},
            "999902": {"kind": "text-type", "name": "Note 2.5", "guid": "tt-25"},
            "999903": {"kind": "line-style", "name": "Thin Lines", "guid": "ls-thin"},
            "999904": {"kind": "family", "name": "Basic Title Block", "guid": "f-tb"},
            "999905": {"kind": "family-type", "name": "Basic Title Block: A1", "guid": "ft-tb-a1"},
            "999906": {"kind": "family", "name": "Key Tag", "guid": "f-sym"},
            "999907": {"kind": "family-type", "name": "Key Tag: Standard", "guid": "ft-sym-std"},
            "999908": {"kind": "family-parameter", "name": "Key Tag: Key Code", "guid": "fp-sym-code"},
            "999909": {"kind": "parameter", "name": "Checked By", "guid": "p-chk"},
        },
        "elements": {
            "10": {"guid": lvl_guid, "category": "level", "name": "Level 1", "elevation": bz},
            "11": {
                "guid": sec_guid,
                "category": "section",
                "name": "Section A",
                "start": [bx, by + 1000.0],
                "end": [bx + 5000.0, by + 1000.0],
                "depth": 4000.0,
                "crop": [bz - 200.0, bz + 3500.0],
            },
            "12": {
                "guid": elev_guid,
                "category": "elevation",
                "name": "South Elevation",
                "start": [bx, by - 1000.0],
                "end": [bx + 5000.0, by - 1000.0],
                "depth": 6000.0,
                "crop": [bz - 200.0, bz + 3500.0],
                "mark": [bx + 2500.0, by - 1500.0],
            },
            "13": {
                "guid": det_plan_guid,
                "category": "detail",
                "name": "Corner Detail",
                "number": "D-01",
                "parent": lvl_guid,
                "region": [[bx, by], [bx + 1200.0, by + 1200.0]],
                "mark": [bx + 1400.0, by + 1400.0],
                "scale": 10.0,
            },
            "14": {
                "guid": det_sec_guid,
                "category": "detail",
                "name": "Roof Edge Detail",
                "number": "D-02",
                "parent": sec_guid,
                "region": [[500.0, bz + 2000.0], [1800.0, bz + 3300.0]],
                "scale": 20.0,
            },
            "15": {
                "guid": sheet_guid,
                "category": "sheet",
                "number": "A-101",
                "name": "General Arrangement",
                "size": "A1",
                "params": {"p-chk": "QA Lead"},
            },
            "16": {
                "guid": tb_guid,
                "category": "annotation",
                "view": sheet_guid,
                "family": "f-tb",
                "type": "ft-tb-a1",
                "at": [0.0, 0.0],
            },
            "17": {
                "guid": vp_plan_guid,
                "category": "viewport",
                "sheet": sheet_guid,
                "view": lvl_guid,
                "at": [240.0, 340.0],
                "scale": 100.0,
            },
            "18": {
                "guid": vp_sec_guid,
                "category": "viewport",
                "sheet": sheet_guid,
                "view": sec_guid,
                "at": [580.0, 340.0],
                "scale": 50.0,
                "detail_number": 1,
            },
            "19": {
                "guid": sym_plan_guid,
                "category": "annotation",
                "view": lvl_guid,
                "family": "f-sym",
                "type": "ft-sym-std",
                "at": [bx + 1500.0, by + 2000.0],
                "angle": 30.0,
                "params": {"fp-sym-code": "K-01"},
            },
            "20": {
                "guid": sym_sheet_guid,
                "category": "annotation",
                "view": sheet_guid,
                "family": "f-sym",
                "type": "ft-sym-std",
                "at": [90.0, 75.0],
                "angle": 0.0,
                "params": {"fp-sym-code": "S-01"},
            },
            "21": {
                "guid": note_sheet_guid,
                "category": "text",
                "view": sheet_guid,
                "at": [40.0, 520.0],
                "text": "SHEET TITLE NOTE",
                "type": "tt-25",
            },
            "22": {
                "guid": line_sheet_guid,
                "category": "line",
                "view": sheet_guid,
                "style": "ls-thin",
                "start": [40.0, 510.0],
                "end": [160.0, 510.0],
            },
        },
    }

    bimc = tmp_path / "phase2b.bimc"
    bimc.write_text(json.dumps(project), encoding="utf-8")

    ir_path = tmp_path / "phase2b.v04.json"
    r_read = subprocess.run(
        [
            str(plugin),
            "read",
            str(bimc),
            "--origin",
            "project_base",
            "--no-auto-map",
            "--drawings",
            "--out",
            str(ir_path),
            "--json",
        ],
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=True,
    )
    meta = json.loads(r_read.stdout.strip())
    assert meta["ok"] is True
    assert meta["schema_version"] == "0.4"

    ir_doc = json.loads(ir_path.read_text(encoding="utf-8"))
    schema_v04 = json.loads(SCHEMA_V04_PATH.read_text(encoding="utf-8"))
    errs = list(jsonschema.Draft202012Validator(schema_v04).iter_errors(ir_doc))
    assert not errs, f"IR v0.4 Phase 2b schema errors: {[e.message for e in errs]}"
    assert ir_doc["drawings"]["complete"] is True

    # Sheet-hosted items and viewport center_mm must NOT be shifted by project_base!
    items_by_kind = {}
    for it in ir_doc["drawings"]["items"]:
        items_by_kind.setdefault(it["kind"], []).append(it)
    assert len(items_by_kind["viewport"]) == 2
    assert len(items_by_kind["annotation_symbol"]) == 2
    vp_plan = next(v for v in items_by_kind["viewport"] if v["view_key"].startswith("bimcraft/floor_plan/"))
    assert vp_plan["center_mm"] == [240.0, 340.0]
    sheet_note = items_by_kind["text_note"][0]
    assert sheet_note["at"] == [40.0, 520.0]

    out_bimc = tmp_path / "phase2b_rt.bimc"
    subprocess.run(
        [
            str(plugin),
            "write",
            str(out_bimc),
            str(ir_path),
            "--base",
            str(bimc),
            "--plain-json",
            "--json",
        ],
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=True,
    )
    rt_proj = json.loads(out_bimc.read_text(encoding="utf-8"))
    for elem_id in ("11", "12", "13", "14", "15", "16", "17", "18", "19", "20", "21", "22"):
        assert rt_proj["elements"][elem_id] == project["elements"][elem_id], (
            f"Phase 2b record id={elem_id} changed during --base round-trip"
        )


def test_bimmux_bimcraft_stream_b_visual_fidelity_fixes(tmp_path: Path):
    """Stream B: opening dims parsing/fallback, door hinge sign, starter title block & north arrow, room tag suppression, detail_number."""
    plugin = _find_bimcraft_plugin_bin()
    if plugin is None:
        pytest.skip("bimmux-bimcraft binary not available in this environment")

    ir = {
        "schema_version": "0.4",
        "units": "mm",
        "source": {"id": "revit:stream-b-cli"},
        "elements": [
            {"sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0},
            {
                "sync_key": "wall/south",
                "kind": "wall",
                "level": "Level 1",
                "type_name": "Ext 200",
                "height": 3000.0,
                "curve": {"type": "line", "start": [0.0, 0.0, 0.0], "end": [6000.0, 0.0, 0.0]},
            },
            {
                "sync_key": "win/610",
                "kind": "family_instance",
                "category": "OST_Windows",
                "family_name": "Fixed Window",
                "type_name": "0610 x 0610mm",
                "host_sync_key": "wall/south",
                "level": "Level 1",
                "location": [1500.0, 0.0, 900.0],
                "sill_height": 900.0,
            },
            {
                "sync_key": "door/915",
                "kind": "family_instance",
                "category": "OST_Doors",
                "family_name": "Single-Flush",
                "type_name": "0915 x 2134mm",
                "host_sync_key": "wall/south",
                "level": "Level 1",
                "location": [3500.0, 0.0, 0.0],
                "facing": [0.0, 1.0, 0.0],
                "hand": [1.0, 0.0, 0.0],
            },
            {
                "sync_key": "room/living",
                "kind": "room",
                "level": "Level 1",
                "name": "LIVING",
                "number": "101",
                "location": [3000.0, 2000.0, 0.0],
            },
        ],
        "drawings": {
            "complete": True,
            "views": [
                {
                    "sync_key": "revit/floor_plan/L1",
                    "kind": "floor_plan",
                    "name": "Level 1",
                    "level": "Level 1",
                    "primary": True,
                },
                {
                    "sync_key": "revit/elevation/south",
                    "kind": "elevation",
                    "name": "South Elevation",
                    "number": "-",
                    "line": {"start": [0.0, -1000.0], "end": [6000.0, -1000.0]},
                    "mark": [3000.0, -1500.0],
                },
                {
                    "sync_key": "revit/detail/door-1",
                    "kind": "detail",
                    "name": "DOOR DETAIL 1",
                    "number": None,
                    "parent_view_key": "revit/floor_plan/L1",
                    "region": [[2800.0, -400.0], [4200.0, 1200.0]],
                    "scale": 10.0,
                },
                {
                    "sync_key": "revit/sheet/A101",
                    "kind": "sheet",
                    "number": "A-101",
                    "name": "Ground Floor",
                    "size": "A3",
                    "width_mm": 420.0,
                    "height_mm": 297.0,
                    "titleblock": {"family_name": "A3 Metric", "type_name": "A3"},
                    "parameters": {"Drawn By": "Designer", "Checked By": "Lead"},
                },
            ],
            "items": [
                {
                    "sync_key": "revit/tag/room-1",
                    "kind": "tag",
                    "view_key": "revit/floor_plan/L1",
                    "target_key": "room/living",
                    "at": [3000.0, 2000.0],
                    "host_center": [3000.0, 2000.0],
                    "leader": False,
                    "field": "Name",
                },
                {
                    "sync_key": "revit/sym/north",
                    "kind": "annotation_symbol",
                    "view_key": "revit/sheet/A101",
                    "family_name": "North Arrow",
                    "type_name": "Standard",
                    "at": [50.0, 250.0],
                },
                {
                    "sync_key": "revit/vp/elev",
                    "kind": "viewport",
                    "sheet_key": "revit/sheet/A101",
                    "view_key": "revit/elevation/south",
                    "center_mm": [130.0, 180.0],
                    "scale": 100.0,
                    "detail_number": 3,
                },
                {
                    "sync_key": "revit/vp/det",
                    "kind": "viewport",
                    "sheet_key": "revit/sheet/A101",
                    "view_key": "revit/detail/door-1",
                    "center_mm": [300.0, 180.0],
                    "scale": 10.0,
                    "detail_number": 4,
                },
            ],
        },
    }

    ir_path = tmp_path / "stream_b.ir.json"
    ir_path.write_text(json.dumps(ir), encoding="utf-8")
    out_bimc = tmp_path / "stream_b.bimc"
    proc = subprocess.run(
        [str(plugin), "write", str(out_bimc), str(ir_path), "--plain-json", "--json"],
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=True,
    )
    meta = json.loads(proc.stdout.strip())
    assert meta["ok"] is True
    proj = json.loads(out_bimc.read_text(encoding="utf-8"))

    # P2/X1: 0610 x 0610mm window & 0915 x 2134mm door
    assert proj["types"]["window"]["0610 x 0610mm"]["width"] == pytest.approx(610.0)
    assert proj["types"]["window"]["0610 x 0610mm"]["height"] == pytest.approx(610.0)
    assert proj["types"]["door"]["0915 x 2134mm"]["width"] == pytest.approx(915.0)
    assert proj["types"]["door"]["0915 x 2134mm"]["height"] == pytest.approx(2134.0)

    # P1: Revit hand=[1,0,0] on south wall (+X) -> flip_hand=True
    doors = [e for e in proj["elements"].values() if e["category"] == "door"]
    assert len(doors) == 1 and doors[0]["flip_hand"] is True

    # P4: Redundant non-leader room tag suppressed
    tags = [e for e in proj["elements"].values() if e["category"] == "tag"]
    assert len(tags) == 0

    # S5/S10: Starter ISO title block & North Arrow symbols + stub diagnostics
    assert len(proj["families"]["A3 Metric"]["symbols"]) >= 18
    na_syms = proj["families"]["North Arrow"]["symbols"]
    assert any("arc" in s for s in na_syms)
    assert any("fill" in s for s in na_syms)
    assert any((s.get("text") or {}).get("value") == "N" for s in na_syms)

    # S7/S8: Elevation & detail numbers backfilled and viewport titles include detail numbers
    elev = next(e for e in proj["elements"].values() if e["category"] == "elevation")
    det = next(e for e in proj["elements"].values() if e["category"] == "detail")
    assert elev["number"] == "3"
    assert det["number"] == "4"
    vps = [e for e in proj["elements"].values() if e["category"] == "viewport"]
    assert all("detail_number" not in vp for vp in vps)
    assert {vp.get("title_text") for vp in vps} == {"3 {View Name}", "4 {View Name}"}

    diag_codes = {d["code"] for d in meta.get("diagnostics", [])}
    assert "BIMCRAFT_DRAWING_STUB_FAMILY" in diag_codes
    assert "BIMCRAFT_ROOM_TAG_REDUNDANT" in diag_codes
    assert "DRAWING_TYPE_SIMPLIFIED" in diag_codes
    assert "BIMCRAFT_OPENING_DIMS_FALLBACK" not in diag_codes


def test_bimmux_bimcraft_native_drafting_view_roundtrip_validates_schema_v04(tmp_path: Path):
    """Native BIMCraft `category: "drafting"` view + 2D items + sheet viewport round-trip cleanly."""
    plugin = _find_bimcraft_plugin_bin()
    if plugin is None:
        pytest.skip("bimmux-bimcraft binary not available in this environment")
    jsonschema = pytest.importorskip("jsonschema")
    schema = json.loads(SCHEMA_V04_PATH.read_text(encoding="utf-8"))

    ir = {
        "schema_version": "0.4",
        "units": "mm",
        "source": {"id": "revit:drafting-adapter-test"},
        "coord_system": {
            "origin": "project_base",
            "offset": [1000.0, 2000.0, 300.0],
            "rotation_deg": 90.0,
        },
        "extensions": {
            "bimcraft_coordinates": {"base": [5000.0, 6000.0, 100.0], "survey": [0.0, 0.0, 0.0]}
        },
        "annotation_types": [
            {"kind": "text", "name": "Note 2.5", "font": "Arial", "size_mm": 2.5},
            {"kind": "line_style", "name": "Detail Line", "pen": 2, "color_rgb": [0, 0, 0]},
            {"kind": "filled_region", "name": "Solid Gray", "masking": True, "foreground_color_rgb": [180, 180, 180]},
        ],
        "elements": [
            {"sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0},
        ],
        "drawings": {
            "complete": True,
            "views": [
                {
                    "sync_key": "revit/drafting/D-01",
                    "kind": "drafting",
                    "name": "Wall Footing Detail",
                    "scale": 10.0,
                    "extensions": {
                        "crop": [[-100.0, -100.0], [1100.0, 700.0]],
                        "number": "DR-01",
                    },
                },
                {
                    "sync_key": "revit/sheet/A501",
                    "kind": "sheet",
                    "number": "A-501",
                    "name": "Details",
                    "size": "A3",
                    "width_mm": 420.0,
                    "height_mm": 297.0,
                    "titleblock": {"family_name": "A3 Starter", "type_name": "A3"},
                    "parameters": {
                        "Drawn By": "Designer",
                        "Checked By": "Reviewer",
                        "Sheet Issue Date": "2026-06-15",
                    },
                },
            ],
            "items": [
                {
                    "sync_key": "revit/text_note/d-note",
                    "kind": "text_note",
                    "view_key": "revit/drafting/D-01",
                    "at": [150.0, 520.0],
                    "text": "Concrete footing",
                    "type_name": "Note 2.5",
                },
                {
                    "sync_key": "revit/detail_line/d-line-a",
                    "kind": "detail_line",
                    "view_key": "revit/drafting/D-01",
                    "style": "Detail Line",
                    "curves": [{"type": "line", "start": [0.0, 0.0], "end": [1000.0, 0.0]}],
                },
                {
                    "sync_key": "revit/detail_line/d-line-b",
                    "kind": "detail_line",
                    "view_key": "revit/drafting/D-01",
                    "style": "Detail Line",
                    "curves": [{"type": "line", "start": [0.0, 400.0], "end": [1000.0, 400.0]}],
                },
                {
                    "sync_key": "revit/filled_region/d-reg",
                    "kind": "filled_region",
                    "view_key": "revit/drafting/D-01",
                    "type_name": "Solid Gray",
                    "boundary_style": "Detail Line",
                    "loops": [
                        [
                            {"type": "line", "start": [0.0, 0.0], "end": [1000.0, 0.0]},
                            {"type": "line", "start": [1000.0, 0.0], "end": [1000.0, 400.0]},
                            {"type": "line", "start": [1000.0, 400.0], "end": [0.0, 400.0]},
                            {"type": "line", "start": [0.0, 400.0], "end": [0.0, 0.0]},
                        ]
                    ],
                },
                {
                    "sync_key": "revit/sym/d-sym",
                    "kind": "annotation_symbol",
                    "view_key": "revit/drafting/D-01",
                    "family_name": "North Arrow",
                    "type_name": "Standard",
                    "at": [850.0, 520.0],
                    "angle_deg": 0.0,
                },
                {
                    "sync_key": "revit/dim/d-dim",
                    "kind": "dimension",
                    "view_key": "revit/drafting/D-01",
                    "dim_kind": "aligned",
                    "refs": [
                        {
                            "target_key": "revit/detail_line/d-line-a",
                            "anchor": {"face": "centre"},
                            "hint": {"line": [[0.0, 0.0], [1000.0, 0.0]]},
                        },
                        {
                            "target_key": "revit/detail_line/d-line-b",
                            "anchor": {"face": "centre"},
                            "hint": {"line": [[0.0, 400.0], [1000.0, 400.0]]},
                        },
                    ],
                    "line_at": [1080.0, 200.0],
                },
                {
                    "sync_key": "revit/vp/d-vp",
                    "kind": "viewport",
                    "sheet_key": "revit/sheet/A501",
                    "view_key": "revit/drafting/D-01",
                    "center_mm": [210.0, 150.0],
                    "scale": 10.0,
                    "detail_number": 2,
                },
            ],
        },
    }

    ir_in = tmp_path / "drafting_in.ir.json"
    ir_in.write_text(json.dumps(ir), encoding="utf-8")
    out_bimc = tmp_path / "drafting.bimc"

    w_proc = subprocess.run(
        [str(plugin), "write", str(out_bimc), str(ir_in), "--plain-json", "--json"],
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=True,
    )
    w_meta = json.loads(w_proc.stdout.strip())
    assert w_meta["ok"] is True
    assert not any(d["code"] == "BIMCRAFT_DRAWING_UNSUPPORTED" for d in w_meta.get("diagnostics", []))

    proj = json.loads(out_bimc.read_text(encoding="utf-8"))
    draft_els = [e for e in proj["elements"].values() if e["category"] == "drafting"]
    assert len(draft_els) == 1
    draft_el = draft_els[0]
    assert draft_el["name"] == "Wall Footing Detail"
    assert draft_el["scale"] == pytest.approx(10.0)
    assert draft_el["crop"] == [[-100.0, -100.0], [1100.0, 700.0]]
    assert draft_el["number"] == "DR-01"

    # Synthesized starter title block must declare Sheet Issue Date for BIMCraft FORMAT 45 Family::check()
    tb_param_names = {p["name"] for p in proj["families"]["A3 Starter"]["parameters"]}
    assert {"Sheet Width", "Sheet Height", "Drawn By", "Checked By", "Sheet Issue Date"} <= tb_param_names
    sheet_el = next(e for e in proj["elements"].values() if e["category"] == "sheet")
    assert sheet_el.get("date") == "2026-06-15"

    # Read back with --drawings and validate strictly against scene-ir.v0.4.json
    ir_out = tmp_path / "drafting_out.ir.json"
    r_proc = subprocess.run(
        [str(plugin), "read", str(out_bimc), "--drawings", "--out", str(ir_out), "--json"],
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=True,
    )
    r_meta = json.loads(r_proc.stdout.strip())
    assert r_meta["ok"] is True
    assert not any(
        d["code"] in ("BIMCRAFT_DRAWING_UNSUPPORTED", "BIMCRAFT_UNSUPPORTED_3D_CATEGORY")
        for d in r_meta.get("diagnostics", [])
    )

    rt = json.loads(ir_out.read_text(encoding="utf-8"))
    jsonschema.Draft202012Validator(schema).validate(rt)
    assert rt["drawings"]["complete"] is True

    rt_draft = next(v for v in rt["drawings"]["views"] if v["kind"] == "drafting")
    assert rt_draft["sync_key"] == "revit/drafting/D-01"
    assert rt_draft["name"] == "Wall Footing Detail"
    assert rt_draft["scale"] == pytest.approx(10.0)
    assert rt_draft["extensions"]["crop"] == [[-100.0, -100.0], [1100.0, 700.0]]
    assert rt_draft["extensions"]["number"] == "DR-01"

    rt_items = rt["drawings"]["items"]
    assert any(i["kind"] == "text_note" and i["at"] == [150.0, 520.0] for i in rt_items)
    assert any(i["kind"] == "filled_region" and i["view_key"] == "revit/drafting/D-01" for i in rt_items)
    assert any(i["kind"] == "annotation_symbol" and i["at"] == [850.0, 520.0] for i in rt_items)
    rt_dim = next(i for i in rt_items if i["kind"] == "dimension")
    assert rt_dim["view_key"] == "revit/drafting/D-01"
    assert rt_dim["measured"][0] == pytest.approx(400.0, abs=1e-2)
    rt_vp = next(i for i in rt_items if i["kind"] == "viewport")
    assert rt_vp["view_key"] == "revit/drafting/D-01"
    assert rt_vp["sheet_key"] == "revit/sheet/A501"


def test_bimmux_bimcraft_help_reports_ir_v04():
    """#67: bimmux-bimcraft --help and read --help must advertise Scene/BIM IR v0.4."""
    plugin = _find_bimcraft_plugin_bin()
    if plugin is None:
        pytest.skip("bimmux-bimcraft binary not available in this environment")

    for cmd in ([str(plugin), "--help"], [str(plugin), "read", "--help"]):
        proc = subprocess.run(
            cmd,
            capture_output=True,
            text=True,
            encoding="utf-8",
            check=True,
        )
        assert "Scene/BIM IR v0.4" in proc.stdout, f"expected 'Scene/BIM IR v0.4' in {cmd} output:\n{proc.stdout}"
        assert "Scene/BIM IR v0.3" not in proc.stdout, f"stale 'Scene/BIM IR v0.3' in {cmd} output:\n{proc.stdout}"


def test_arc226_bimcraft_wall_profile_schema_v04_and_roundtrip(tmp_path: Path):
    """ARC-226 (#83): BIMCraft wall.profile exports to schema-valid IR v0.4, warns on multi-loop, and round-trips."""
    import math

    plugin = _find_bimcraft_plugin_bin()
    if plugin is None:
        pytest.skip("bimmux-bimcraft binary not available in this environment")
    jsonschema = pytest.importorskip("jsonschema")
    schema_v04 = json.loads(SCHEMA_V04_PATH.read_text(encoding="utf-8"))

    lvl_guid = "11111111-1111-4111-8111-111111111111"
    w_axis_guid = "22222221-1111-4222-8222-222222222221"
    w_rot_guid = "22222222-2222-4222-8222-222222222222"
    w_hole_guid = "22222223-3333-4222-8222-222222222223"
    w_slanted_guid = "22222224-4444-4222-8222-222222222224"
    wt_guid = "33333333-3333-4333-8333-333333333331"

    ca = math.cos(math.pi / 4.0)
    sa = math.sin(math.pi / 4.0)
    rot_start = [1000.0, 2000.0]
    rot_end = [rot_start[0] + 6000.0 * ca, rot_start[1] + 6000.0 * sa]
    origin_base = [500.0, 1000.0, 100.0]

    project = {
        "format": 22,
        "name": "Wall Profile Adapter Test",
        "uid": 22699,
        "next_id": 100100,
        "units": "mm",
        "coordinates": {"base": origin_base},
        "materials": {},
        "families": {},
        "parameters": {},
        "types": {"wall": {"W200": {"thickness": 200.0}}},
        "library": {"100000": {"kind": "type:wall", "name": "W200", "guid": wt_guid}},
        "elements": {
            "100001": {"guid": lvl_guid, "category": "level", "name": "Level 1", "elevation": 1000.0},
            "100002": {
                "guid": w_axis_guid,
                "category": "wall",
                "type": wt_guid,
                "level": lvl_guid,
                "start": [0.0, 0.0],
                "end": [6000.0, 0.0],
                "height": 3000.0,
                "profile": [[[0.0, 0.0], [6000.0, 0.0], [6000.0, 3000.0], [3000.0, 5000.0], [0.0, 3000.0]]],
            },
            "100003": {
                "guid": w_rot_guid,
                "category": "wall",
                "type": wt_guid,
                "level": lvl_guid,
                "start": rot_start,
                "end": rot_end,
                "height": 3000.0,
                "base_offset": 250.0,
                "profile": [[[0.0, 0.0], [6000.0, 0.0], [3000.0, 4500.0]]],
            },
            "100004": {
                "guid": w_hole_guid,
                "category": "wall",
                "type": wt_guid,
                "level": lvl_guid,
                "start": [0.0, 8000.0],
                "end": [8000.0, 8000.0],
                "height": 4000.0,
                "params": {"bimmux_sync_key": "wall/gable_with_hole"},
                "profile": [
                    [[0.0, 0.0], [8000.0, 0.0], [8000.0, 4000.0], [0.0, 4000.0]],
                    [[1500.0, 1000.0], [3000.0, 1000.0], [3000.0, 2500.0], [1500.0, 2500.0]],
                ],
            },
            "100005": {
                "guid": w_slanted_guid,
                "category": "wall",
                "type": wt_guid,
                "level": lvl_guid,
                "start": [0.0, 12000.0],
                "end": [6000.0, 12000.0],
                "height": 3000.0,
                "slant": 10.0,
                "params": {"bimmux_sync_key": "wall/slanted_with_profile"},
                "profile": [[[0.0, 0.0], [6000.0, 0.0], [3000.0, 4000.0]]],
            },
        },
    }

    bimc_in = tmp_path / "gable.bimc"
    bimc_in.write_text(json.dumps(project), encoding="utf-8")
    ir_out = tmp_path / "gable.ir.json"

    r_read = subprocess.run(
        [
            str(plugin),
            "read",
            str(bimc_in),
            "--no-auto-map",
            "--origin",
            "project_base",
            "--drawings",
            "--out",
            str(ir_out),
            "--json",
        ],
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=True,
    )
    meta = json.loads(r_read.stdout.strip())
    assert meta["ok"] is True

    ir_doc = json.loads(ir_out.read_text(encoding="utf-8"))
    errs = list(jsonschema.Draft202012Validator(schema_v04).iter_errors(ir_doc))
    assert not errs, f"IR v0.4 schema errors: {[e.message for e in errs]}"

    walls = {e["extensions"]["bimcraft_guid"]: e for e in ir_doc["elements"] if e["kind"] == "wall"}
    # Axis-aligned gable wall peak at (3000 - 500, 0 - 1000, 1000 + 5000 - 100)
    axis_prof = walls[w_axis_guid]["profile"]
    assert len(axis_prof) == 5
    assert axis_prof[3]["start"] == pytest.approx([2500.0, -1000.0, 5900.0], abs=1e-6)

    # 45-degree rotated gable wall peak at (1000 + 3000*ca - 500, 2000 + 3000*sa - 1000, 1000 + 250 + 4500 - 100)
    rot_prof = walls[w_rot_guid]["profile"]
    assert len(rot_prof) == 3
    assert rot_prof[2]["start"] == pytest.approx(
        [1000.0 + 3000.0 * ca - 500.0, 2000.0 + 3000.0 * sa - 1000.0, 5650.0],
        abs=1e-6,
    )

    # Multi-loop wall (ARC-247) preserves outer profile and inner profile_openings with project_base shift
    assert len(walls[w_hole_guid]["profile"]) == 4
    hole_openings = walls[w_hole_guid]["profile_openings"]
    assert len(hole_openings) == 1
    assert len(hole_openings[0]) == 4
    assert hole_openings[0][0]["start"] == pytest.approx([1000.0, 7000.0, 1900.0], abs=1e-6)
    assert hole_openings[0][2]["start"] == pytest.approx([2500.0, 7000.0, 3400.0], abs=1e-6)

    # Slanted wall with profile must not silently drop: emits structured warning containing sync_key
    assert "profile" not in walls[w_slanted_guid]
    prof_warns = [
        d for d in ir_doc.get("diagnostics", [])
        if d.get("level") == "warn" and d.get("code") == "BIMCRAFT_WALL_PROFILE_UNSUPPORTED"
    ]
    assert len(prof_warns) == 1
    assert "wall/slanted_with_profile" in prof_warns[0]["message"]
    assert prof_warns[0]["metrics"]["sync_key"] == "wall/slanted_with_profile"

    # Write back with --base and verify with bimcraft-cli.exe info if available
    bimc_rt = tmp_path / "gable_roundtrip.bimc"
    subprocess.run(
        [str(plugin), "write", str(bimc_rt), str(ir_out), "--base", str(bimc_in), "--plain-json", "--json"],
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=True,
    )
    rt_proj = json.loads(bimc_rt.read_text(encoding="utf-8"))
    rt_walls = {e["guid"]: e for e in rt_proj["elements"].values() if e["category"] == "wall"}
    assert rt_walls[w_axis_guid]["profile"][0][3] == pytest.approx([3000.0, 5000.0], abs=1e-5)
    assert rt_walls[w_rot_guid]["profile"][0][2] == pytest.approx([3000.0, 4500.0], abs=1e-5)
    assert len(rt_walls[w_hole_guid]["profile"]) == 2
    assert rt_walls[w_hole_guid]["profile"][1][0] == pytest.approx([1500.0, 1000.0], abs=1e-5)
    assert rt_walls[w_hole_guid]["profile"][1][2] == pytest.approx([3000.0, 2500.0], abs=1e-5)

    bimcraft_cli_env = os.environ.get("BIMCRAFT_CLI")
    bimcraft_cli = Path(bimcraft_cli_env) if bimcraft_cli_env else (Path(w) if (w := shutil.which("bimcraft-cli")) else None)
    if bimcraft_cli is not None and bimcraft_cli.is_file():
        info_proc = subprocess.run(
            [str(bimcraft_cli), "info", str(bimc_rt)],
            capture_output=True,
            text=True,
            encoding="utf-8",
        )
        assert info_proc.returncode == 0, f"bimcraft-cli info failed:\n{info_proc.stdout}\n{info_proc.stderr}"






