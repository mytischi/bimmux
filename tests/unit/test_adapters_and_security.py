"""Headless unit tests for bimmux-py, bimmux-import, bimmux-rhino, and bimmux-mcp security."""

from __future__ import annotations

import argparse
import json
import os
import shutil
import struct
import subprocess
import sys
from pathlib import Path
from typing import Any, Callable

import pytest

from bimmux_py import Scene, box_mesh, poly_loop, rect_loop, sanitize_sync_key


# ---------------------------------------------------------------------------
# 1. bimmux_py fluent builder & schema compliance
# ---------------------------------------------------------------------------


def test_storefront_is_a_curtain_wall_with_doors_in_cells(validate_ir: Callable[[dict[str, Any]], None]) -> None:
    sc = Scene(source_id="t", units="mm")
    sc.add_level("l1", 0.0, name="L1")
    args = dict(columns=[800, 1000, 1200], rows=[2150, 650], frame_material="Frame", glass_material="Glass")
    sc.add_storefront(
        "sf", [0, 0, 0], [3000, 0, 0], "L1",
        doors=[{"column": 1, "row": 0, "hinge": "end", "swing": "right"}, {"column": 2, "row": 0, "sill": True}],
        mullion_parameters={"RUS_Name": "Mullion", "Test_Len": {"value": 50.0, "unit": "mm"}},
        panel_parameters={"RUS_Name": "Glazing", "bip:ALL_MODEL_MARK": "P-1"},
        panel_parameters_by_type={"Solid 24": {"RUS_Name": "Spandrel"}},
        **args,
    )
    sc.add_wall(
        "cw/direct", [0, 4000, 0], [2000, 4000, 0], "L1", height=2800,
        curtain={"columns": [1000, 1000], "rows": [2800]},
        mullion_parameters={"RUS_Name": "DirectMullion"},
        panel_parameters={"RUS_Name": "DirectPanel"},
        panel_parameters_by_type={"Glazed": {"RUS_Name": "DirectGlass"}},
    )
    doc = sc.to_dict()
    validate_ir(doc)
    assert doc["schema_version"] == "0.3"
    wall = next(e for e in doc["elements"] if e["sync_key"] == "sf")
    assert wall["height"] == 2800
    assert wall["curtain"]["remove_mullions"] == [{"column": 1, "row": 0, "side": "bottom"}]
    assert wall["curtain"]["mullion_parameters"] == {"RUS_Name": "Mullion", "Test_Len": {"value": 50.0, "unit": "mm"}}
    assert wall["curtain"]["panel_parameters"] == {"RUS_Name": "Glazing", "bip:ALL_MODEL_MARK": "P-1"}
    assert wall["curtain"]["panel_parameters_by_type"] == {"Solid 24": {"RUS_Name": "Spandrel"}}
    direct = next(e for e in doc["elements"] if e["sync_key"] == "cw/direct")
    assert direct["curtain"]["mullion_parameters"] == {"RUS_Name": "DirectMullion"}
    assert direct["curtain"]["panel_parameters"] == {"RUS_Name": "DirectPanel"}
    assert direct["curtain"]["panel_parameters_by_type"] == {"Glazed": {"RUS_Name": "DirectGlass"}}

    a, b = [e for e in doc["elements"] if e["kind"] == "family_instance"]
    assert (a["cell"], a["host_sync_key"]) == ({"column": 1, "row": 0}, "sf")
    assert (a["hand"], a["facing"]) == ([-1.0, 0.0, 0.0], [0.0, -1.0, 0.0])
    sizes = {f["key"]: f["types"][0]["values"] for f in doc["family_definitions"]}
    # Clear between 50 mm mullions: half of one on a grid line, all of one on the border, none under a door without a sill.
    assert sizes[a["family_ref"]] == {"Width": 950.0, "Height": 2125.0}
    assert sizes[b["family_ref"]] == {"Width": 1125.0, "Height": 2075.0}
    assert all(f["hosting"] == "curtain_panel" for f in doc["family_definitions"])

    with pytest.raises(ValueError, match="columns add up"):
        Scene(source_id="t", units="mm").add_storefront("sf", [0, 0, 0], [3100, 0, 0], "L1", **args)


