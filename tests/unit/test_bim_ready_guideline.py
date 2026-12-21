"""Unit tests for the M7.1 BIM-ready CAD guideline and bimmux-audit --profile bim-ready."""

from __future__ import annotations

import copy
import json
import subprocess
from pathlib import Path
from typing import Any, Callable

from bimmux_py import box_mesh

BIM_READY_RULE_CODES = {
    "LARGE_COORDINATES",
    "NON_DETERMINISTIC_KEY",
    "SHORT_SEGMENT",
    "MISSING_LEVEL_DECLARATION",
    "DIRECT_SHAPE_OVERUSE",
    "UNHOSTED_INSERT",
    "MISSING_TYPE_NAME",
}


def _run_audit_cli(
    bimmux_bin: Path,
    args: list[str],
    stdin_doc: dict[str, Any] | None = None,
) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [str(bimmux_bin), "audit", *args],
        input=json.dumps(stdin_doc, ensure_ascii=False) if stdin_doc is not None else None,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=60,
    )


def _audit_scene(
    bimmux_bin: Path,
    doc: dict[str, Any],
    profile: str = "standard",
) -> dict[str, Any]:
    proc = _run_audit_cli(bimmux_bin, ["-", "--profile", profile, "--report-only"], stdin_doc=doc)
    assert proc.returncode == 0, f"bimmux audit failed ({proc.returncode}): {proc.stderr}"
    return json.loads(proc.stdout)


def _defects_by_code(report: dict[str, Any], code: str) -> list[dict[str, Any]]:
    return [d for d in report["defects"] if d["code"] == code]


# ---------------------------------------------------------------------------
# 1. Clean BIM-ready scenes (mm & m) pass with 0 fails and 0 warns
# ---------------------------------------------------------------------------


def test_clean_bim_ready_scene_passes(
    clean_box_ir: dict[str, Any],
    repo_root: Path,
    bimmux_bin: Path,
    validate_ir: Callable[[dict[str, Any]], None],
) -> None:
    # Add a properly hosted door, unhosted furniture, and a sculptural generic DirectShape.
    doc = copy.deepcopy(clean_box_ir)
    doc["elements"].extend(
        [
            {
                "sync_key": "arch/L1/door/D01",
                "kind": "family_instance",
                "family_name": "M_Single-Flush",
                "type_name": "0915 x 2134mm",
                "level": "L01",
                "host_sync_key": "wall/south",
                "location": [6000, 0, 0],
                "rotation_deg": 0,
            },
            {
                "sync_key": "arch/L1/furn/desk_01",
                "kind": "family_instance",
                "family_name": "Office_Desk",
                "type_name": "1600x800mm",
                "level": "L01",
                "location": [3000, 3000, 0],
                "rotation_deg": 90,
            },
            {
                "sync_key": "arch/L1/furn/outdoor_bench_01",
                "kind": "family_instance",
                "family_name": "Outdoor_Bench",
                "type_name": "Wood_1800",
                "level": "L01",
                "location": [2000, -1500, 0],
                "rotation_deg": 0,
            },
            {
                "sync_key": "arch/L1/sculpture/canopy",
                "kind": "direct_shape",
                "category": "OST_GenericModel",
                "mesh": box_mesh(origin=(1000, 1000, 0), size=(1500, 1500, 1200)),
            },
        ]
    )
    validate_ir(doc)

    report = _audit_scene(bimmux_bin, doc, profile="bim-ready")
    assert report["ok"] is True
    assert report["profile"] == "bim-ready"
    assert report["summary"]["profile"] == "bim-ready"
    assert report["summary"]["fail"] == 0
    assert report["summary"]["warn"] == 0
    assert report["defects"] == []

    # Repository example simple-box.ir.json also passes bim-ready cleanly.
    example_doc = json.loads((repo_root / "schema" / "examples" / "simple-box.ir.json").read_text(encoding="utf-8"))
    example_rep = _audit_scene(bimmux_bin, example_doc, profile="bim-ready")
    assert example_rep["ok"] is True
    assert example_rep["summary"]["fail"] == 0
    assert example_rep["summary"]["warn"] == 0


