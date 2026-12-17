"""Headless unit tests for bimpipe-py, bimpipe-import, bimpipe-rhino, bimpipe-mcp, and bimpipe-ui security."""

from __future__ import annotations

import argparse
import http.client
import json
import struct
import subprocess
import sys
import threading
from http.server import ThreadingHTTPServer
from pathlib import Path
from typing import Any, Callable

import pytest

import bimpipe_mcp
import bimpipe_ui
from bimpipe_py import Scene, box_mesh, poly_loop, rect_loop, sanitize_sync_key


# ---------------------------------------------------------------------------
# 1. bimpipe_py fluent builder & schema compliance
# ---------------------------------------------------------------------------


def test_bimpipe_py_helpers_and_scene_schema_validation(validate_ir: Callable[[dict[str, Any]], None]) -> None:
    outer = rect_loop(0, 0, 8000, 6000, z=3600, ccw=True)
    assert len(outer) == 4
    assert outer[0]["start"] == [0.0, 0.0, 3600.0]
    assert outer[-1]["end"] == outer[0]["start"]

    cw = rect_loop(1000, 1000, 2000, 1500, z=3600, ccw=False)
    assert len(cw) == 4
    assert cw[-1]["end"] == cw[0]["start"]

    # poly_loop strips duplicate closing vertex
    tri = poly_loop([(0, 0), (3000, 0), (1500, 2500), (0, 0)], z=0)
    assert len(tri) == 3
    assert tri[-1]["end"] == tri[0]["start"]
    with pytest.raises(ValueError):
        poly_loop([(0, 0), (1000, 0)])

    bm = box_mesh(origin=(100, 200, 300), size=(1000, 2000, 3000))
    assert len(bm["vertices"]) == 8
    assert len(bm["faces"]) == 12
    assert min(v[0] for v in bm["vertices"]) == 100.0
    assert max(v[2] for v in bm["vertices"]) == 3300.0

    # sanitize_sync_key converts Cyrillic/spaces/symbols into schema-valid keys
    sk = sanitize_sync_key("Стена 1 / этаж #2", prefix="wall/")
    assert sk.startswith("wall/")
    assert all(c.isalnum() or c in "._:/-" for c in sk)
    assert sanitize_sync_key("   ###   ") == "item"

    s = Scene("unit:bimpipe-py", units="mm")
    s.add_level("level/L01", 0, name="Level 1")
    s.add_level("level/L02", 3600, name="Level 2")
    s.add_grid("grid/A", (0, -1000, 0), (0, 7000, 0), name="A")
    s.add_wall("wall/south", (0, 0, 0), (8000, 0, 0), level="Level 1", height=3600, type_name="Generic - 200mm")
    s.add_floor("slab/L02", outer, level="Level 2", openings=[cw], structural=True)
    s.add_column("col/C1", (4000, 3000, 0), level="Level 1", top_level="Level 2")
    s.add_beam("beam/B1", (0, 3000, 3600), (4000, 3000, 3600), level="Level 2")
    s.add_direct_shape("mass/pavilion", category="OST_GenericModel", mesh=bm, material="Concrete")
    s.add_component_family("fam/bench", family_name="ParkBench", mesh=box_mesh((0, 0, 0), (1800, 500, 450)))
    s.add_diagnostic("Scene built cleanly", level="info", code="BUILD_OK")

    ir_doc = s.to_dict()
    validate_ir(ir_doc)

    # Round-trip via Scene.from_dict preserves all elements and source metadata
    reloaded = Scene.from_dict(ir_doc)
    assert len(reloaded.elements) == len(s.elements)
    assert reloaded.to_dict()["source"]["id"] == "unit:bimpipe-py"


def test_bimpipe_py_rejects_duplicate_and_invalid_sync_keys() -> None:
    s = Scene("unit:dup")
    s.add_level("level/L01", 0)
    with pytest.raises(ValueError, match="Duplicate sync_key"):
        s.add_level("level/L01", 3000)

    with pytest.raises(ValueError, match="Invalid sync_key"):
        s.add_level("level with spaces", 0)

    with pytest.raises(ValueError, match="Invalid sync_key"):
        s.add_level("стена/1", 0)

    with pytest.raises(ValueError, match="Unsupported units"):
        Scene("bad-units", units="ft")


