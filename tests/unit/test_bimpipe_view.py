"""Unit tests for Stage 1 bimpipe WebGL 3D Viewer (viewer_engine, viewer_template, bimpipe_view)."""

from __future__ import annotations

import copy
import json
import math
import os
import re
import shutil
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from http.server import ThreadingHTTPServer
from pathlib import Path
from typing import Any

import pytest

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
UI_DIR = REPO_ROOT / "ui"
if str(UI_DIR) not in sys.path:
    sys.path.insert(0, str(UI_DIR))

import bimpipe_view  # noqa: E402
import viewer_engine  # noqa: E402


# ---------------------------------------------------------------------------
# Helpers
# ---------------------------------------------------------------------------


def _assert_valid_mesh(mesh: dict[str, Any]) -> None:
    verts = mesh["vertices"]
    idxs = mesh["indices"]
    assert len(verts) >= 9 and len(verts) % 3 == 0
    assert len(idxs) >= 3 and len(idxs) % 3 == 0
    assert all(math.isfinite(v) for v in verts)
    n_verts = len(verts) // 3
    for idx in idxs:
        assert isinstance(idx, int) and 0 <= idx < n_verts


def _triangle_area_2d(
    a: tuple[float, float],
    b: tuple[float, float],
    c: tuple[float, float],
) -> float:
    return 0.5 * ((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]))


def _extract_bootstrap_json(html_str: str) -> dict[str, Any]:
    m = re.search(
        r'<script id="bimpipe-bootstrap" type="application/json">(.*?)</script>',
        html_str,
        flags=re.DOTALL,
    )
    assert m is not None, "Missing bimpipe-bootstrap JSON script block"
    return json.loads(m.group(1))


def _line(p0: list[float], p1: list[float]) -> dict[str, Any]:
    return {"type": "line", "start": p0, "end": p1}


def _rect_loop(x0: float, y0: float, x1: float, y1: float, z: float, ccw: bool = True) -> list[dict[str, Any]]:
    pts = [[x0, y0, z], [x1, y0, z], [x1, y1, z], [x0, y1, z]]
    if not ccw:
        pts.reverse()
    return [_line(pts[i], pts[(i + 1) % 4]) for i in range(4)]


# ---------------------------------------------------------------------------
# 1. Pure-Python 2D Ear-Clipping & Hole Bridging
# ---------------------------------------------------------------------------


def test_triangulate_concave_l_polygon_with_hole() -> None:
    # Concave L-shape: 10x10 square minus top-right 4x4 notch => area = 100 - 16 = 84
    outer = [(0.0, 0.0), (10.0, 0.0), (10.0, 6.0), (6.0, 6.0), (6.0, 10.0), (0.0, 10.0)]
    # Two CW holes: 2x2 (area 4) and 1x2 (area 2) => net area = 78
    hole1 = [(1.0, 1.0), (1.0, 3.0), (3.0, 3.0), (3.0, 1.0)]
    hole2 = [(7.0, 1.0), (7.0, 3.0), (8.0, 3.0), (8.0, 1.0)]

    pts, tris = viewer_engine.triangulate_polygon_2d(outer, [hole1, hole2])
    assert len(tris) >= 8
    total_area = 0.0
    for i0, i1, i2 in tris:
        a = _triangle_area_2d(pts[i0], pts[i1], pts[i2])
        assert a > 1e-9, f"Expected CCW non-degenerate triangle, got area={a}"
        total_area += a
    assert math.isclose(total_area, 78.0, rel_tol=1e-4, abs_tol=1e-4)


def test_triangulate_concave_u_shape_with_reversed_winding() -> None:
    # CW outer U-shape (10x6 minus central 4x3 cutout => area = 60 - 12 = 48)
    outer_cw = list(reversed([
        (0.0, 0.0), (10.0, 0.0), (10.0, 6.0), (7.0, 6.0),
        (7.0, 3.0), (3.0, 3.0), (3.0, 6.0), (0.0, 6.0),
    ]))
    # CCW hole (should be auto-reversed to CW): 1x1 at (1,1)-(2,2) => net area = 47
    hole_ccw = [(1.0, 1.0), (2.0, 1.0), (2.0, 2.0), (1.0, 2.0)]
    pts, tris = viewer_engine.triangulate_polygon_2d(outer_cw, [hole_ccw])
    assert len(tris) >= 6
    total_area = sum(_triangle_area_2d(pts[i0], pts[i1], pts[i2]) for i0, i1, i2 in tris)
    assert math.isclose(total_area, 47.0, rel_tol=1e-4, abs_tol=1e-4)


# ---------------------------------------------------------------------------
# 2. Solid Mesh Compilation for All IR v0.1 & v0.2 Kinds + Unit Normalization
# ---------------------------------------------------------------------------