def test_clean_bim_ready_scene_in_meters_passes(
    bimmux_bin: Path,
    validate_ir: Callable[[dict[str, Any]], None],
) -> None:
    doc = {
        "schema_version": "0.1",
        "units": "m",
        "elements": [
            {"sync_key": "level/L01", "kind": "level", "name": "L01", "elevation": 0.0},
            {"sync_key": "level/L02", "kind": "level", "name": "L02", "elevation": 3.6},
            {
                "sync_key": "arch/L1/wall/south",
                "kind": "wall",
                "level": "L01",
                "top_level": "L02",
                "type_name": "Generic - 200mm",
                "curve": {"type": "line", "start": [0.0, 0.0, 0.0], "end": [10.0, 0.0, 0.0]},
            },
        ],
    }
    validate_ir(doc)
    report = _audit_scene(bimmux_bin, doc, profile="bim-ready")
    assert report["ok"] is True
    assert report["summary"]["fail"] == 0
    assert report["summary"]["warn"] == 0


# ---------------------------------------------------------------------------
# 2. Individual bim-ready rule checks (all 7 rules)
# ---------------------------------------------------------------------------


def test_rule_large_coordinates_mm_and_m(clean_box_ir: dict[str, Any], bimmux_bin: Path) -> None:
    doc = copy.deepcopy(clean_box_ir)
    # Move wall/south start to 600 m (600,000 mm) from origin -> fail
    wall_idx = next(i for i, el in enumerate(doc["elements"]) if el["sync_key"] == "wall/south")
    doc["elements"][wall_idx]["curve"]["start"] = [600000, 0, 0]
    doc["elements"][wall_idx]["curve"]["end"] = [612000, 0, 0]
    # Add a DirectShape mesh at 500 m exact (allowed) and one at 505 m (fail)
    doc["elements"].append(
        {
            "sync_key": "arch/L1/sculpture/at_limit",
            "kind": "direct_shape",
            "category": "OST_GenericModel",
            "mesh": {
                "vertices": [[499000, 0, 0], [500000, 0, 0], [499500, 500, 0]],
                "faces": [[0, 1, 2]],
            },
        }
    )
    doc["elements"].append(
        {
            "sync_key": "arch/L1/sculpture/far_away",
            "kind": "direct_shape",
            "category": "OST_GenericModel",
            "mesh": box_mesh(origin=(505000, 0, 0), size=(1000, 1000, 1000)),
        }
    )
    far_idx = len(doc["elements"]) - 1

    report = _audit_scene(bimmux_bin, doc, profile="bim-ready")
    assert report["ok"] is False
    hits = _defects_by_code(report, "LARGE_COORDINATES")
    by_key = {d["sync_key"]: d for d in hits}

    assert "wall/south" in by_key
    assert by_key["wall/south"]["status"] == "fail"
    assert by_key["wall/south"]["path"] == f"$.elements[{wall_idx}].curve.end"
    assert by_key["wall/south"]["metrics"]["distance_m"] == 612.0
    assert by_key["wall/south"]["hint"]

    assert "arch/L1/sculpture/far_away" in by_key
    assert by_key["arch/L1/sculpture/far_away"]["status"] == "fail"
    assert by_key["arch/L1/sculpture/far_away"]["path"].startswith(f"$.elements[{far_idx}].mesh.vertices[")
    assert by_key["arch/L1/sculpture/far_away"]["hint"]

    assert "arch/L1/sculpture/at_limit" not in by_key

    # Verify bbox coordinates > 500m also trigger LARGE_COORDINATES
    bbox_doc = {
        "schema_version": "0.1",
        "units": "m",
        "elements": [
            {"sync_key": "level/L01", "kind": "level", "name": "L01", "elevation": 0.0},
            {
                "sync_key": "arch/L1/proxy/far_bbox",
                "kind": "direct_shape",
                "category": "OST_GenericModel",
                "geometry_ref": {"format": "3dm", "path": "far.3dm"},
                "bbox": {"min": [0.0, 0.0, 0.0], "max": [550.0, 10.0, 3.0]},
            },
        ],
    }
    bbox_rep = _audit_scene(bimmux_bin, bbox_doc, profile="bim-ready")
    bbox_hits = _defects_by_code(bbox_rep, "LARGE_COORDINATES")
    assert len(bbox_hits) == 1
    assert bbox_hits[0]["status"] == "fail"
    assert bbox_hits[0]["path"] == "$.elements[1].bbox.max"

    # Also verify units="m" (> 500.0 m)
    m_doc = {
        "schema_version": "0.1",
        "units": "m",
        "elements": [
            {"sync_key": "level/L01", "kind": "level", "name": "L01", "elevation": 0.0},
            {
                "sync_key": "arch/L1/furn/far_desk",
                "kind": "family_instance",
                "family_name": "Desk",
                "type_name": "Standard",
                "level": "L01",
                "location": [400.0, 400.0, 0.0],  # sqrt(400^2 + 400^2) = 565.69 m > 500 m
            },
        ],
    }
    m_rep = _audit_scene(bimmux_bin, m_doc, profile="bim-ready")
    m_hits = _defects_by_code(m_rep, "LARGE_COORDINATES")
    assert len(m_hits) == 1
    assert m_hits[0]["status"] == "fail"
    assert m_hits[0]["path"] == "$.elements[1].location"
    assert m_hits[0]["metrics"]["xy_distance_m"] > 500.0