def test_bimmux_py_helpers_and_scene_schema_validation(validate_ir: Callable[[dict[str, Any]], None]) -> None:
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

    s = Scene("unit:bimmux-py", units="mm")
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
    assert reloaded.to_dict()["source"]["id"] == "unit:bimmux-py"


def test_property_line_is_valid_in_every_schema(validate_ir: Callable[[dict[str, Any]], None]) -> None:
    ring = [[0, 0, 0], [9000, 0, 300], [9000, 6000, 500], [0, 6000, 200]]
    scene = Scene("site", units="mm")
    scene.add_property_line("site/plot", ring, height=1000, name="Site boundary")
    scene.add_property_line("site/plot2", ring)
    doc = scene.to_dict()
    validate_ir(doc)
    plot, default = doc["elements"]
    assert (plot["kind"], plot["height"], len(plot["boundary"])) == ("property_line", 1000, 4)
    assert "height" not in default
    with pytest.raises(Exception):
        validate_ir({**doc, "elements": [{**plot, "boundary": ring[:2]}]})


def test_bimmux_py_rejects_duplicate_and_invalid_sync_keys() -> None:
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
# 2. Native Rust `bimmux-import` (OBJ, ASCII STL, binary STL, GLB, native IFC4)
# ---------------------------------------------------------------------------


def _run_import(import_bin: Path, args: list[str]) -> tuple[int, dict[str, Any]]:
    proc = subprocess.run(
        [str(import_bin), *args],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=30,
    )
    assert proc.stdout.strip(), f"bimmux-import produced empty stdout (rc={proc.returncode}): {proc.stderr}"
    return proc.returncode, json.loads(proc.stdout)


def test_import_obj_groups_materials_and_schema(
    bimmux_bin: Path,
    find_rust_bin: Callable[[str], Path],
    tmp_path: Path,
    validate_ir: Callable[[dict[str, Any]], None],
) -> None:
    import_bin = find_rust_bin("bimmux-import")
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

    rc_i, info = _run_import(import_bin, ["inspect", str(obj_path)])
    assert rc_i == 0
    assert info["ok"] is True
    assert info["elements_count"] == 2
    assert info["total_faces"] == 3  # 1 quad -> 2 tris + 1 tri

    # Verify git-style external plugin dispatch via `bimmux import inspect ...`
    dispatch_proc = subprocess.run(
        [str(bimmux_bin), "import", "inspect", str(obj_path)],
        capture_output=True,
        text=True,
        encoding="utf-8",
        timeout=30,
    )
    assert dispatch_proc.returncode == 0, dispatch_proc.stderr
    assert json.loads(dispatch_proc.stdout)["total_faces"] == 3

    rc_r, ir_doc = _run_import(import_bin, ["read", str(obj_path)])
    assert rc_r == 0
    validate_ir(ir_doc)
    assert len(ir_doc["elements"]) == 2
    by_name = {el["name"]: el for el in ir_doc["elements"]}
    assert by_name["BasePlate"]["material"] == "Concrete"
    assert by_name["RoofFin"]["material"] == "Aluminium"
    assert len(by_name["BasePlate"]["mesh"]["faces"]) == 2

    rc_m, merged = _run_import(import_bin, ["read", str(obj_path), "--merge"])
    assert rc_m == 0
    validate_ir(merged)
    assert len(merged["elements"]) == 1
    assert len(merged["elements"][0]["mesh"]["faces"]) == 3


def test_import_ascii_stl_and_schema(
    find_rust_bin: Callable[[str], Path],
    tmp_path: Path,
    validate_ir: Callable[[dict[str, Any]], None],
) -> None:
    import_bin = find_rust_bin("bimmux-import")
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

    rc_i, info = _run_import(import_bin, ["inspect", str(stl_path)])
    assert rc_i == 0
    assert info["ok"] is True
    assert info["total_vertices"] == 4  # shared vertices welded
    assert info["total_faces"] == 4

    rc_r, ir_doc = _run_import(import_bin, ["read", str(stl_path)])
    assert rc_r == 0
    validate_ir(ir_doc)
    assert len(ir_doc["elements"]) == 1
    assert len(ir_doc["elements"][0]["mesh"]["vertices"]) == 4