def test_all_ir_kinds_solid_mesh_extraction() -> None:
    doc: dict[str, Any] = {
        "schema_version": "0.2",
        "units": "mm",
        "source": {"id": "test:all-kinds"},
        "elements": [
            {"sync_key": "level/L01", "kind": "level", "name": "L01", "elevation": 0},
            {"sync_key": "level/L02", "kind": "level", "name": "L02", "elevation": 3600},
            {"sync_key": "grid/A", "kind": "grid", "name": "A", "curve": _line([0, -1000, 0], [0, 9000, 0])},
            # Straight wall
            {
                "sync_key": "wall/straight",
                "kind": "wall",
                "level": "L01",
                "top_level": "L02",
                "curve": _line([0, 0, 0], [6000, 0, 0]),
            },
            # Curved arc wall
            {
                "sync_key": "wall/arc",
                "kind": "wall",
                "level": "L01",
                "height": 3000,
                "curve": {"type": "arc", "start": [0, 0, 0], "mid": [3000, 1500, 0], "end": [6000, 0, 0]},
            },
            # NURBS wall
            {
                "sync_key": "wall/nurbs",
                "kind": "wall",
                "level": "L01",
                "height": 2800,
                "curve": {
                    "type": "nurbs",
                    "degree": 2,
                    "control_points": [[0, 4000, 0], [3000, 5200, 0], [6000, 4000, 0]],
                    "knots": [0, 0, 0, 1, 1, 1],
                },
            },
            # Vertical profile wall
            {
                "sync_key": "wall/profile",
                "kind": "wall",
                "level": "L01",
                "profile": [
                    _line([0, 8000, 0], [5000, 8000, 0]),
                    _line([5000, 8000, 0], [5000, 8000, 3200]),
                    _line([5000, 8000, 3200], [2500, 8000, 4000]),
                    _line([2500, 8000, 4000], [0, 8000, 3200]),
                    _line([0, 8000, 3200], [0, 8000, 0]),
                ],
            },
            # Concave L-slab with opening
            {
                "sync_key": "slab/L02",
                "kind": "floor",
                "level": "L02",
                "boundary": [
                    _line([0, 0, 3600], [8000, 0, 3600]),
                    _line([8000, 0, 3600], [8000, 4000, 3600]),
                    _line([4000, 4000, 3600], [4000, 8000, 3600]),
                    _line([0, 8000, 3600], [0, 0, 3600]),
                ],
                "openings": [_rect_loop(1000, 1000, 3000, 3000, 3600, ccw=False)],
            },
            {"sync_key": "roof/R1", "kind": "roof", "level": "L02", "boundary": _rect_loop(0, 0, 4000, 4000, 6000)},
            {"sync_key": "ceil/C1", "kind": "ceiling", "level": "L01", "boundary": _rect_loop(0, 0, 4000, 4000, 2900)},
            {"sync_key": "topo/T1", "kind": "toposolid", "level": "L01", "boundary": _rect_loop(-2000, -2000, 10000, 10000, -200)},
            # Column & Beam
            {
                "sync_key": "col/C1",
                "kind": "column",
                "level": "L01",
                "top_level": "L02",
                "base_point": [1000, 1000, 0],
                "rotation_deg": 30,
            },
            {
                "sync_key": "beam/B1",
                "kind": "beam",
                "level": "L02",
                "curve": _line([0, 0, 3600], [6000, 0, 3600]),
            },
            # Pipe with insulation
            {
                "sync_key": "mep/pipe/P1",
                "kind": "pipe",
                "level": "L01",
                "curve": _line([1000, 2000, 2500], [5000, 2000, 2500]),
                "diameter_mm": 100,
                "insulation_mm": 25,
                "connectors": [{"id": "c0", "point": [1000, 2000, 2500], "domain": "piping"}],
            },
            # Rectangular duct with insulation
            {
                "sync_key": "mep/duct/D1",
                "kind": "duct",
                "level": "L01",
                "curve": _line([1000, 3000, 2900], [5000, 3000, 2900]),
                "shape": "rectangular",
                "width_mm": 400,
                "height_mm": 250,
                "insulation_mm": 20,
            },
            # Round duct with insulation
            {
                "sync_key": "mep/duct/D2",
                "kind": "duct",
                "level": "L01",
                "curve": _line([1000, 3500, 2900], [5000, 3500, 2900]),
                "shape": "round",
                "diameter_mm": 315,
                "insulation_mm": 15,
            },
            # Cable tray & conduit
            {
                "sync_key": "mep/tray/T1",
                "kind": "cable_tray",
                "level": "L01",
                "curve": _line([1000, 1500, 2800], [5000, 1500, 2800]),
                "width_mm": 300,
                "height_mm": 100,
            },
            {
                "sync_key": "mep/conduit/C1",
                "kind": "conduit",
                "level": "L01",
                "curve": _line([1000, 1200, 2850], [5000, 1200, 2850]),
                "diameter_mm": 32,
            },
            # MEP equipment with 2 connectors
            {
                "sync_key": "mep/equip/AHU1",
                "kind": "mep_equipment",
                "level": "L01",
                "location": [1500, 3000, 0],
                "width_mm": 1200,
                "depth_mm": 900,
                "height_mm": 1600,
                "connectors": [
                    {"id": "out", "point": [2100, 3000, 1200], "domain": "hvac"},
                    {"id": "in", "point": [1500, 2550, 800], "domain": "piping"},
                ],
            },
            # Family instance & component family
            {
                "sync_key": "fam/door1",
                "kind": "family_instance",
                "level": "L01",
                "family_name": "Single-Flush",
                "type_name": "900x2100",
                "location": [3000, 0, 0],
            },
            {
                "sync_key": "comp/canopy",
                "kind": "component_family",
                "level": "L01",
                "family_name": "Canopy",
                "location": [4000, 4000, 3000],
            },
            # Direct shape with quad face
            {
                "sync_key": "ds/box1",
                "kind": "direct_shape",
                "category": "OST_GenericModel",
                "mesh": {
                    "vertices": [
                        [0, 0, 0], [1000, 0, 0], [1000, 1000, 0], [0, 1000, 0],
                        [0, 0, 1000], [1000, 0, 1000], [1000, 1000, 1000], [0, 1000, 1000],
                    ],
                    "faces": [
                        [0, 3, 2, 1], [4, 5, 6, 7],
                        [0, 1, 5, 4], [1, 2, 6, 5], [2, 3, 7, 6], [3, 0, 4, 7],
                    ],
                },
            },
            # Room, Area, Opening
            {"sync_key": "room/R101", "kind": "room", "level": "L01", "boundary": _rect_loop(500, 500, 3500, 3500, 0)},
            {"sync_key": "area/A101", "kind": "area", "level": "L01", "boundary": _rect_loop(500, 500, 3500, 3500, 0)},
            {
                "sync_key": "open/O1",
                "kind": "opening",
                "host_sync_key": "wall/straight",
                "boundary": [
                    _line([1000, 0, 800], [2200, 0, 800]),
                    _line([2200, 0, 800], [2200, 0, 2200]),
                    _line([2200, 0, 2200], [1000, 0, 2200]),
                    _line([1000, 0, 2200], [1000, 0, 800]),
                ],
            },
        ],
    }

    scene = viewer_engine.ir_to_viewer_scene(doc)
    assert scene["viewer_schema_version"] == viewer_engine.VIEWER_SCHEMA_VERSION
    assert scene["units_scene"] == "m"
    assert scene["units_source"] == "mm"
    assert scene["default_mode"] == "kind"

    by_sk = {e["sync_key"]: e for e in scene["elements"]}
    assert len(by_sk) == len(doc["elements"])

    # Every solid kind must produce valid finite meshes
    for sk, el in by_sk.items():
        if el["kind"] in ("level", "grid"):
            assert len(el["lines"]) >= 1, f"{sk} should emit datum lines"
        else:
            assert len(el["meshes"]) >= 1, f"{sk} ({el['kind']}) should emit at least 1 solid mesh"
            for m in el["meshes"]:
                _assert_valid_mesh(m)

    # Check pipe & duct insulation roles + connector diamond roles
    pipe_roles = {m["role"] for m in by_sk["mep/pipe/P1"]["meshes"]}
    assert pipe_roles == {"solid", "insulation", "connector"}

    duct1_roles = {m["role"] for m in by_sk["mep/duct/D1"]["meshes"]}
    assert duct1_roles == {"solid", "insulation"}
    insul_mesh = [m for m in by_sk["mep/duct/D1"]["meshes"] if m["role"] == "insulation"][0]
    assert insul_mesh["opacity"] <= 0.36

    duct2_roles = {m["role"] for m in by_sk["mep/duct/D2"]["meshes"]}
    assert duct2_roles == {"solid", "insulation"}

    equip_roles = {m["role"] for m in by_sk["mep/equip/AHU1"]["meshes"]}
    assert equip_roles == {"solid", "connector"}
    conn_mesh = [m for m in by_sk["mep/equip/AHU1"]["meshes"] if m["role"] == "connector"][0]
    # 2 octahedrons * 8 triangles * 3 indices = 48 indices
    assert len(conn_mesh["indices"]) == 48

    # DirectShape: 6 quads fan-triangulated -> 12 triangles -> 36 indices
    ds_mesh = by_sk["ds/box1"]["meshes"][0]
    assert len(ds_mesh["indices"]) == 36

    # Curved arc wall should have 12 prism segments -> 12 * 12 = 144 triangles -> 432 indices
    arc_wall_mesh = by_sk["wall/arc"]["meshes"][0]
    assert len(arc_wall_mesh["indices"]) == 12 * 12 * 3

    # Translucent spatial kinds
    assert by_sk["room/R101"]["opacity"] == pytest.approx(0.22)
    assert by_sk["open/O1"]["opacity"] == pytest.approx(0.25)