def test_rule_non_deterministic_key(clean_box_ir: dict[str, Any], bimmux_bin: Path) -> None:
    doc = copy.deepcopy(clean_box_ir)
    bad_keys = [
        "550e8400-e29b-41d4-a716-446655440000",
        "wall/0123456789abcdef0123456789abcdef",
        "obj_1",
        "mesh_0",
        "Box.001",
        "blender:Scene/Cube.002",
        "Unnamed1",
    ]
    base_len = len(doc["elements"])
    for k_idx, bad_key in enumerate(bad_keys):
        doc["elements"].append(
            {
                "sync_key": bad_key,
                "kind": "family_instance",
                "family_name": "Office_Chair",
                "type_name": "Task_Chair",
                "level": "L01",
                "location": [1000 + k_idx * 500, 2000, 0],
            }
        )

    report = _audit_scene(bimmux_bin, doc, profile="bim-ready")
    hits = _defects_by_code(report, "NON_DETERMINISTIC_KEY")
    assert len(hits) == len(bad_keys)
    for k_idx, bad_key in enumerate(bad_keys):
        match = next(d for d in hits if d["sync_key"] == bad_key)
        assert match["status"] == "warn"
        assert match["path"] == f"$.elements[{base_len + k_idx}].sync_key"
        assert match["hint"]