def test_import_binary_stl_and_schema(
    find_rust_bin: Callable[[str], Path],
    tmp_path: Path,
    validate_ir: Callable[[dict[str, Any]], None],
) -> None:
    import_bin = find_rust_bin("bimmux-import")
    stl_path = tmp_path / "plate_bin.stl"
    header = b"bimmux binary stl test".ljust(80, b"\x00")
    tri1 = struct.pack("<12fH", 0, 0, 1, 0, 0, 0, 500, 0, 0, 500, 500, 0, 0)
    tri2 = struct.pack("<12fH", 0, 0, 1, 0, 0, 0, 500, 500, 0, 0, 500, 0, 0)
    stl_path.write_bytes(header + struct.pack("<I", 2) + tri1 + tri2)

    rc_i, info = _run_import(import_bin, ["inspect", str(stl_path)])
    assert rc_i == 0
    assert info["ok"] is True
    assert info["total_vertices"] == 4
    assert info["total_faces"] == 2
    assert info["bbox"] == {"min": [0.0, 0.0, 0.0], "max": [500.0, 500.0, 0.0]}

    rc_r, ir_doc = _run_import(import_bin, ["read", str(stl_path)])
    assert rc_r == 0
    validate_ir(ir_doc)
    assert len(ir_doc["elements"]) == 1


def test_import_glb_node_transform_and_yup_to_zup(
    find_rust_bin: Callable[[str], Path],
    tmp_path: Path,
    validate_ir: Callable[[dict[str, Any]], None],
) -> None:
    import_bin = find_rust_bin("bimmux-import")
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

    rc_i, info = _run_import(import_bin, ["inspect", str(glb_path)])
    assert rc_i == 0
    assert info["ok"] is True
    assert info["meta"]["up_axis"] == "y"
    assert info["meta"]["input_units"] == "m"

    rc_r, ir_doc = _run_import(import_bin, ["read", str(glb_path)])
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