# ---------------------------------------------------------------------------
# 2. bimpipe_import.py (OBJ, ASCII STL, binary STL, GLB, optional IFC4)
# ---------------------------------------------------------------------------


def _run_import(repo_root: Path, args: list[str]) -> tuple[int, dict[str, Any]]:
    script = repo_root / "adapters" / "mesh" / "bimpipe_import.py"
    proc = subprocess.run(
        [sys.executable, str(script), *args],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=30,
    )
    return proc.returncode, json.loads(proc.stdout)


def test_import_obj_groups_materials_and_schema(
    repo_root: Path,
    tmp_path: Path,
    validate_ir: Callable[[dict[str, Any]], None],
) -> None:
    obj_path = tmp_path / "canopy.obj"
    obj_path.write_text(
        "\n".join(
            [
                "# Synthetic 2-group OBJ with quad + triangle",
                "v 0 0 0",
                "v 2000 0 0",
                "v 2000 1000 0",
                "v 0 1000 0",
                "v 0 0 3000",
                "v 2000 0 3000",
                "v 1000 1000 3000",
                "g BasePlate",
                "usemtl Concrete",
                "f 1 2 3 4",
                "g RoofFin",
                "usemtl Aluminium",
                "f 5 6 7",
            ]
        )
        + "\n",
        encoding="utf-8",
    )

    rc_i, info = _run_import(repo_root, ["inspect", str(obj_path)])
    assert rc_i == 0
    assert info["ok"] is True
    assert info["elements_count"] == 2
    assert info["total_faces"] == 3  # 1 quad -> 2 tris + 1 tri

    rc_r, ir_doc = _run_import(repo_root, ["read", str(obj_path)])
    assert rc_r == 0
    validate_ir(ir_doc)
    assert len(ir_doc["elements"]) == 2
    by_name = {el["name"]: el for el in ir_doc["elements"]}
    assert by_name["BasePlate"]["material"] == "Concrete"
    assert by_name["RoofFin"]["material"] == "Aluminium"
    assert len(by_name["BasePlate"]["mesh"]["faces"]) == 2

    rc_m, merged = _run_import(repo_root, ["read", str(obj_path), "--merge"])
    assert rc_m == 0
    validate_ir(merged)
    assert len(merged["elements"]) == 1
    assert len(merged["elements"][0]["mesh"]["faces"]) == 3


def test_import_ascii_stl_and_schema(
    repo_root: Path,
    tmp_path: Path,
    validate_ir: Callable[[dict[str, Any]], None],
) -> None:
    stl_path = tmp_path / "tetra_ascii.stl"
    stl_path.write_text(
        "\n".join(
            [
                "solid tetra",
                "  facet normal 0 0 -1",
                "    outer loop",
                "      vertex 0 0 0",
                "      vertex 1000 0 0",
                "      vertex 0 1000 0",
                "    endloop",
                "  endfacet",
                "  facet normal 0 -1 0",
                "    outer loop",
                "      vertex 0 0 0",
                "      vertex 1000 0 0",
                "      vertex 0 0 1000",
                "    endloop",
                "  endfacet",
                "  facet normal -1 0 0",
                "    outer loop",
                "      vertex 0 0 0",
                "      vertex 0 1000 0",
                "      vertex 0 0 1000",
                "    endloop",
                "  endfacet",
                "  facet normal 1 1 1",
                "    outer loop",
                "      vertex 1000 0 0",
                "      vertex 0 1000 0",
                "      vertex 0 0 1000",
                "    endloop",
                "  endfacet",
                "endsolid tetra",
            ]
        )
        + "\n",
        encoding="utf-8",
    )

    rc_i, info = _run_import(repo_root, ["inspect", str(stl_path)])
    assert rc_i == 0
    assert info["ok"] is True
    assert info["total_vertices"] == 4  # shared vertices welded
    assert info["total_faces"] == 4

    rc_r, ir_doc = _run_import(repo_root, ["read", str(stl_path)])
    assert rc_r == 0
    validate_ir(ir_doc)
    assert len(ir_doc["elements"]) == 1
    assert len(ir_doc["elements"][0]["mesh"]["vertices"]) == 4