def test_units_mm_and_m_normalize_to_identical_meters() -> None:
    doc_mm = {
        "schema_version": "0.2",
        "units": "mm",
        "elements": [
            {"sync_key": "level/L1", "kind": "level", "name": "L1", "elevation": 0},
            {"sync_key": "level/L2", "kind": "level", "name": "L2", "elevation": 3000},
            {"sync_key": "wall/W1", "kind": "wall", "level": "L1", "top_level": "L2", "curve": _line([0, 0, 0], [5000, 0, 0])},
            {"sync_key": "pipe/P1", "kind": "pipe", "level": "L1", "curve": _line([1000, 2000, 2500], [4000, 2000, 2500]), "diameter_mm": 100},
        ],
    }
    doc_m = {
        "schema_version": "0.2",
        "units": "m",
        "elements": [
            {"sync_key": "level/L1", "kind": "level", "name": "L1", "elevation": 0.0},
            {"sync_key": "level/L2", "kind": "level", "name": "L2", "elevation": 3.0},
            {"sync_key": "wall/W1", "kind": "wall", "level": "L1", "top_level": "L2", "curve": _line([0.0, 0.0, 0.0], [5.0, 0.0, 0.0])},
            {"sync_key": "pipe/P1", "kind": "pipe", "level": "L1", "curve": _line([1.0, 2.0, 2.5], [4.0, 2.0, 2.5]), "diameter_mm": 100},
        ],
    }

    s_mm = viewer_engine.ir_to_viewer_scene(doc_mm)
    s_m = viewer_engine.ir_to_viewer_scene(doc_m)

    assert s_mm["bbox_m"]["min"] == s_m["bbox_m"]["min"]
    assert s_mm["bbox_m"]["max"] == s_m["bbox_m"]["max"]
    for emm, em in zip(s_mm["elements"], s_m["elements"]):
        assert emm["meshes"] == em["meshes"]


# ---------------------------------------------------------------------------
# 3. 3D Diff Engine
# ---------------------------------------------------------------------------


def test_3d_diff_classification_and_removed_ghost() -> None:
    base_doc = json.loads((REPO_ROOT / "examples" / "mep-routing.ir.json").read_text(encoding="utf-8"))
    curr_doc = copy.deepcopy(base_doc)

    # 1. Volatile-only change on col A1 -> must remain "unchanged"
    for el in curr_doc["elements"]:
        if el["sync_key"] == "struct/col/A1":
            el["content_hash"] = "a" * 64
            el["revit"] = {"element_id": 12345}
            el["extensions"] = {"debug": True}

    # 2. Metadata-only change on col B1 -> "modified_meta"
    for el in curr_doc["elements"]:
        if el["sync_key"] == "struct/col/B1":
            el["parameters"] = {"Mark": "C-B1-UPDATED"}

    # 3. Geometry change on pipe chw_main_01 -> "modified_geom"
    for el in curr_doc["elements"]:
        if el["sync_key"] == "mep/pipe/chw_main_01":
            el["curve"]["end"] = [5800, 2550, 2540]

    # 4. Remove conduit fa_01 -> "removed"
    curr_doc["elements"] = [el for el in curr_doc["elements"] if el["sync_key"] != "mep/conduit/fa_01"]

    # 5. Add a new pipe -> "added"
    curr_doc["elements"].append({
        "sync_key": "mep/pipe/new_branch",
        "kind": "pipe",
        "level": "Level 1",
        "curve": _line([3000, 2550, 2500], [3000, 4500, 2500]),
        "diameter_mm": 80,
    })

    diff = viewer_engine.compare_ir_scenes(curr_doc, base_doc)
    assert diff["statuses"]["struct/col/A1"] == "unchanged"
    assert diff["statuses"]["struct/col/B1"] == "modified_meta"
    assert diff["statuses"]["mep/pipe/chw_main_01"] == "modified_geom"
    assert diff["statuses"]["mep/conduit/fa_01"] == "removed"
    assert diff["statuses"]["mep/pipe/new_branch"] == "added"
    assert diff["summary"]["added"] == 1
    assert diff["summary"]["removed"] == 1
    assert diff["summary"]["modified_geom"] == 1
    assert diff["summary"]["modified_meta"] == 1

    scene = viewer_engine.ir_to_viewer_scene(curr_doc, compare_doc=base_doc)
    assert scene["has_diff"] is True
    assert scene["default_mode"] == "diff"
    by_sk = {e["sync_key"]: e for e in scene["elements"]}
    assert "mep/conduit/fa_01" in by_sk
    rem = by_sk["mep/conduit/fa_01"]
    assert rem["diff_status"] == "removed"
    assert rem["color_rgb"] == [239, 68, 68]
    assert rem["opacity"] <= 0.5
    assert len(rem["meshes"]) >= 1


# ---------------------------------------------------------------------------
# 4. Clash / Audit Annotation Extraction & Auto Default Mode
# ---------------------------------------------------------------------------


def test_annotations_and_issues_extraction() -> None:
    doc = json.loads((REPO_ROOT / "schema" / "examples" / "simple-box.ir.json").read_text(encoding="utf-8"))
    # Attach warn on column, fail with custom color on east wall
    for el in doc["elements"]:
        if el["sync_key"] == "struct/col/C1":
            el["annotations"] = [
                {
                    "filter": "bimpipe-agr",
                    "domain": "agr",
                    "status": "warn",
                    "message": "Missing RUS_MSSK code",
                    "metrics": {"missing": 1},
                }
            ]
        elif el["sync_key"] == "core/wall/east":
            el["annotations"] = [
                {
                    "filter": "bimpipe-clash",
                    "domain": "clash",
                    "status": "fail",
                    "message": "Hard clash with duct D1 (42 mm penetration)",
                    "color_rgb": [255, 40, 40],
                    "metrics": {"penetration_mm": 42.0},
                }
            ]

    scene = viewer_engine.ir_to_viewer_scene(doc)
    assert scene["has_annotations"] is True
    assert scene["default_mode"] == "annotations"
    assert scene["summary"]["issues"] == {"fail": 1, "warn": 1, "total": 2}
    assert len(scene["issues"]) == 2
    # Sorted fail first, then warn
    assert scene["issues"][0]["status"] == "fail"
    assert scene["issues"][0]["sync_key"] == "core/wall/east"
    assert scene["issues"][0]["color_rgb"] == [255, 40, 40]
    assert len(scene["issues"][0]["point_m"]) == 3
    assert scene["issues"][0]["metrics"]["penetration_mm"] == 42.0

    assert scene["issues"][1]["status"] == "warn"
    assert scene["issues"][1]["sync_key"] == "struct/col/C1"
    assert scene["issues"][1]["color_rgb"] == [245, 158, 11]


# ---------------------------------------------------------------------------
# 5. CLI HTML Export, Stdin Pipe, XSS Escaping, and JS Syntax Verification
# ---------------------------------------------------------------------------


def test_cli_html_export_and_xss_escaping(tmp_path: Path) -> None:
    mep_ir = REPO_ROOT / "examples" / "mep-routing.ir.json"
    out_html = tmp_path / "mep.html"
    proc = subprocess.run(
        [sys.executable, str(UI_DIR / "bimpipe_view.py"), str(mep_ir), "--out", str(out_html), "--no-browser"],
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=False,
    )
    assert proc.returncode == 0, proc.stderr
    meta = json.loads(proc.stdout.strip())
    assert meta["ok"] is True
    assert meta["mode"] == "html"
    assert out_html.is_file()

    html_text = out_html.read_text(encoding="utf-8")
    boot = _extract_bootstrap_json(html_text)
    assert boot["scene"]["viewer_schema_version"] == "0.1"
    assert len(boot["scene"]["elements"]) == meta["elements"]

    # Test stdin '-' pipe mode + XSS </script> injection safety + --compare diff mode
    raw_doc = json.loads(mep_ir.read_text(encoding="utf-8"))
    raw_doc["elements"][0]["name"] = "Level 1 </script><script>alert(1)</script>"
    stdin_html = tmp_path / "stdin_diff.html"
    proc2 = subprocess.run(
        [
            sys.executable,
            str(UI_DIR / "bimpipe_view.py"),
            "-",
            "--compare",
            str(mep_ir),
            "--out",
            str(stdin_html),
            "--title",
            "Diff <Test>",
            "--no-browser",
        ],
        input=json.dumps(raw_doc),
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=False,
    )
    assert proc2.returncode == 0, proc2.stderr
    meta2 = json.loads(proc2.stdout.strip())
    assert meta2["default_mode"] == "diff"

    xss_html = stdin_html.read_text(encoding="utf-8")
    assert "</script><script>alert(1)" not in xss_html
    assert "<\\/script><script>alert(1)<\\/script>" in xss_html
    assert "<title>Diff &lt;Test&gt;</title>" in xss_html

    # Verify JS syntax with node --check if node is installed
    node_exe = shutil.which("node")
    if node_exe:
        scripts = re.findall(
            r'<script(?:\s+type="module")?>(.*?)</script>',
            html_text,
            flags=re.DOTALL,
        )
        assert len(scripts) >= 1
        for idx, js_src in enumerate(scripts):
            js_file = tmp_path / f"script_{idx}.mjs"
            js_file.write_text(js_src, encoding="utf-8")
            chk = subprocess.run([node_exe, "--check", str(js_file)], capture_output=True, text=True)
            assert chk.returncode == 0, f"JS syntax error in script #{idx}: {chk.stderr}"