def test_rule_short_segment_across_geometries(clean_box_ir: dict[str, Any], bimmux_bin: Path) -> None:
    doc = copy.deepcopy(clean_box_ir)
    # 1. Tiny 3mm wall segment + exact 5mm wall segment (must NOT trigger)
    doc["elements"].append(
        {
            "sync_key": "arch/L1/wall/micro",
            "kind": "wall",
            "level": "L01",
            "top_level": "L02",
            "type_name": "Generic - 200mm",
            "curve": {"type": "line", "start": [2000, 2000, 0], "end": [2003, 2000, 0]},
        }
    )
    micro_wall_idx = len(doc["elements"]) - 1

    # 2. Boundary with a 2mm sliver edge on slab/L02 at boundary[2] AND 3mm sliver in openings[0][1]
    slab_idx = next(i for i, el in enumerate(doc["elements"]) if el["sync_key"] == "slab/L02")
    doc["elements"][slab_idx]["boundary"] = [
        {"type": "line", "start": [0, 0, 3600], "end": [12000, 0, 3600]},
        {"type": "line", "start": [12000, 0, 3600], "end": [12000, 8000, 3600]},
        {"type": "line", "start": [12000, 8000, 3600], "end": [11998, 8000, 3600]},  # 2mm sliver!
        {"type": "line", "start": [11998, 8000, 3600], "end": [0, 8000, 3600]},
        {"type": "line", "start": [0, 8000, 3600], "end": [0, 0, 3600]},
    ]
    doc["elements"][slab_idx]["openings"] = [
        [
            {"type": "line", "start": [4500, 2500, 3600], "end": [4500, 5500, 3600]},
            {"type": "line", "start": [4500, 5500, 3600], "end": [4503, 5500, 3600]},  # 3mm opening sliver!
            {"type": "line", "start": [4503, 5500, 3600], "end": [7500, 5500, 3600]},
            {"type": "line", "start": [7500, 5500, 3600], "end": [7500, 2500, 3600]},
            {"type": "line", "start": [7500, 2500, 3600], "end": [4500, 2500, 3600]},
        ]
    ]

    # 3. Degenerate column axis (3mm tall)
    doc["elements"].append(
        {
            "sync_key": "str/L1/col/micro",
            "kind": "column",
            "level": "L01",
            "base_point": [9000, 4000, 0],
            "top_point": [9000, 4000, 3],
            "family_name": "Concrete-Rectangular-Column",
            "type_name": "400 x 400mm",
        }
    )
    micro_col_idx = len(doc["elements"]) - 1

    # 4. Tiny 3mm arc grid
    doc["elements"].append(
        {
            "sync_key": "grid/micro_arc",
            "kind": "grid",
            "curve": {"type": "arc", "start": [0, 0, 0], "mid": [1, 1, 0], "end": [2, 0, 0]},
        }
    )
    micro_grid_idx = len(doc["elements"]) - 1

    # 5. Wall with vertical profile containing a 4mm edge
    doc["elements"].append(
        {
            "sync_key": "arch/L1/wall/profile_sliver",
            "kind": "wall",
            "level": "L01",
            "type_name": "Generic - 200mm",
            "profile": [
                {"type": "line", "start": [0, 2000, 0], "end": [4000, 2000, 0]},
                {"type": "line", "start": [4000, 2000, 0], "end": [4000, 2000, 3600]},
                {"type": "line", "start": [4000, 2000, 3600], "end": [3996, 2000, 3600]},  # 4mm!
                {"type": "line", "start": [3996, 2000, 3600], "end": [0, 2000, 3600]},
                {"type": "line", "start": [0, 2000, 3600], "end": [0, 2000, 0]},
            ],
        }
    )
    prof_idx = len(doc["elements"]) - 1

    # 6. Exact 5.0 mm beam at x=10000mm (IEEE-754 boundary check: must NOT trigger SHORT_SEGMENT)
    doc["elements"].append(
        {
            "sync_key": "str/L2/beam/exact_5mm",
            "kind": "beam",
            "level": "L02",
            "family_name": "Steel-Wide-Flange",
            "type_name": "IPE300",
            "curve": {"type": "line", "start": [10000, 0, 3600], "end": [10005, 0, 3600]},
        }
    )

    # 7. Raw vertex polygon with a 2mm closing edge and polyline with a 1mm segment
    doc["elements"].append(
        {
            "sync_key": "arch/L2/floor/raw_poly",
            "kind": "floor",
            "level": "L02",
            "type_name": "Generic - 250mm",
            "boundary": [[0, 0, 3600], [3000, 0, 3600], [3000, 3000, 3600], [2, 0, 3600]],
            "polyline": [[0, 0, 0], [1, 0, 0], [1000, 0, 0]],
        }
    )
    raw_poly_idx = len(doc["elements"]) - 1

    report = _audit_scene(bimmux_bin, doc, profile="bim-ready")
    assert report["ok"] is False
    hits = _defects_by_code(report, "SHORT_SEGMENT")
    by_path = {d["path"]: d for d in hits}

    assert f"$.elements[{micro_wall_idx}].curve" in by_path
    assert by_path[f"$.elements[{micro_wall_idx}].curve"]["status"] == "fail"
    assert by_path[f"$.elements[{micro_wall_idx}].curve"]["metrics"]["length_mm"] == 3.0
    assert by_path[f"$.elements[{micro_wall_idx}].curve"]["hint"]

    assert f"$.elements[{slab_idx}].boundary[2]" in by_path
    assert by_path[f"$.elements[{slab_idx}].boundary[2]"]["metrics"]["length_mm"] == 2.0
    assert f"$.elements[{slab_idx}].openings[0][1]" in by_path
    assert by_path[f"$.elements[{slab_idx}].openings[0][1]"]["metrics"]["length_mm"] == 3.0

    assert f"$.elements[{micro_col_idx}]" in by_path
    assert by_path[f"$.elements[{micro_col_idx}]"]["metrics"]["length_mm"] == 3.0

    assert f"$.elements[{micro_grid_idx}].curve" in by_path
    assert f"$.elements[{prof_idx}].profile[2]" in by_path
    assert by_path[f"$.elements[{prof_idx}].profile[2]"]["metrics"]["length_mm"] == 4.0

    assert f"$.elements[{raw_poly_idx}].boundary[3]" in by_path
    assert by_path[f"$.elements[{raw_poly_idx}].boundary[3]"]["metrics"]["length_mm"] == 2.0
    assert f"$.elements[{raw_poly_idx}].polyline[0]" in by_path
    assert by_path[f"$.elements[{raw_poly_idx}].polyline[0]"]["metrics"]["length_mm"] == 1.0

    assert all(d["sync_key"] != "str/L2/beam/exact_5mm" for d in hits)