def test_import_ifc4_native_rust(
    find_rust_bin: Callable[[str], Path],
    tmp_path: Path,
    validate_ir: Callable[[dict[str, Any]], None],
) -> None:
    """Zero-Python pure-Rust IFC4 import powered by ifc-lite-core + ifc-lite-geometry."""
    import_bin = find_rust_bin("bimmux-import")
    ifc_step = "\n".join(
        [
            "ISO-10303-21;",
            "HEADER;",
            "FILE_DESCRIPTION(('ViewDefinition [CoordinationView]'),'2;1');",
            "FILE_NAME('tiny_model.ifc','2026-01-01T00:00:00',(''),(''),'bimmux','bimmux','');",
            "FILE_SCHEMA(('IFC4'));",
            "ENDSEC;",
            "DATA;",
            "#1=IFCPROJECT('0000000000000000000001',$,'UnitTestProj',$,$,$,$,(#10),#2);",
            "#2=IFCUNITASSIGNMENT((#3));",
            "#3=IFCSIUNIT(*,.LENGTHUNIT.,.MILLI.,.METRE.);",
            "#10=IFCGEOMETRICREPRESENTATIONCONTEXT($,'Model',3,1.E-05,#11,$);",
            "#11=IFCAXIS2PLACEMENT3D(#12,$,$);",
            "#12=IFCCARTESIANPOINT((0.,0.,0.));",
            "#20=IFCBUILDINGSTOREY('0000000000000000000020',$,'Level 1',$,$,#21,$,$,.ELEMENT.,0.);",
            "#21=IFCLOCALPLACEMENT($,#11);",
            "#30=IFCRECTANGLEPROFILEDEF(.AREA.,$,#31,6000.,200.);",
            "#31=IFCAXIS2PLACEMENT2D(#32,$);",
            "#32=IFCCARTESIANPOINT((3000.,0.));",
            "#33=IFCDIRECTION((0.,0.,1.));",
            "#34=IFCEXTRUDEDAREASOLID(#30,#11,#33,3000.);",
            "#35=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#34));",
            "#36=IFCPRODUCTDEFINITIONSHAPE($,$,(#35));",
            "#40=IFCWALL('0000000000000000000040',$,'W-North',$,'Basic Wall 200',#21,#36,'W-01',.STANDARD.);",
            "#41=IFCRECTANGLEPROFILEDEF(.AREA.,$,#42,6000.,4000.);",
            "#42=IFCAXIS2PLACEMENT2D(#43,$);",
            "#43=IFCCARTESIANPOINT((3000.,2000.));",
            "#44=IFCEXTRUDEDAREASOLID(#41,#11,#33,250.);",
            "#45=IFCSHAPEREPRESENTATION(#10,'Body','SweptSolid',(#44));",
            "#46=IFCPRODUCTDEFINITIONSHAPE($,$,(#45));",
            "#47=IFCSLAB('0000000000000000000047',$,'S-01',$,'Slab 250',#21,#46,'S-01',.FLOOR.);",
            "#48=IFCRELCONTAINEDINSPATIALSTRUCTURE('0000000000000000000048',$,$,$,(#40,#47),#20);",
            "#50=IFCPROPERTYSINGLEVALUE('FireRating',$,IFCLABEL('REI60'),$);",
            "#51=IFCPROPERTYSET('0000000000000000000051',$,'Pset_WallCommon',$,(#50));",
            "#52=IFCRELDEFINESBYPROPERTIES('0000000000000000000052',$,$,$,(#40),#51);",
            "ENDSEC;",
            "END-ISO-10303-21;",
        ]
    )
    ifc_path = tmp_path / "tiny_model.ifc"
    ifc_path.write_text(ifc_step + "\n", encoding="utf-8")

    rc_i, info = _run_import(import_bin, ["inspect", str(ifc_path), "--include-levels"])
    assert rc_i == 0
    assert info["ok"] is True
    assert info["meta"]["engine"] == "ifc-lite"
    assert info["meta"]["schema"] == "IFC4"
    assert info["meta"]["classes"].get("IfcWall") == 1
    assert info["meta"]["classes"].get("IfcSlab") == 1

    rc_r, ir_doc = _run_import(import_bin, ["read", str(ifc_path), "--include-levels", "--psets-to-params"])
    assert rc_r == 0
    validate_ir(ir_doc)
    by_name = {el["name"]: el for el in ir_doc["elements"]}
    assert "Level 1" in by_name and by_name["Level 1"]["kind"] == "level"
    assert by_name["W-North"]["category"] == "OST_Walls"
    assert by_name["W-North"]["parameters"]["Pset_WallCommon.FireRating"] == "REI60"
    assert by_name["S-01"]["category"] == "OST_Floors"
    assert len(by_name["W-North"]["mesh"]["faces"]) >= 12
    assert len(by_name["S-01"]["mesh"]["faces"]) >= 12
    ifc_classes = {(el.get("extensions") or {}).get("ifc", {}).get("class") for el in ir_doc["elements"]}
    assert {"IfcBuildingStorey", "IfcWall", "IfcSlab"}.issubset(ifc_classes)


# ---------------------------------------------------------------------------
# 3. bimmux_rhino.py headless .3dm round-trip (optional rhino3dm)
# ---------------------------------------------------------------------------