# ---------------------------------------------------------------------------
# 6. Read-Only HTTP Server, ETag/Watch Reload, and UNSAFE_BIND_HOST Guard
# ---------------------------------------------------------------------------


def test_unsafe_bind_host_rejected_without_allow_lan() -> None:
    mep_ir = REPO_ROOT / "examples" / "mep-routing.ir.json"
    proc = subprocess.run(
        [sys.executable, str(UI_DIR / "bimpipe_view.py"), str(mep_ir), "--host", "0.0.0.0", "--no-browser"],
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=False,
    )
    assert proc.returncode == 2
    err = json.loads(proc.stderr.strip())
    assert err["ok"] is False
    assert err["error"]["code"] == "UNSAFE_BIND_HOST"


def test_live_http_server_endpoints_watch_and_readonly(tmp_path: Path) -> None:
    src_file = tmp_path / "live.ir.json"
    doc = json.loads((REPO_ROOT / "examples" / "mep-routing.ir.json").read_text(encoding="utf-8"))
    src_file.write_text(json.dumps(doc), encoding="utf-8")

    store = bimpipe_view.ViewerSceneStore(
        doc,
        input_path=src_file,
        title="Live Test",
        watch=True,
    )
    server = ThreadingHTTPServer(("127.0.0.1", 0), bimpipe_view.make_viewer_handler(store, watch_poll_ms=500))
    port = server.server_address[1]
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()

    try:
        base = f"http://127.0.0.1:{port}"

        # GET /
        with urllib.request.urlopen(f"{base}/", timeout=5) as r:
            assert r.status == 200
            html_page = r.read().decode("utf-8")
            boot = _extract_bootstrap_json(html_page)
            assert boot["apiUrl"] == "/api/scene"
            assert boot["watchPollMs"] == 500

        # GET /api/health
        with urllib.request.urlopen(f"{base}/api/health", timeout=5) as r:
            health = json.loads(r.read().decode("utf-8"))
            assert health["ok"] is True
            assert health["viewer_schema_version"] == "0.1"
            assert health["elements"] == len(doc["elements"])

        # GET /api/scene + ETag
        with urllib.request.urlopen(f"{base}/api/scene", timeout=5) as r:
            etag1 = r.headers.get("ETag")
            assert etag1
            scene1 = json.loads(r.read().decode("utf-8"))
            assert len(scene1["elements"]) == len(doc["elements"])

        # Poll with matching query etag -> {"unchanged": true}
        with urllib.request.urlopen(f"{base}/api/scene?etag={urllib.parse.quote(etag1)}", timeout=5) as r:
            poll_res = json.loads(r.read().decode("utf-8"))
            assert poll_res["unchanged"] is True

        # Poll with If-None-Match -> 304 Not Modified
        req_304 = urllib.request.Request(f"{base}/api/scene", headers={"If-None-Match": etag1})
        with pytest.raises(urllib.error.HTTPError) as exc_304:
            urllib.request.urlopen(req_304, timeout=5)
        assert exc_304.value.code == 304

        # Mutate file on disk -> watch reloads and emits new ETag
        time.sleep(0.05)
        doc2 = copy.deepcopy(doc)
        doc2["elements"].append({
            "sync_key": "mep/pipe/added_watch",
            "kind": "pipe",
            "level": "Level 1",
            "curve": _line([0, 0, 2000], [2000, 0, 2000]),
            "diameter_mm": 65,
        })
        src_file.write_text(json.dumps(doc2), encoding="utf-8")

        with urllib.request.urlopen(f"{base}/api/scene", timeout=5) as r:
            etag2 = r.headers.get("ETag")
            scene2 = json.loads(r.read().decode("utf-8"))
            assert etag2 != etag1
            assert len(scene2["elements"]) == len(doc["elements"]) + 1

        # POST rejected (strictly read-only 405)
        req_post = urllib.request.Request(f"{base}/api/scene", data=b"{}", method="POST")
        with pytest.raises(urllib.error.HTTPError) as exc_405:
            urllib.request.urlopen(req_post, timeout=5)
        assert exc_405.value.code == 405
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=2)


# ---------------------------------------------------------------------------
# 7. Paired 3D Clash Model, Live Clash API & Clash Demo Scene
# ---------------------------------------------------------------------------