def test_rule_missing_level_declaration(clean_box_ir: dict[str, Any], bimmux_bin: Path) -> None:
    doc = copy.deepcopy(clean_box_ir)
    wall_idx = next(i for i, el in enumerate(doc["elements"]) if el["sync_key"] == "wall/south")
    doc["elements"][wall_idx]["level"] = "L99_Ghost"
    doc["elements"][wall_idx]["top_level"] = "L100_Roof"

    report = _audit_scene(bimmux_bin, doc, profile="bim-ready")
    hits = _defects_by_code(report, "MISSING_LEVEL_DECLARATION")
    by_path = {d["path"]: d for d in hits}

    assert f"$.elements[{wall_idx}].level" in by_path
    assert f"$.elements[{wall_idx}].top_level" in by_path
    assert by_path[f"$.elements[{wall_idx}].level"]["status"] == "warn"
    assert by_path[f"$.elements[{wall_idx}].level"]["metrics"]["referenced_level"] == "L99_Ghost"
    assert by_path[f"$.elements[{wall_idx}].level"]["hint"]
    assert by_path[f"$.elements[{wall_idx}].top_level"]["status"] == "warn"
    assert by_path[f"$.elements[{wall_idx}].top_level"]["metrics"]["referenced_level"] == "L100_Roof"


def test_rule_direct_shape_overuse(clean_box_ir: dict[str, Any], bimmux_bin: Path) -> None:
    doc = copy.deepcopy(clean_box_ir)
    base_len = len(doc["elements"])
    doc["elements"].extend(
        [
            {
                "sync_key": "arch/L1/mesh_wall",
                "kind": "direct_shape",
                "category": "OST_Walls",
                "mesh": box_mesh(origin=(1000, 1000, 0), size=(3000, 200, 3600)),
            },
            {
                "sync_key": "str/L1/mesh_framing",
                "kind": "direct_shape",
                "category": "Structural Framing",
                "mesh": box_mesh(origin=(1000, 2000, 3200), size=(4000, 300, 400)),
            },
            {
                "sync_key": "arch/L1/sculpt_mass",
                "kind": "direct_shape",
                "category": "OST_Mass",
                "mesh": box_mesh(origin=(1000, 3000, 0), size=(2000, 2000, 2000)),
            },
        ]
    )

    report = _audit_scene(bimmux_bin, doc, profile="bim-ready")
    hits = _defects_by_code(report, "DIRECT_SHAPE_OVERUSE")
    by_key = {d["sync_key"]: d for d in hits}

    assert "arch/L1/mesh_wall" in by_key
    assert by_key["arch/L1/mesh_wall"]["status"] == "warn"
    assert by_key["arch/L1/mesh_wall"]["path"] == f"$.elements[{base_len}].category"
    assert by_key["arch/L1/mesh_wall"]["metrics"]["suggested_kind"] == "wall"
    assert by_key["arch/L1/mesh_wall"]["hint"]

    assert "str/L1/mesh_framing" in by_key
    assert by_key["str/L1/mesh_framing"]["status"] == "warn"
    assert by_key["str/L1/mesh_framing"]["path"] == f"$.elements[{base_len + 1}].category"
    assert by_key["str/L1/mesh_framing"]["metrics"]["suggested_kind"] == "beam"

    assert "arch/L1/sculpt_mass" not in by_key