def test_import_binary_stl_and_schema(
    repo_root: Path,
    tmp_path: Path,
    validate_ir: Callable[[dict[str, Any]], None],
) -> None:
    stl_path = tmp_path / "plate_bin.stl"
    header = b"bimpipe binary stl test".ljust(80, b"\x00")
    tri1 = struct.pack("<12fH", 0, 0, 1, 0, 0, 0, 500, 0, 0, 500, 500, 0, 0)
    tri2 = struct.pack("<12fH", 0, 0, 1, 0, 0, 0, 500, 500, 0, 0, 500, 0, 0)
    stl_path.write_bytes(header + struct.pack("<I", 2) + tri1 + tri2)

    rc_i, info = _run_import(repo_root, ["inspect", str(stl_path)])
    assert rc_i == 0
    assert info["ok"] is True
    assert info["total_vertices"] == 4
    assert info["total_faces"] == 2
    assert info["bbox"] == {"min": [0.0, 0.0, 0.0], "max": [500.0, 500.0, 0.0]}

    rc_r, ir_doc = _run_import(repo_root, ["read", str(stl_path)])
    assert rc_r == 0
    validate_ir(ir_doc)
    assert len(ir_doc["elements"]) == 1


def test_import_glb_node_transform_and_yup_to_zup(
    repo_root: Path,
    tmp_path: Path,
    validate_ir: Callable[[dict[str, Any]], None],
) -> None:
    # Build minimal valid GLB 2.0 with 1 triangle + node translation in Y-up meters.
    v_bytes = struct.pack("<9f", 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 2.0, 0.0)
    i_bytes = struct.pack("<3H", 0, 1, 2)
    bin_raw = v_bytes + i_bytes
    bin_pad = (4 - (len(bin_raw) % 4)) % 4
    bin_chunk = bin_raw + (b"\x00" * bin_pad)

    gltf = {
        "asset": {"version": "2.0"},
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        "nodes": [{"name": "TranslatedFin", "mesh": 0, "translation": [10.0, 3.0, -5.0]}],
        "meshes": [
            {
                "name": "FinMesh",
                "primitives": [{"attributes": {"POSITION": 0}, "indices": 1, "material": 0}],
            }
        ],
        "materials": [{"name": "BrushedSteel"}],
        "buffers": [{"byteLength": len(bin_chunk)}],
        "bufferViews": [
            {"buffer": 0, "byteOffset": 0, "byteLength": len(v_bytes)},
            {"buffer": 0, "byteOffset": len(v_bytes), "byteLength": len(i_bytes)},
        ],
        "accessors": [
            {"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3"},
            {"bufferView": 1, "componentType": 5123, "count": 3, "type": "SCALAR"},
        ],
    }
    json_raw = json.dumps(gltf, separators=(",", ":")).encode("utf-8")
    json_pad = (4 - (len(json_raw) % 4)) % 4
    json_chunk = json_raw + (b" " * json_pad)

    total_len = 12 + 8 + len(json_chunk) + 8 + len(bin_chunk)
    glb_bytes = (
        struct.pack("<4sII", b"glTF", 2, total_len)
        + struct.pack("<II", len(json_chunk), 0x4E4F534A)
        + json_chunk
        + struct.pack("<II", len(bin_chunk), 0x004E4942)
        + bin_chunk
    )
    glb_path = tmp_path / "fin.glb"
    glb_path.write_bytes(glb_bytes)

    rc_i, info = _run_import(repo_root, ["inspect", str(glb_path)])
    assert rc_i == 0
    assert info["ok"] is True
    assert info["meta"]["up_axis"] == "y"
    assert info["meta"]["input_units"] == "m"

    rc_r, ir_doc = _run_import(repo_root, ["read", str(glb_path)])
    assert rc_r == 0
    validate_ir(ir_doc)
    assert len(ir_doc["elements"]) == 1
    el = ir_doc["elements"][0]
    assert el["name"] == "TranslatedFin"
    assert el["material"] == "BrushedSteel"
    # World Y-up meters (10,3,-5), (11,3,-5), (10,5,-5) -> Z-up mm (x, -z, y) * 1000
    assert el["mesh"]["vertices"] == [
        [10000.0, 5000.0, 3000.0],
        [11000.0, 5000.0, 3000.0],
        [10000.0, 5000.0, 5000.0],
    ]
    assert el["mesh"]["faces"] == [[0, 1, 2]]