def test_ir_to_viewer_scene_with_clash_report_and_incremental_report() -> None:
    doc = json.loads((REPO_ROOT / "examples" / "mep-clash-demo.ir.json").read_text(encoding="utf-8"))

    # A. Standard ClashReport (mix of critical/hard fail + clearance warn)
    clash_report: dict[str, Any] = {
        "ok": False,
        "units": "mm",
        "summary": {
            "bodies_checked": 17,
            "broad_phase_pairs": 30,
            "total_clashes": 2,
            "clusters": 2,
            "excluded_joints": 9,
            "engine": "parry3d-f64 + rstar + rayon",
            "elapsed_ms": 2.34,
        },
        "clashes": [
            {
                "id": "C-0002",
                "cluster_id": "CL-002",
                "rule": "Clearance",
                "clash_type": "clearance",
                "severity": "minor",
                "penetration_mm": 0.0,
                "clearance_mm": 12.0,
                "required_clearance_mm": 50.0,
                "location_mm": [2000.0, 1400.0, 2750.0],
                "bbox_min_mm": [1800.0, 1200.0, 2600.0],
                "bbox_max_mm": [2200.0, 1600.0, 2900.0],
                "element_a": {"sync_key": "mep/L1/duct/supply_trunk_01", "kind": "duct"},
                "element_b": {"sync_key": "str/L2/beam/south_01", "kind": "beam"},
                "message": "Clearance violation (12.0 mm < 50.0 mm)",
            },
            {
                "id": "C-0001",
                "cluster_id": "CL-001",
                "rule": "Default All",
                "clash_type": "hard",
                "severity": "major",
                "penetration_mm": 108.5,
                "location_mm": [3000.0, 6000.0, 3350.0],
                "bbox_min_mm": [2900.0, 5850.0, 3250.0],
                "bbox_max_mm": [3100.0, 6150.0, 3450.0],
                "element_a": {"sync_key": "str/L2/beam/north_01", "kind": "beam"},
                "element_b": {"sync_key": "mep/L1/pipe/chw_pierce_beam", "kind": "pipe"},
                "message": "Hard clash (108.5 mm penetration) between beam and pipe.",
            },
        ],
    }

    scene = viewer_engine.ir_to_viewer_scene(doc, clash_report=clash_report)
    assert scene["default_mode"] == "annotations"
    assert scene["has_annotations"] is True
    assert scene["clash_status"] == {
        "checked": True,
        "total": 2,
        "errors": 1,
        "warnings": 1,
        "excluded_joints": 9,
        "elapsed_ms": 2.34,
        "engine": "parry3d-f64 + rstar + rayon",
    }

    # Sorted: fail first, then warn; sequential CL-001, CL-002 IDs
    assert len(scene["clashes"]) == 2
    c0, c1 = scene["clashes"]
    assert c0["id"] == "CL-001"
    assert c0["severity"] == "fail"
    assert c0["clash_type"] == "hard"
    assert c0["sync_key_a"] == "str/L2/beam/north_01"
    assert c0["sync_key_b"] == "mep/L1/pipe/chw_pierce_beam"
    assert c0["kind_a"] == "beam"
    assert c0["kind_b"] == "pipe"
    assert c0["penetration_mm"] == pytest.approx(108.5)
    assert c0["point_m"] == [3.0, 6.0, 3.35]
    assert c0["bbox_m"] == {"min": [2.9, 5.85, 3.25], "max": [3.1, 6.15, 3.45]}

    assert c1["id"] == "CL-002"
    assert c1["severity"] == "warn"
    assert c1["clash_type"] == "clearance"

    # Element annotations & colors enriched with #EA4335 / #F59E0B
    by_sk = {e["sync_key"]: e for e in scene["elements"]}
    assert by_sk["str/L2/beam/north_01"]["annotation_status"] == "fail"
    assert by_sk["str/L2/beam/north_01"]["annotation_color_rgb"] == [234, 67, 53]
    assert by_sk["mep/L1/pipe/chw_pierce_beam"]["annotation_status"] == "fail"
    assert by_sk["mep/L1/pipe/chw_pierce_beam"]["annotation_color_rgb"] == [234, 67, 53]
    assert by_sk["mep/L1/duct/supply_trunk_01"]["annotation_status"] == "warn"
    assert by_sk["mep/L1/duct/supply_trunk_01"]["annotation_color_rgb"] == [245, 158, 11]
    assert scene["summary"]["annotations_fail"] == 2
    assert scene["summary"]["annotations_warn"] == 2
    assert scene["summary"]["issues"]["fail"] == 2
    assert scene["summary"]["issues"]["warn"] == 2

    # B. IncrementalClashReport (errors[] + warnings[] shape)
    inc_report: dict[str, Any] = {
        "ok": False,
        "status": "error",
        "checked_new": 3,
        "base_bodies": 14,
        "excluded_joints": 4,
        "elapsed_ms": 0.85,
        "errors": [
            {
                "id": "C-0001",
                "cluster_id": "",
                "rule": "Default All",
                "clash_type": "hard",
                "severity": "critical",
                "penetration_mm": 306.45,
                "location_mm": [6000.0, 6000.0, 2400.0],
                "bbox_min_mm": [5800.0, 5800.0, 2250.0],
                "bbox_max_mm": [6200.0, 6200.0, 2550.0],
                "element_a": {"sync_key": "mep/L1/duct/exhaust_hit_col", "kind": "duct"},
                "element_b": {"sync_key": "str/L1/col/B2", "kind": "column"},
                "message": "Hard clash (306.5 mm penetration) between duct and column.",
            }
        ],
        "warnings": [
            {
                "id": "C-0002",
                "cluster_id": "",
                "rule": "Default All",
                "clash_type": "hard",
                "severity": "minor",
                "penetration_mm": 8.0,
                "location_mm": [3000.0, 3800.0, 3350.0],
                "bbox_min_mm": [2900.0, 3650.0, 3300.0],
                "bbox_max_mm": [3100.0, 3950.0, 3400.0],
                "element_a": {"sync_key": "mep/L1/cable_tray/power_cross_pipe", "kind": "cable_tray"},
                "element_b": {"sync_key": "mep/L1/pipe/chw_pierce_beam", "kind": "pipe"},
                "message": "Minor grazing clash (8.0 mm)",
            }
        ],
    }

    inc_scene = viewer_engine.ir_to_viewer_scene(doc, clash_report=inc_report)
    assert inc_scene["default_mode"] == "annotations"
    assert inc_scene["clash_status"]["checked"] is True
    assert inc_scene["clash_status"]["total"] == 2
    assert inc_scene["clash_status"]["errors"] == 1
    assert inc_scene["clash_status"]["warnings"] == 1
    assert inc_scene["clash_status"]["excluded_joints"] == 4
    assert inc_scene["clash_status"]["elapsed_ms"] == pytest.approx(0.85)
    assert "incremental" in inc_scene["clash_status"]["engine"].lower()
    assert inc_scene["clashes"][0]["point_m"] == [6.0, 6.0, 2.4]
    assert inc_scene["clashes"][0]["severity"] == "fail"
    assert inc_scene["clashes"][1]["severity"] == "warn"
    inc_by_sk = {e["sync_key"]: e for e in inc_scene["elements"]}
    assert inc_by_sk["str/L1/col/B2"]["annotation_color_rgb"] == [234, 67, 53]


def test_symmetric_preannotated_clash_dedup_and_bbox_intersection() -> None:
    doc = json.loads((REPO_ROOT / "examples" / "mep-clash-demo.ir.json").read_text(encoding="utf-8"))
    # Inject symmetric bimpipe-clash annotations on beam & pipe (as `bimpipe clash --filter` does)
    for el in doc["elements"]:
        if el["sync_key"] == "str/L2/beam/north_01":
            el["annotations"] = [
                {
                    "filter": "bimpipe-clash",
                    "domain": "clash",
                    "status": "fail",
                    "message": "Hard clash (108.0 mm) beam <-> pipe",
                    "metrics": {
                        "clash_kind": "hard",
                        "penetration_mm": 108.0,
                        "other_sync_key": "mep/L1/pipe/chw_pierce_beam",
                    },
                }
            ]
        elif el["sync_key"] == "mep/L1/pipe/chw_pierce_beam":
            el["annotations"] = [
                {
                    "filter": "bimpipe-clash",
                    "domain": "clash",
                    "status": "fail",
                    "message": "Hard clash (108.0 mm) pipe <-> beam",
                    "metrics": {
                        "clash_kind": "hard",
                        "penetration_mm": 108.0,
                        "other_sync_key": "str/L2/beam/north_01",
                    },
                }
            ]
    doc["diagnostics"] = [
        {
            "filter": "bimpipe-clash",
            "level": "error",
            "code": "CLASH_SUMMARY",
            "message": "Clash check found 1 clash(es): 1 error(s), 0 warning(s) (9 joints excluded).",
            "metrics": {"total": 1, "errors": 1, "warnings": 0, "excluded_joints": 9},
        }
    ]

    scene = viewer_engine.ir_to_viewer_scene(doc)
    assert scene["default_mode"] == "annotations"
    assert scene["clash_status"] == {
        "checked": True,
        "total": 1,
        "errors": 1,
        "warnings": 0,
        "excluded_joints": 9,
        "elapsed_ms": 0.0,
        "engine": "ir-annotations",
    }
    # Two symmetric element annotations MUST deduplicate into exactly ONE clash pair
    assert len(scene["clashes"]) == 1
    cl = scene["clashes"][0]
    assert cl["id"] == "CL-001"
    assert {cl["sync_key_a"], cl["sync_key_b"]} == {
        "str/L2/beam/north_01",
        "mep/L1/pipe/chw_pierce_beam",
    }
    # Intersection of beam (X 0..6, Y 5.85..6.15, Z 3.1..3.6) and pipe (X 2.9..3.1, Y 2.2..6.8, Z 3.25..3.45)
    # -> midpoint is [3.0, 6.0, 3.35]
    assert cl["point_m"] == pytest.approx([3.0, 6.0, 3.35], abs=0.01)
    assert cl["bbox_m"]["min"] == pytest.approx([2.9, 5.85, 3.25], abs=0.01)
    assert cl["bbox_m"]["max"] == pytest.approx([3.1, 6.15, 3.45], abs=0.01)