def test_rhino_3dm_write_and_read_roundtrip(
    tmp_path: Path,
    validate_ir: Callable[[dict[str, Any]], None],
) -> None:
    pytest.importorskip("rhino3dm")
    pytest.importorskip("yaml")
    import bimmux_rhino  # type: ignore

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

    rc_w = bimmux_rhino.cmd_write(
        argparse.Namespace(out=str(out_3dm), input=str(ir_in), no_analysis=True)
    )
    assert rc_w == 0
    assert out_3dm.is_file() and out_3dm.stat().st_size > 0

    rc_r = bimmux_rhino.cmd_read(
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
# 4. Native Rust `bimmux mcp` JSON-RPC contract & shell injection defense
# ---------------------------------------------------------------------------


def _find_bimmux_exe(repo_root: Path) -> Path | None:
    env_bin = os.environ.get("BIMMUX_BIN")
    if env_bin and Path(env_bin).is_file():
        return Path(env_bin)
    for rel in (
        "target/release/bimmux.exe",
        "target/release/bimmux",
        "target/debug/bimmux.exe",
        "target/debug/bimmux",
    ):
        cand = repo_root / rel
        if cand.is_file():
            return cand
    found = shutil.which("bimmux")
    return Path(found) if found else None


def _require_bimmux_exe(repo_root: Path) -> Path:
    exe = _find_bimmux_exe(repo_root)
    if exe is None:
        if os.environ.get("BIMMUX_REQUIRE_BIN") == "1":
            pytest.fail("BIMMUX_REQUIRE_BIN=1 but bimmux binary not found")
        pytest.skip("bimmux Rust binary not built in this environment")
    return exe


def _run_mcp_requests(
    repo_root: Path,
    requests: list[dict[str, Any]],
    cwd: Path | None = None,
    env: dict[str, str] | None = None,
) -> list[dict[str, Any]]:
    exe = _require_bimmux_exe(repo_root)
    stdin_payload = "".join(json.dumps(r) + "\n" for r in requests)
    proc = subprocess.run(
        [str(exe), "mcp"],
        input=stdin_payload,
        capture_output=True,
        text=True,
        encoding="utf-8",
        timeout=20,
        check=False,
        cwd=cwd,
        env=env,
    )
    assert proc.returncode == 0, f"bimmux mcp failed ({proc.returncode}): {proc.stderr}"
    return [json.loads(line) for line in proc.stdout.splitlines() if line.strip()]


def test_mcp_initialize_and_tools_list(repo_root: Path) -> None:
    resps = _run_mcp_requests(
        repo_root,
        [
            {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}},
            {"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}},
            {"jsonrpc": "2.0", "id": 3, "method": "ping", "params": {}},
            {"jsonrpc": "2.0", "id": 4, "method": "nonexistent", "params": {}},
        ],
    )
    by_id = {r["id"]: r for r in resps}
    assert by_id[1]["result"]["protocolVersion"] == "2024-11-05"
    assert by_id[1]["result"]["serverInfo"]["name"] == "bimmux-mcp"

    tool_names = [t["name"] for t in by_id[2]["result"]["tools"]]
    assert tool_names == ["bimmux_status", "bimmux_sync", "bimmux_inspect", "bimmux_export"]

    assert by_id[3] == {"jsonrpc": "2.0", "id": 3, "result": {}}
    assert by_id[4]["error"]["code"] == -32601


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
def test_mcp_sync_rejects_shell_injection(repo_root: Path, malicious_cmd: str) -> None:
    resps = _run_mcp_requests(
        repo_root,
        [
            {
                "jsonrpc": "2.0",
                "id": 99,
                "method": "tools/call",
                "params": {
                    "name": "bimmux_sync",
                    "arguments": {"mode": "plan", "producer_cmd": malicious_cmd},
                },
            }
        ],
    )
    assert len(resps) == 1
    resp = resps[0]
    assert resp["result"]["isError"] is True
    payload = json.loads(resp["result"]["content"][0]["text"])
    assert payload["ok"] is False
    assert payload["error"]["code"] == "UNSAFE_PRODUCER_CMD"


@pytest.mark.parametrize("mode", ["read_only", "writable"])
def test_project_target_mode_gates_cli_apply_and_mcp_sync(repo_root: Path, tmp_path: Path, mode: str) -> None:
    exe = _require_bimmux_exe(repo_root)
    # An empty LOCALAPPDATA hides every live Revit, and PID 0 matches none: nothing can be written.
    env = {**os.environ, "LOCALAPPDATA": str(tmp_path / "appdata")}
    workspace = tmp_path / "workspace"
    workspace.mkdir()

    def cli(*args: str, cwd: Path = workspace, stdin: str | None = None) -> dict[str, Any]:
        proc = subprocess.run(
            [str(exe), "--json", "--target", "pid:0", "--doc", "sample", *args],
            input=stdin,
            capture_output=True,
            text=True,
            encoding="utf-8",
            timeout=20,
            check=False,
            cwd=cwd,
            env=env,
        )
        return json.loads(proc.stdout)

    subprocess.run([str(exe), "project", "init"], cwd=workspace, env=env, check=True, capture_output=True, timeout=20)
    project = workspace / ".bimmux" / "project.yaml"
    text = project.read_text(encoding="utf-8")
    assert "mode: read_only" in text
    if mode == "writable":
        project.write_text(text.replace("mode: read_only", "mode: writable"), encoding="utf-8")

    scene = Scene("unit:guard", units="mm")
    scene.add_level("level/L01", 0, name="L01")
    ir_path = workspace / "model.ir.json"
    ir_path.write_text(scene.to_json(), encoding="utf-8")

    unreachable = {"DAEMON_UNREACHABLE", "TARGET_NOT_FOUND"}
    write_codes = {"READ_ONLY_GUARD"} if mode == "read_only" else unreachable

    assert cli("apply", str(ir_path))["error"]["code"] in write_codes
    # The IR's own workspace protects it even when the command runs elsewhere.
    assert cli("apply", str(ir_path), cwd=tmp_path)["error"]["code"] in write_codes
    # Piped IR is judged by the current directory.
    assert cli("apply", "-", stdin=scene.to_json())["error"]["code"] in write_codes
    assert cli("doc", "save")["error"]["code"] in write_codes
    assert cli("plan", str(ir_path))["error"]["code"] in unreachable

    def sync(sync_mode: str) -> dict[str, Any]:
        arguments = {"mode": sync_mode, "ir_path": str(ir_path), "doc": "sample", "target": "pid:0"}
        request = {
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {"name": "bimmux_sync", "arguments": {**arguments, "only": ["level/*"]}},
        }
        [response] = _run_mcp_requests(repo_root, [request], cwd=tmp_path, env=env)
        return json.loads(response["result"]["content"][0]["text"])

    applied = sync("apply")
    if mode == "read_only":
        assert applied["error"]["code"] == "READ_ONLY_GUARD"
    else:
        assert applied["response"]["error"]["code"] in unreachable
    assert sync("plan")["response"]["error"]["code"] in unreachable


# ---------------------------------------------------------------------------
# 5. bimmux_py IR v0.3 forward-compatible passthrough (Unix stream contract)
# ---------------------------------------------------------------------------


def test_bimmux_py_scene_roundtrips_ir_v03_and_unknown_top_level_keys(tmp_path: Path) -> None:
    v03_doc = {
        "schema_version": "0.3",
        "units": "mm",
        "coord_system": {"origin": "internal"},
        "source": {"id": "bimcraft_test", "tool": "bimmux-bimcraft"},
        "materials": {"Concrete": {"color": [180, 180, 180]}},
        "system_types": [{"id": "wt-250", "kind": "wall", "name": "Ext 250"}],
        "family_definitions": [{"id": "fam-door", "name": "Single Door"}],
        "custom_studio_meta": {"project_code": "ARC-77"},
        "elements": [
            {"sync_key": "lvl/L01", "kind": "level", "name": "Level 1", "elevation": 0.0},
        ],
    }
    in_file = tmp_path / "v03.ir.json"
    in_file.write_text(json.dumps(v03_doc, ensure_ascii=False), encoding="utf-8")

    scene = Scene.load(in_file)
    out = scene.to_dict()
    assert out["schema_version"] == "0.3"
    assert out["materials"] == v03_doc["materials"]
    assert out["system_types"] == v03_doc["system_types"]
    assert out["family_definitions"] == v03_doc["family_definitions"]
    assert out["custom_studio_meta"] == {"project_code": "ARC-77"}
    assert len(out["elements"]) == 1