def test_import_ifc4_optional(
    repo_root: Path,
    tmp_path: Path,
    validate_ir: Callable[[dict[str, Any]], None],
) -> None:
    ifcopenshell = pytest.importorskip("ifcopenshell")
    import ifcopenshell.api  # type: ignore

    ifc_file = ifcopenshell.api.run("project.create_file", version="IFC4")
    proj = ifcopenshell.api.run("root.create_entity", ifc_file, ifc_class="IfcProject", name="UnitTestProj")
    ifcopenshell.api.run("unit.assign_unit", ifc_file, length={"is_metric": True, "raw": "MILLIMETRES"})
    ctx = ifcopenshell.api.run("context.add_context", ifc_file, context_type="Model")
    body = ifcopenshell.api.run(
        "context.add_context",
        ifc_file,
        context_type="Model",
        context_identifier="Body",
        target_view="MODEL_VIEW",
        parent=ctx,
    )
    site = ifcopenshell.api.run("root.create_entity", ifc_file, ifc_class="IfcSite", name="Site")
    bldg = ifcopenshell.api.run("root.create_entity", ifc_file, ifc_class="IfcBuilding", name="Bldg")
    storey = ifcopenshell.api.run("root.create_entity", ifc_file, ifc_class="IfcBuildingStorey", name="Level 1")
    storey.Elevation = 0.0
    ifcopenshell.api.run("aggregate.assign_object", ifc_file, relating_object=proj, products=[site])
    ifcopenshell.api.run("aggregate.assign_object", ifc_file, relating_object=site, products=[bldg])
    ifcopenshell.api.run("aggregate.assign_object", ifc_file, relating_object=bldg, products=[storey])

    wall = ifcopenshell.api.run("root.create_entity", ifc_file, ifc_class="IfcWall", name="W-North")
    ifcopenshell.api.run("spatial.assign_container", ifc_file, relating_structure=storey, products=[wall])
    w_rep = ifcopenshell.api.run(
        "geometry.add_wall_representation", ifc_file, context=body, length=6.0, height=3.0, thickness=0.2
    )
    ifcopenshell.api.run("geometry.assign_representation", ifc_file, product=wall, representation=w_rep)

    slab = ifcopenshell.api.run("root.create_entity", ifc_file, ifc_class="IfcSlab", name="S-01")
    ifcopenshell.api.run("spatial.assign_container", ifc_file, relating_structure=storey, products=[slab])
    s_rep = ifcopenshell.api.run(
        "geometry.add_slab_representation",
        ifc_file,
        context=body,
        depth=0.25,
        polyline=[(0.0, 0.0), (6.0, 0.0), (6.0, 4.0), (0.0, 4.0)],
    )
    ifcopenshell.api.run("geometry.assign_representation", ifc_file, product=slab, representation=s_rep)

    ifc_path = tmp_path / "tiny_model.ifc"
    ifc_file.write(str(ifc_path))

    rc_i, info = _run_import(repo_root, ["inspect", str(ifc_path), "--include-levels"])
    assert rc_i == 0
    assert info["ok"] is True
    assert info["meta"]["classes"].get("IfcWall") == 1
    assert info["meta"]["classes"].get("IfcSlab") == 1

    rc_r, ir_doc = _run_import(repo_root, ["read", str(ifc_path), "--include-levels"])
    assert rc_r == 0
    validate_ir(ir_doc)
    ifc_classes = {(el.get("extensions") or {}).get("ifc", {}).get("class") for el in ir_doc["elements"]}
    assert {"IfcBuildingStorey", "IfcWall", "IfcSlab"}.issubset(ifc_classes)


# ---------------------------------------------------------------------------
# 3. bimpipe_rhino.py headless .3dm round-trip (optional rhino3dm)
# ---------------------------------------------------------------------------