def _require_bimpipe_binary() -> Path:
    exe = viewer_engine.find_bimpipe_binary()
    if exe is None:
        if os.environ.get("BIMPIPE_REQUIRE_BIN") == "1":
            pytest.fail("BIMPIPE_REQUIRE_BIN=1 is set, but bimpipe CLI binary was not found")
        pytest.skip("bimpipe CLI binary not built in this environment (verified in Windows rust-cli job)")
    return exe


def test_mep_clash_demo_schema_valid() -> None:
    demo_path = REPO_ROOT / "examples" / "mep-clash-demo.ir.json"
    assert demo_path.is_file()
    demo_doc = json.loads(demo_path.read_text(encoding="utf-8"))

    # Validate against Draft 2020-12 schema/scene-ir.v0.2.json
    jsonschema = pytest.importorskip("jsonschema")
    schema_v02 = json.loads((REPO_ROOT / "schema" / "scene-ir.v0.2.json").read_text(encoding="utf-8"))
    validator = jsonschema.Draft202012Validator(schema_v02)
    errs = list(validator.iter_errors(demo_doc))
    assert errs == [], f"Schema errors in mep-clash-demo.ir.json: {errs}"


def test_http_api_clash_readonly_guard_and_missing_binary_error() -> None:
    demo_path = REPO_ROOT / "examples" / "mep-clash-demo.ir.json"
    doc = json.loads(demo_path.read_text(encoding="utf-8"))

    bad_store = bimpipe_view.ViewerSceneStore(
        doc,
        input_path=demo_path,
        title="Readonly & Missing Binary Guard Test",
        watch=False,
        bimpipe_bin=REPO_ROOT / "nonexistent_bimpipe_binary_xyz.exe",
    )
    server = ThreadingHTTPServer(("127.0.0.1", 0), bimpipe_view.make_viewer_handler(bad_store, watch_poll_ms=0))
    port = server.server_address[1]
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        base = f"http://127.0.0.1:{port}"
        with urllib.request.urlopen(f"{base}/", timeout=5) as r:
            boot = _extract_bootstrap_json(r.read().decode("utf-8"))
            assert boot["apiUrl"] == "/api/scene"
            assert boot["clashApiUrl"] == "/api/clash"

        with urllib.request.urlopen(f"{base}/api/scene", timeout=5) as r:
            scene0 = json.loads(r.read().decode("utf-8"))
            assert scene0["clash_status"]["checked"] is False
            assert scene0["clashes"] == []

        # POST /api/clash MUST return 405 READ_ONLY regardless of binary presence
        req_post = urllib.request.Request(f"{base}/api/clash", data=b"{}", method="POST")
        with pytest.raises(urllib.error.HTTPError) as exc_405:
            urllib.request.urlopen(req_post, timeout=5)
        assert exc_405.value.code == 405
        err_405 = json.loads(exc_405.value.read().decode("utf-8"))
        assert err_405["error"]["code"] == "READ_ONLY"

        # GET /api/clash with missing binary -> structured HTTP 500 CLASH_ERROR JSON
        with pytest.raises(urllib.error.HTTPError) as exc_500:
            urllib.request.urlopen(f"{base}/api/clash", timeout=5)
        assert exc_500.value.code == 500
        err_500 = json.loads(exc_500.value.read().decode("utf-8"))
        assert err_500["ok"] is False
        assert err_500["error"]["code"] == "CLASH_ERROR"
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=2)


def test_mep_clash_demo_schema_and_real_clash_engine() -> None:
    exe = _require_bimpipe_binary()
    demo_path = REPO_ROOT / "examples" / "mep-clash-demo.ir.json"
    assert demo_path.is_file()
    demo_doc = json.loads(demo_path.read_text(encoding="utf-8"))

    # Verify real bimpipe clash subprocess detects >= 3 hard clashes and >= 1 excluded joint
    report = viewer_engine.run_clash_subprocess(demo_doc, bimpipe_bin=exe)
    assert report["summary"]["total_clashes"] >= 3
    assert report["summary"]["excluded_joints"] >= 1
    hard_clashes = [c for c in report["clashes"] if c["clash_type"] == "hard"]
    assert len(hard_clashes) >= 3

    pair_sets = [
        frozenset((c["element_a"]["sync_key"], c["element_b"]["sync_key"]))
        for c in hard_clashes
    ]
    assert frozenset(("mep/L1/pipe/chw_pierce_beam", "str/L2/beam/north_01")) in pair_sets
    assert frozenset(("mep/L1/duct/exhaust_hit_col", "str/L1/col/B2")) in pair_sets
    assert frozenset(("mep/L1/cable_tray/power_cross_pipe", "mep/L1/pipe/chw_pierce_beam")) in pair_sets


def test_cli_clash_flag_standalone_html_export(tmp_path: Path) -> None:
    _require_bimpipe_binary()
    demo_ir = REPO_ROOT / "examples" / "mep-clash-demo.ir.json"
    out_html = tmp_path / "clash_demo.html"

    proc = subprocess.run(
        [
            sys.executable,
            str(UI_DIR / "bimpipe_view.py"),
            str(demo_ir),
            "--clash",
            "--out",
            str(out_html),
            "--no-browser",
        ],
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=False,
    )
    assert proc.returncode == 0, proc.stderr
    meta = json.loads(proc.stdout.strip())
    assert meta["ok"] is True
    assert meta["mode"] == "html"
    assert meta["clashes"] >= 3
    assert meta["clash_errors"] >= 3
    assert meta["default_mode"] == "annotations"

    html_text = out_html.read_text(encoding="utf-8")
    boot = _extract_bootstrap_json(html_text)
    scene = boot["scene"]
    assert scene["clash_status"]["checked"] is True
    assert scene["clash_status"]["errors"] >= 3
    assert scene["clash_status"]["excluded_joints"] >= 1
    assert len(scene["clashes"]) >= 3
    assert scene["default_mode"] == "annotations"


def test_live_http_api_clash_endpoint_and_readonly_guard() -> None:
    _require_bimpipe_binary()
    demo_path = REPO_ROOT / "examples" / "mep-clash-demo.ir.json"
    doc = json.loads(demo_path.read_text(encoding="utf-8"))

    store = bimpipe_view.ViewerSceneStore(
        doc,
        input_path=demo_path,
        title="Live Clash Test",
        watch=False,
    )
    server = ThreadingHTTPServer(("127.0.0.1", 0), bimpipe_view.make_viewer_handler(store, watch_poll_ms=0))
    port = server.server_address[1]
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()

    try:
        base = f"http://127.0.0.1:{port}"

        # GET / advertises clashApiUrl="/api/clash"
        with urllib.request.urlopen(f"{base}/", timeout=5) as r:
            boot = _extract_bootstrap_json(r.read().decode("utf-8"))
            assert boot["apiUrl"] == "/api/scene"
            assert boot["clashApiUrl"] == "/api/clash"

        # Initial GET /api/scene has unchecked clash_status
        with urllib.request.urlopen(f"{base}/api/scene", timeout=5) as r:
            etag0 = r.headers.get("ETag")
            scene0 = json.loads(r.read().decode("utf-8"))
            assert scene0["clash_status"]["checked"] is False
            assert scene0["clashes"] == []

        # GET /api/clash runs live clash in memory and bumps ETag
        with urllib.request.urlopen(f"{base}/api/clash", timeout=15) as r:
            assert r.status == 200
            etag1 = r.headers.get("ETag")
            scene1 = json.loads(r.read().decode("utf-8"))
            assert etag1 and etag1 != etag0
            assert scene1["clash_status"]["checked"] is True
            assert scene1["clash_status"]["errors"] >= 3
            assert scene1["clash_status"]["excluded_joints"] >= 1
            assert len(scene1["clashes"]) >= 3

        # Subsequent GET /api/scene serves the cached clash-enriched payload
        with urllib.request.urlopen(f"{base}/api/scene", timeout=5) as r:
            assert r.headers.get("ETag") == etag1
            scene_cached = json.loads(r.read().decode("utf-8"))
            assert len(scene_cached["clashes"]) == len(scene1["clashes"])

        # GET /api/clash?no_joint_exclusions=1 disables joint exclusions
        with urllib.request.urlopen(f"{base}/api/clash?no_joint_exclusions=1", timeout=15) as r:
            scene_noj = json.loads(r.read().decode("utf-8"))
            assert scene_noj["clash_status"]["excluded_joints"] == 0
            assert scene_noj["clash_status"]["total"] > scene1["clash_status"]["total"]

        # GET /api/clash?reset=1 clears cached clash overlay
        with urllib.request.urlopen(f"{base}/api/clash?reset=1", timeout=5) as r:
            scene_reset = json.loads(r.read().decode("utf-8"))
            assert scene_reset["clash_status"]["checked"] is False
            assert scene_reset["clashes"] == []

        # POST /api/clash MUST still return 405 READ_ONLY
        req_post = urllib.request.Request(f"{base}/api/clash", data=b"{}", method="POST")
        with pytest.raises(urllib.error.HTTPError) as exc_405:
            urllib.request.urlopen(req_post, timeout=5)
        assert exc_405.value.code == 405
        err_body = json.loads(exc_405.value.read().decode("utf-8"))
        assert err_body["error"]["code"] == "READ_ONLY"
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=2)