def test_rule_unhosted_insert_fail_and_warn(clean_box_ir: dict[str, Any], bimmux_bin: Path) -> None:
    doc = copy.deepcopy(clean_box_ir)
    base_len = len(doc["elements"])
    doc["elements"].extend(
        [
            # 0: Broken host_sync_key -> FAIL
            {
                "sync_key": "arch/L1/door/D_broken",
                "kind": "family_instance",
                "family_name": "M_Single-Flush",
                "type_name": "0915 x 2134mm",
                "level": "L01",
                "host_sync_key": "wall/nonexistent",
                "location": [4000, 0, 0],
            },
            # 1: Unhosted window family_instance -> WARN
            {
                "sync_key": "arch/L1/window/W_float",
                "kind": "family_instance",
                "family_name": "M_Fixed_Window",
                "type_name": "1200 x 1500mm",
                "level": "L01",
                "location": [8000, 0, 900],
            },
            # 2: Cyrillic door without host_sync_key -> WARN
            {
                "sync_key": "arch/L1/ins/D2",
                "kind": "family_instance",
                "family_name": "Дверь_входная",
                "type_name": "900x2100",
                "level": "L01",
                "location": [2000, 0, 0],
            },
            # 3: Properly hosted door -> OK
            {
                "sync_key": "arch/L1/door/D_valid",
                "kind": "family_instance",
                "family_name": "M_Single-Flush",
                "type_name": "0915 x 2134mm",
                "level": "L01",
                "host_sync_key": "wall/south",
                "location": [6000, 0, 0],
            },
            # 4: Unhosted furniture -> OK
            {
                "sync_key": "arch/L1/furn/table_01",
                "kind": "family_instance",
                "family_name": "Dining_Table",
                "type_name": "2000x1000mm",
                "level": "L01",
                "location": [3000, 4000, 0],
            },
        ]
    )

    report = _audit_scene(bimmux_bin, doc, profile="bim-ready")
    assert report["ok"] is False
    hits = _defects_by_code(report, "UNHOSTED_INSERT")
    by_key = {d["sync_key"]: d for d in hits}

    assert by_key["arch/L1/door/D_broken"]["status"] == "fail"
    assert by_key["arch/L1/door/D_broken"]["path"] == f"$.elements[{base_len}].host_sync_key"
    assert by_key["arch/L1/door/D_broken"]["hint"]

    assert by_key["arch/L1/window/W_float"]["status"] == "warn"
    assert by_key["arch/L1/window/W_float"]["path"] == f"$.elements[{base_len + 1}].host_sync_key"
    assert by_key["arch/L1/window/W_float"]["hint"]

    assert by_key["arch/L1/ins/D2"]["status"] == "warn"
    assert by_key["arch/L1/ins/D2"]["path"] == f"$.elements[{base_len + 2}].host_sync_key"

    assert "arch/L1/door/D_valid" not in by_key
    assert "arch/L1/furn/table_01" not in by_key