def test_rhino_3dm_write_and_read_roundtrip(
    tmp_path: Path,
    validate_ir: Callable[[dict[str, Any]], None],
) -> None:
    pytest.importorskip("rhino3dm")
    pytest.importorskip("yaml")
    import bimpipe_rhino  # type: ignore

    scene = Scene("unit:rhino-rt", units="mm")
    scene.add_level("level/L01", 0, name="L01")
    scene.add_level("level/L02", 3600, name="L02")
    scene.add_wall("wall/south", (0, 0, 0), (8000, 0, 0), level="L01", height=3600, name="SouthWall")
    scene.add_wall("wall/east", (8000, 0, 0), (8000, 6000, 0), level="L01", height=3600, name="EastWall")
    scene.add_floor("slab/L02", rect_loop(0, 0, 8000, 6000, z=3600), level="L02", name="SlabL02")

    ir_in = tmp_path / "in.ir.json"
    ir_in.write_text(scene.to_json(indent=2), encoding="utf-8")
    out_3dm = tmp_path / "roundtrip.3dm"
    ir_out = tmp_path / "out.ir.json"

    rc_w = bimpipe_rhino.cmd_write(
        argparse.Namespace(out=str(out_3dm), input=str(ir_in), no_analysis=True)
    )
    assert rc_w == 0
    assert out_3dm.is_file() and out_3dm.stat().st_size > 0

    rc_r = bimpipe_rhino.cmd_read(
        argparse.Namespace(
            file=str(out_3dm),
            map=None,
            units="mm",
            source_id="unit:rhino-rt-back",
            blobs_dir=str(tmp_path / "blobs"),
            include_hidden=False,
            out=str(ir_out),
        )
    )
    assert rc_r == 0
    rt_doc = json.loads(ir_out.read_text(encoding="utf-8"))
    validate_ir(rt_doc)

    by_key = {el["sync_key"]: el for el in rt_doc["elements"]}
    assert "level/L01" in by_key and by_key["level/L01"]["elevation"] == 0.0
    assert "level/L02" in by_key and by_key["level/L02"]["elevation"] == 3600.0
    assert "wall/south" in by_key and by_key["wall/south"]["kind"] == "wall"
    assert "wall/east" in by_key and by_key["wall/east"]["kind"] == "wall"
    assert "slab/L02" in by_key and by_key["slab/L02"]["kind"] == "floor"
    assert len(by_key["slab/L02"]["boundary"]) == 4


# ---------------------------------------------------------------------------
# 4. bimpipe_mcp.py JSON-RPC contract & shell injection defense
# ---------------------------------------------------------------------------


def test_mcp_initialize_and_tools_list() -> None:
    init_resp = bimpipe_mcp.dispatch({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}})
    assert init_resp is not None
    assert init_resp["result"]["protocolVersion"] == bimpipe_mcp.PROTOCOL_VERSION
    assert init_resp["result"]["serverInfo"]["name"] == "bimpipe-mcp"

    list_resp = bimpipe_mcp.dispatch({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}})
    assert list_resp is not None
    tool_names = [t["name"] for t in list_resp["result"]["tools"]]
    assert tool_names == ["bimpipe_status", "bimpipe_sync", "bimpipe_inspect", "bimpipe_export"]

    ping_resp = bimpipe_mcp.dispatch({"jsonrpc": "2.0", "id": 3, "method": "ping", "params": {}})
    assert ping_resp == {"jsonrpc": "2.0", "id": 3, "result": {}}

    bad_resp = bimpipe_mcp.dispatch({"jsonrpc": "2.0", "id": 4, "method": "nonexistent", "params": {}})
    assert bad_resp is not None
    assert bad_resp["error"]["code"] == -32601


@pytest.mark.parametrize(
    "malicious_cmd",
    [
        "python gen.py && whoami",
        "python gen.py || echo pwned",
        "python gen.py | cat /etc/passwd",
        "python gen.py; id",
        "python $(whoami)",
        "python `id`",
        "python gen.py > /tmp/out",
        "python gen.py & whoami",
    ],
)
def test_mcp_sync_rejects_shell_injection(malicious_cmd: str) -> None:
    resp = bimpipe_mcp.dispatch(
        {
            "jsonrpc": "2.0",
            "id": 99,
            "method": "tools/call",
            "params": {
                "name": "bimpipe_sync",
                "arguments": {"mode": "plan", "producer_cmd": malicious_cmd},
            },
        }
    )
    assert resp is not None
    assert resp["result"]["isError"] is True
    payload = json.loads(resp["result"]["content"][0]["text"])
    assert payload["ok"] is False
    assert payload["error"]["code"] == "UNSAFE_PRODUCER_CMD"


# ---------------------------------------------------------------------------
# 5. bimpipe_ui.py argv safety & CSRF Origin protection
# ---------------------------------------------------------------------------