def test_incremental_base_clash_and_missing_binary_error_handling() -> None:
    _require_bimpipe_binary()
    demo_doc = json.loads((REPO_ROOT / "examples" / "mep-clash-demo.ir.json").read_text(encoding="utf-8"))
    # Split demo into frozen structural/arch base vs new MEP candidate elements
    base_doc = copy.deepcopy(demo_doc)
    base_doc["elements"] = [
        el for el in demo_doc["elements"]
        if el["kind"] in ("level", "column", "beam", "wall", "floor")
    ]
    cand_doc = copy.deepcopy(demo_doc)
    cand_doc["elements"] = [
        el for el in demo_doc["elements"]
        if el["kind"] in ("level", "pipe", "duct", "cable_tray", "mep_equipment")
    ]

    inc_report = viewer_engine.run_clash_subprocess(cand_doc, base_doc=base_doc)
    assert "errors" in inc_report and "warnings" in inc_report
    assert len(inc_report["errors"]) >= 3

    scene = viewer_engine.ir_to_viewer_scene(cand_doc, clash_report=inc_report)
    assert scene["clash_status"]["checked"] is True
    assert scene["clash_status"]["errors"] >= 3
    assert "incremental" in scene["clash_status"]["engine"].lower()

    # Missing bimpipe executable -> HTTP 500 CLASH_ERROR JSON on GET /api/clash
    bad_store = bimpipe_view.ViewerSceneStore(
        cand_doc,
        base_doc=base_doc,
        bimpipe_bin=REPO_ROOT / "nonexistent_bimpipe_binary_xyz.exe",
    )
    server = ThreadingHTTPServer(("127.0.0.1", 0), bimpipe_view.make_viewer_handler(bad_store))
    port = server.server_address[1]
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        with pytest.raises(urllib.error.HTTPError) as exc_500:
            urllib.request.urlopen(f"http://127.0.0.1:{port}/api/clash", timeout=5)
        assert exc_500.value.code == 500
        err_payload = json.loads(exc_500.value.read().decode("utf-8"))
        assert err_payload["ok"] is False
        assert err_payload["error"]["code"] == "CLASH_ERROR"
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=2)


def test_roof_extrudes_up_and_floor_extrudes_down_parity() -> None:
    """ARC-56: Roofs extrude UP [z, z+thick] and floors DOWN [z-thick, z] across viewer_engine & bimpipe_py."""
    doc = {
        "schema_version": "0.2",
        "units": "mm",
        "elements": [
            {"kind": "level", "sync_key": "lvl/GL", "name": "GL", "elevation": 0.0},
            {"kind": "level", "sync_key": "lvl/L2", "name": "L2", "elevation": 3000.0},
            {
                "kind": "floor",
                "sync_key": "slab/L2",
                "level": "L2",
                "offset": 200.0,
                "thickness_mm": 160.0,
                "boundary": _rect_loop(0, 0, 2000, 2000, 0),
            },
            {
                "kind": "roof",
                "sync_key": "roof/top",
                "level": "GL",
                "offset": 6000.0,
                "thickness_mm": 160.0,
                "boundary": _rect_loop(0, 0, 2000, 2000, 0),
            },
        ],
    }
    scene = viewer_engine.ir_to_viewer_scene(doc)
    by_sk = {e["sync_key"]: e for e in scene["elements"]}
    # Floor at L2 (3.0m) + offset (0.2m) = 3.2m -> extrudes DOWN [3.04, 3.20]
    assert by_sk["slab/L2"]["bbox_m"]["min"][2] == pytest.approx(3.04, abs=1e-4)
    assert by_sk["slab/L2"]["bbox_m"]["max"][2] == pytest.approx(3.20, abs=1e-4)
    # Roof at GL (0.0m) + offset (6.0m) = 6.0m -> extrudes UP [6.00, 6.16]
    assert by_sk["roof/top"]["bbox_m"]["min"][2] == pytest.approx(6.00, abs=1e-4)
    assert by_sk["roof/top"]["bbox_m"]["max"][2] == pytest.approx(6.16, abs=1e-4)


def test_slender_40x40_column_and_wall_base_offset_parity() -> None:
    """ARC-57 & ARC-58: 40x40mm steel mullions and wall curve.z+base_offset stay clash-free in Rust."""
    _require_bimpipe_binary()
    doc = {
        "schema_version": "0.2",
        "units": "mm",
        "elements": [
            {"kind": "level", "sync_key": "lvl/GL", "name": "GL", "elevation": 0.0},
            {
                "kind": "wall",
                "sync_key": "wall/upper",
                "level": "GL",
                "base_offset": 2400.0,
                "height": 2600.0,
                "thickness_mm": 60.0,
                "curve": _line([0, 0, 2400], [3000, 0, 2400]),
            },
            {
                "kind": "column",
                "sync_key": "col/mullion_40",
                "level": "GL",
                "base_point": [1000, 100, 0],
                "height": 2350.0,
                "width_mm": 40.0,
                "depth_mm": 40.0,
                "type_name": "Steel Mullion 40x40",
            },
        ],
    }
    report = viewer_engine.run_clash_subprocess(doc)
    assert report["summary"]["total_clashes"] == 0


def test_screenshot_cli_args_size_validation_and_missing_browser(tmp_path: Path) -> None:
    """ARC-59: Validate --size parser, URL query hooks in template, and BROWSER_NOT_FOUND error."""
    assert bimpipe_view.parse_screenshot_size("1440x900") == (1440, 900)
    assert bimpipe_view.parse_screenshot_size("1920×1080") == (1920, 1080)
    with pytest.raises(ValueError):
        bimpipe_view.parse_screenshot_size("bad")
    with pytest.raises(ValueError):
        bimpipe_view.parse_screenshot_size("100x100")

    html_doc = viewer_engine.render_viewer_html(scene_payload=None, api_url="/api/scene")
    assert "bimpipe-hide-ui" in html_doc
    assert "INITIAL_VIEW" in html_doc
    assert "INITIAL_ORTHO" in html_doc

    demo_ir = REPO_ROOT / "examples" / "mep-clash-demo.ir.json"
    out_png = tmp_path / "shot.png"
    proc = subprocess.run(
        [
            sys.executable,
            str(UI_DIR / "bimpipe_view.py"),
            str(demo_ir),
            "--screenshot",
            str(out_png),
            "--view",
            "top",
            "--ortho",
            "--hide-ui",
            "--browser-bin",
            str(tmp_path / "nonexistent_browser_xyz.exe"),
        ],
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=False,
    )
    assert proc.returncode == 1
    err = json.loads(proc.stderr.strip())
    assert err["ok"] is False
    assert err["error"]["code"] == "BROWSER_NOT_FOUND"