def test_rule_missing_type_and_family_name(clean_box_ir: dict[str, Any], bimmux_bin: Path) -> None:
    doc = copy.deepcopy(clean_box_ir)
    wall_idx = next(i for i, el in enumerate(doc["elements"]) if el["sync_key"] == "wall/south")
    col_idx = next(i for i, el in enumerate(doc["elements"]) if el["sync_key"] == "col/C1")
    beam_idx = next(i for i, el in enumerate(doc["elements"]) if el["sync_key"] == "beam/B1")

    doc["elements"][wall_idx].pop("type_name", None)
    doc["elements"][col_idx].pop("family_name", None)
    doc["elements"][beam_idx]["family_name"] = "   "
    doc["elements"][beam_idx].pop("type_name", None)

    report = _audit_scene(bimmux_bin, doc, profile="bim-ready")
    hits = _defects_by_code(report, "MISSING_TYPE_NAME")
    by_path = {d["path"]: d for d in hits}

    assert f"$.elements[{wall_idx}].type_name" in by_path
    assert by_path[f"$.elements[{wall_idx}].type_name"]["status"] == "warn"
    assert by_path[f"$.elements[{wall_idx}].type_name"]["hint"]

    assert f"$.elements[{col_idx}].family_name" in by_path
    assert by_path[f"$.elements[{col_idx}].family_name"]["status"] == "warn"

    assert f"$.elements[{beam_idx}].family_name" in by_path
    assert f"$.elements[{beam_idx}].type_name" in by_path


# ---------------------------------------------------------------------------
# 3. Backwards compatibility: profile="standard" skips bim-ready rules
# ---------------------------------------------------------------------------


def test_standard_profile_does_not_emit_bim_ready_rules(clean_box_ir: dict[str, Any], bimmux_bin: Path) -> None:
    doc = copy.deepcopy(clean_box_ir)
    # Trigger all 7 bim-ready rules on elements that otherwise satisfy standard checks:
    doc["elements"][2].pop("type_name", None)  # MISSING_TYPE_NAME
    doc["elements"].extend(
        [
            {
                "sync_key": "550e8400-e29b-41d4-a716-446655440000",  # NON_DETERMINISTIC_KEY
                "kind": "direct_shape",
                "category": "OST_Walls",  # DIRECT_SHAPE_OVERUSE
                "mesh": box_mesh(origin=(600000, 0, 0), size=(2000, 200, 3000)),  # LARGE_COORDINATES
            },
            {
                "sync_key": "Box.001",  # NON_DETERMINISTIC_KEY
                "kind": "family_instance",
                "family_name": "M_Single-Flush_Door",
                "type_name": "0915 x 2134mm",
                "level": "L99_Undeclared",  # MISSING_LEVEL_DECLARATION
                "host_sync_key": "wall/does_not_exist",  # UNHOSTED_INSERT (fail)
                "location": [2000, 2000, 0],
            },
            {
                "sync_key": "grid/short_g",
                "kind": "grid",
                "curve": {"type": "line", "start": [0, 0, 0], "end": [2, 0, 0]},  # SHORT_SEGMENT
            },
        ]
    )

    std_report = _audit_scene(bimmux_bin, copy.deepcopy(doc))  # default profile="standard"
    assert std_report["profile"] == "standard"
    std_codes = {d["code"] for d in std_report["defects"]}
    assert std_codes.isdisjoint(BIM_READY_RULE_CODES)

    bim_report = _audit_scene(bimmux_bin, copy.deepcopy(doc), profile="bim-ready")
    assert bim_report["profile"] == "bim-ready"
    bim_codes = {d["code"] for d in bim_report["defects"]}
    assert BIM_READY_RULE_CODES.issubset(bim_codes)

    bad_proc = _run_audit_cli(bimmux_bin, ["-", "--profile", "unknown-profile", "--report-only"], stdin_doc=doc)
    assert bad_proc.returncode != 0
    assert "Unsupported profile" in (bad_proc.stderr + bad_proc.stdout)


# ---------------------------------------------------------------------------
# 4. CLI invocation (--profile bim-ready --fail-on fail/warn)
# ---------------------------------------------------------------------------