def test_ui_cmd_template_and_render_argv_contains_shell_metacharacters(tmp_path: Path) -> None:
    with pytest.raises(ValueError):
        bimpipe_ui._parse_cmd_template("")
    with pytest.raises(ValueError):
        bimpipe_ui._parse_cmd_template("{exe} gen.py")

    schema = {
        "title": "Test UI",
        "params": [
            {"key": "label", "type": "text", "default": "A"},
            {"key": "span", "type": "slider", "min": 1000, "max": 12000, "default": 6000},
        ],
    }
    ctx = bimpipe_ui.MicroUiContext(
        schema=schema,
        cmd_template='python gen.py --params "{params_file}" --label "{label}" --span {span}',
        revit_target=None,
        doc=None,
        apply_args=[],
        out_path=tmp_path / "params.saved.json",
        run_audit=False,
    )

    pfile = tmp_path / "params.json"
    evil_label = "safe && calc; $(whoami) | cat"
    argv = ctx._render_producer_argv({"label": evil_label, "span": 7200}, pfile)
    assert isinstance(argv, list)
    # Metacharacters remain strictly isolated inside a single argv argument (never shell-expanded).
    assert argv[-3] == evil_label
    assert argv[-1] == "7200"
    assert str(pfile) in argv

    # Control characters in interpolated values are rejected outright.
    with pytest.raises(ValueError, match="control characters"):
        ctx._render_producer_argv({"label": "line1\nline2", "span": 6000}, pfile)


def test_ui_http_csrf_origin_protection_and_save(tmp_path: Path) -> None:
    out_path = tmp_path / "params.saved.json"
    schema = {
        "title": "CSRF Guard Test",
        "params": [{"key": "span", "type": "slider", "min": 2000, "max": 12000, "default": 6000}],
    }
    ctx = bimpipe_ui.MicroUiContext(
        schema=schema,
        cmd_template="python gen.py --params {params_file}",
        revit_target="2026",
        doc="TestDoc",
        apply_args=[],
        out_path=out_path,
        run_audit=False,
    )

    server = ThreadingHTTPServer(("127.0.0.1", 0), bimpipe_ui.make_handler(ctx))
    port = server.server_address[1]
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()

    try:
        def post_save(headers: dict[str, str], body_obj: dict[str, Any]) -> tuple[int, dict[str, Any]]:
            conn = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
            try:
                raw = json.dumps(body_obj).encode("utf-8")
                hdrs = {"Content-Type": "application/json", **headers}
                conn.request("POST", "/api/save", body=raw, headers=hdrs)
                resp = conn.getresponse()
                data = json.loads(resp.read().decode("utf-8"))
                return resp.status, data
            finally:
                conn.close()

        # 1. Spoofed cross-site Origin -> 403 FORBIDDEN_ORIGIN
        st1, d1 = post_save({"Origin": "https://evil.example"}, {"params": {"span": 9999}})
        assert st1 == 403
        assert d1["ok"] is False
        assert d1["error"]["code"] == "FORBIDDEN_ORIGIN"
        assert not out_path.exists()

        # 2. Null Origin (sandboxed iframe / file:// CSRF vector) -> 403 FORBIDDEN_ORIGIN
        st2, d2 = post_save({"Origin": "null"}, {"params": {"span": 9999}})
        assert st2 == 403
        assert d2["ok"] is False
        assert d2["error"]["code"] == "FORBIDDEN_ORIGIN"
        assert not out_path.exists()

        # 3. Spoofed Host header (DNS rebinding vector) -> 403 FORBIDDEN_ORIGIN
        st3, d3 = post_save({"Host": "evil.example:9000"}, {"params": {"span": 9999}})
        assert st3 == 403
        assert d3["ok"] is False
        assert d3["error"]["code"] == "FORBIDDEN_ORIGIN"
        assert not out_path.exists()

        # 4. Valid same-origin loopback POST -> 200 and persists params.json
        st4, d4 = post_save({"Origin": f"http://127.0.0.1:{port}"}, {"params": {"span": 9500}})
        assert st4 == 200
        assert d4["ok"] is True
        assert out_path.is_file()
        saved = json.loads(out_path.read_text(encoding="utf-8"))
        assert saved["span"] == 9500
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=5)