def test_arc60_flat_face_normals_and_shadow_pbr_template() -> None:
    """ARC-60: Prisms, boxes, slabs & cylinder caps split sharp 90-degree edges so normals never bleed."""
    doc: dict[str, Any] = {
        "schema_version": "0.2",
        "units": "mm",
        "elements": [
            {"kind": "level", "sync_key": "lvl/0", "name": "L0", "elevation": 0.0},
            {
                "kind": "wall",
                "sync_key": "wall/W1",
                "level": "L0",
                "height": 3000.0,
                "thickness_mm": 200.0,
                "curve": _line([0, 0, 0], [4000, 0, 0]),
            },
            {
                "kind": "column",
                "sync_key": "col/C1",
                "level": "L0",
                "height": 3000.0,
                "width_mm": 300.0,
                "depth_mm": 300.0,
                "base_point": [1000, 1000, 0],
            },
            {
                "kind": "pipe",
                "sync_key": "pipe/P1",
                "level": "L0",
                "curve": _line([0, 2000, 2000], [3000, 2000, 2000]),
                "diameter_mm": 100.0,
            },
        ],
    }
    scene = viewer_engine.ir_to_viewer_scene(doc)
    by_key = {e["sync_key"]: e for e in scene["elements"]}

    # Rectangular prism (wall) & oriented box (column): 6 flat faces * 4 vertices = 24 vertices, 12 tris
    for sk in ("wall/W1", "col/C1"):
        mesh = by_key[sk]["meshes"][0]
        _assert_valid_mesh(mesh)
        assert len(mesh["vertices"]) // 3 == 24
        assert len(mesh["indices"]) // 3 == 12

    # Cylinder (pipe, 12 segments): 24 side ring verts + 2 cap centers + 24 cap ring verts = 50 vertices
    pipe_mesh = by_key["pipe/P1"]["meshes"][0]
    _assert_valid_mesh(pipe_mesh)
    assert len(pipe_mesh["vertices"]) // 3 == 50

    html_doc = viewer_engine.render_viewer_html(scene_payload=None, api_url="/api/scene")
    assert "buildCreaseGeometry" in html_doc
    assert "resolvePbrProps" in html_doc
    assert "PCFSoftShadowMap" in html_doc
    assert "_fitLightingToBBox" in html_doc
    assert "parseBpv1Buffer" in html_doc
    # ARC-63: Hierarchy Tree, Context Menu, Parametric Lenses & 3D Magnetic-Snap Measurements
    assert "model-tree-wrap" in html_doc
    assert "ctx-menu" in html_doc
    assert "lens-popover" in html_doc
    assert "measure-svg" in html_doc
    assert "renderHierarchyTree" in html_doc
    assert "openContextMenu" in html_doc
    assert "renderMeasurementsOverlay" in html_doc
    assert "rebuildLensMap" in html_doc


def test_arc61_binary_scene_endpoint_and_graceful_missing_binary() -> None:
    """ARC-61: /api/scene.bin streams zero-copy BPV1 (Z-up & ?yup=1) with ETag caching, or 501 without binary."""
    doc: dict[str, Any] = {
        "schema_version": "0.2",
        "units": "mm",
        "elements": [
            {"kind": "level", "sync_key": "lvl/0", "name": "L0", "elevation": 0.0},
            {
                "kind": "wall",
                "sync_key": "wall/W1",
                "level": "L0",
                "height": 3000.0,
                "thickness_mm": 200.0,
                "curve": _line([0, 0, 0], [4000, 0, 0]),
            },
        ],
    }

    # 1. Missing binary path -> clean 501 JSON error
    store_no_bin = bimpipe_view.ViewerSceneStore(doc, bimpipe_bin="__nonexistent_bimpipe_bin__")
    srv_no_bin = ThreadingHTTPServer(("127.0.0.1", 0), bimpipe_view.make_viewer_handler(store_no_bin))
    th_no_bin = threading.Thread(target=srv_no_bin.serve_forever, daemon=True)
    th_no_bin.start()
    try:
        port = srv_no_bin.server_address[1]
        with pytest.raises(urllib.error.HTTPError) as exc_info:
            urllib.request.urlopen(f"http://127.0.0.1:{port}/api/scene.bin", timeout=5)
        assert exc_info.value.code == 501
        err_body = json.loads(exc_info.value.read().decode("utf-8"))
        assert err_body["error"]["code"] == "BIMPIPE_BINARY_NOT_FOUND"
    finally:
        srv_no_bin.shutdown()
        srv_no_bin.server_close()
        th_no_bin.join(timeout=3)

    # 2. Live Rust binary test (skip gracefully on CI environments without Rust binary)
    if viewer_engine.find_bimpipe_binary() is None:
        pytest.skip("bimpipe Rust binary not built in this environment")

    store = bimpipe_view.ViewerSceneStore(doc)
    srv = ThreadingHTTPServer(("127.0.0.1", 0), bimpipe_view.make_viewer_handler(store))
    th = threading.Thread(target=srv.serve_forever, daemon=True)
    th.start()
    try:
        port = srv.server_address[1]
        with urllib.request.urlopen(f"http://127.0.0.1:{port}/api/scene.bin", timeout=10) as resp:
            assert resp.status == 200
            assert resp.headers.get("X-Bimpipe-Format") == "BPV1"
            assert resp.headers.get("X-Bimpipe-Up") == "z"
            etag = resp.headers.get("ETag")
            data_z = resp.read()
        assert data_z[:4] == b"BPV1"
        assert len(data_z) > 104

        # Y-up variant for @ifc-lite/renderer/core
        with urllib.request.urlopen(f"http://127.0.0.1:{port}/api/scene.bin?yup=1", timeout=10) as resp:
            assert resp.status == 200
            assert resp.headers.get("X-Bimpipe-Up") == "y"
            data_y = resp.read()
        assert data_y[:4] == b"BPV1"
        flags_y = int.from_bytes(data_y[8:12], "little")
        assert (flags_y & 4) != 0

        # Conditional GET ETag -> 304 Not Modified
        req = urllib.request.Request(
            f"http://127.0.0.1:{port}/api/scene.bin",
            headers={"If-None-Match": etag or ""},
        )
        with pytest.raises(urllib.error.HTTPError) as exc304:
            urllib.request.urlopen(req, timeout=5)
        assert exc304.value.code == 304

        # ARC-62: WebGPU bundle endpoint + bootstrap wiring
        with urllib.request.urlopen(f"http://127.0.0.1:{port}/", timeout=5) as resp_html:
            boot = _extract_bootstrap_json(resp_html.read().decode("utf-8"))
        assert boot["binApiUrl"] == "/api/scene.bin"
        if bimpipe_view._WEBGPU_BUNDLE_PATH.is_file():
            assert boot["webgpuAssetUrl"] == "/assets/bimpipe-webgpu.js"
            with urllib.request.urlopen(f"http://127.0.0.1:{port}/assets/bimpipe-webgpu.js", timeout=5) as resp_js:
                assert resp_js.status == 200
                assert "javascript" in (resp_js.headers.get("Content-Type") or "")
                assert len(resp_js.read()) > 10000
    finally:
        srv.shutdown()
        srv.server_close()
        th.join(timeout=3)