def test_cli_bim_ready_profile_exit_codes_and_json(
    clean_box_ir: dict[str, Any],
    bimmux_bin: Path,
    tmp_path: Path,
    validate_ir: Callable[[dict[str, Any]], None],
) -> None:
    clean_ir = tmp_path / "clean.ir.json"
    clean_ir.write_text(json.dumps(clean_box_ir), encoding="utf-8")
    clean_rep = tmp_path / "clean_report.json"

    proc_ok = _run_audit_cli(
        bimmux_bin,
        [str(clean_ir), "--profile", "bim-ready", "--fail-on", "fail", "--report", str(clean_rep)],
    )
    assert proc_ok.returncode == 0, proc_ok.stderr
    out_ok = json.loads(proc_ok.stdout)
    validate_ir(out_ok)
    assert '"profile": "bim-ready"' in proc_ok.stdout or any(
        (d.get("metrics") or {}).get("profile") == "bim-ready" for d in out_ok.get("diagnostics", [])
    )
    rep_ok = json.loads(clean_rep.read_text(encoding="utf-8"))
    assert rep_ok["profile"] == "bim-ready"
    assert rep_ok["summary"]["profile"] == "bim-ready"
    assert rep_ok["ok"] is True

    # Failing scene (LARGE_COORDINATES + broken UNHOSTED_INSERT) -> exit 2 on --fail-on fail
    bad_doc = copy.deepcopy(clean_box_ir)
    bad_doc["elements"].append(
        {
            "sync_key": "arch/L1/door/D_bad",
            "kind": "family_instance",
            "family_name": "M_Single-Flush",
            "type_name": "0915 x 2134mm",
            "level": "L01",
            "host_sync_key": "wall/missing_host",
            "location": [700000, 0, 0],
        }
    )
    bad_ir = tmp_path / "bad.ir.json"
    bad_ir.write_text(json.dumps(bad_doc), encoding="utf-8")
    bad_rep = tmp_path / "bad_report.json"

    proc_fail = _run_audit_cli(
        bimmux_bin,
        [str(bad_ir), "--profile", "bim-ready", "--fail-on", "fail", "--report", str(bad_rep)],
    )
    assert proc_fail.returncode == 2
    out_fail = json.loads(proc_fail.stdout)
    validate_ir(out_fail)
    rep_fail = json.loads(bad_rep.read_text(encoding="utf-8"))
    assert rep_fail["profile"] == "bim-ready"
    assert rep_fail["ok"] is False
    codes = {d["code"] for d in rep_fail["defects"]}
    assert {"LARGE_COORDINATES", "UNHOSTED_INSERT"}.issubset(codes)

    # Warn-only scene (DIRECT_SHAPE_OVERUSE) -> exit 0 with --fail-on fail, exit 2 with --fail-on warn
    warn_doc = copy.deepcopy(clean_box_ir)
    warn_doc["elements"].append(
        {
            "sync_key": "arch/L1/slabs/mesh_floor",
            "kind": "direct_shape",
            "category": "OST_Floors",
            "mesh": box_mesh(origin=(1000, 1000, 0), size=(2000, 2000, 200)),
        }
    )
    proc_warn_ok = _run_audit_cli(bimmux_bin, ["-", "--profile", "bim-ready", "--fail-on", "fail"], stdin_doc=warn_doc)
    assert proc_warn_ok.returncode == 0
    proc_warn_fail = _run_audit_cli(bimmux_bin, ["-", "--profile", "bim-ready", "--fail-on", "warn"], stdin_doc=warn_doc)
    assert proc_warn_fail.returncode == 2


# ---------------------------------------------------------------------------
# 5. Documentation completeness check (docs/agent-cad-guideline.md)
# ---------------------------------------------------------------------------


def test_agent_cad_guideline_doc_completeness(repo_root: Path) -> None:
    doc_path = repo_root / "docs" / "agent-cad-guideline.md"
    assert doc_path.is_file(), "Expected docs/agent-cad-guideline.md to exist"
    text = doc_path.read_text(encoding="utf-8")

    for tool_name in ("Rhino", "Blender", "SketchUp", "CadQuery", "Revit"):
        assert tool_name in text, f"Guideline must reference {tool_name}"

    assert "bimmux-audit --profile bim-ready" in text or (
        "bimmux-audit" in text and "--profile bim-ready" in text
    )

    for code in sorted(BIM_READY_RULE_CODES):
        assert code in text, f"Guideline must document rule code {code}"
