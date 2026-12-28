"""Headless unit tests for Scene/BIM IR v0.4 drawings schema and Python Scene support (ARC-214a)."""

from __future__ import annotations

import copy
import json
from pathlib import Path
from typing import Any, Callable

import jsonschema
import pytest

from bimmux_py import Scene

REPO_ROOT = Path(__file__).resolve().parents[2]
SCHEMA_V04 = json.loads((REPO_ROOT / "schema" / "scene-ir.v0.4.json").read_text(encoding="utf-8"))
VALIDATOR_V04 = jsonschema.Draft202012Validator(SCHEMA_V04)


def _sample_v04_doc() -> dict[str, Any]:
    return {
        "schema_version": "0.4",
        "units": "mm",
        "coord_system": {"origin": "project_base", "offset": [0, 0, 0], "rotation_deg": 0},
        "source": {"id": "sample:drawings"},
        "annotation_types": [
            {
                "kind": "text",
                "name": "Note 2.5",
                "font": "Arial",
                "size_mm": 2.5,
                "bold": False,
                "italic": False,
                "underline": False,
                "width_factor": 1.0,
                "letter_spacing_mm": 0.0,
                "color_rgb": [0, 0, 0],
                "border": False,
                "border_offset_mm": 1.0,
                "border_pen": 1,
            },
            {
                "kind": "line_pattern",
                "name": "Dash",
                "segments": [{"dash": 3.0}, {"space": 1.5}, "dot"],
            },
            {
                "kind": "line_style",
                "name": "Thin Dash",
                "pen": 1,
                "color_rgb": [0, 0, 0],
                "pattern": "Dash",
            },
            {
                "kind": "fill_pattern",
                "name": "Diagonal Up",
                "target": "drafting",
                "lines": [{"angle_deg": 45, "origin": [0, 0], "shift": 0, "spacing": 1.5, "dashes": []}],
            },
            {
                "kind": "filled_region",
                "name": "Hatch",
                "foreground": "Diagonal Up",
                "foreground_color_rgb": [0, 0, 0],
                "background": None,
                "background_color_rgb": [255, 255, 255],
                "masking": False,
            },
        ],
        "elements": [
            {"sync_key": "level/L01", "kind": "level", "name": "Level 1", "elevation": 0},
            {
                "sync_key": "wall/W01",
                "kind": "wall",
                "level": "Level 1",
                "height": 3000,
                "curve": {"type": "line", "start": [0, 0, 0], "end": [6000, 0, 0]},
            },
        ],
        "drawings": {
            "complete": True,
            "views": [
                {
                    "sync_key": "view/floor_plan/00000000000000000000000000000001",
                    "kind": "floor_plan",
                    "name": "Level 1",
                    "level": "Level 1",
                    "primary": True,
                    "parent_view_key": None,
                    "scale": 100,
                    "crop": [[0, 0], [12000, 9000]],
                    "crop_visible": True,
                },
                {
                    "sync_key": "view/ceiling_plan/00000000000000000000000000000002",
                    "kind": "ceiling_plan",
                    "name": "Level 1 RCP",
                    "level": "Level 1",
                    "primary": True,
                    "scale": 100,
                },
                {
                    "sync_key": "view/section/00000000000000000000000000000003",
                    "kind": "section",
                    "name": "A",
                    "number": "1",
                    "line": {"start": [0, 3000], "end": [12000, 3000]},
                    "near": 0,
                    "far": 8000,
                    "z_range": [-500, 9500],
                    "scale": 50,
                    "crop_visible": True,
                },
                {
                    "sync_key": "view/sheet/00000000000000000000000000000004",
                    "kind": "sheet",
                    "number": "A-101",
                    "name": "Plans",
                    "size": "A1",
                    "orientation": "landscape",
                    "width_mm": 841,
                    "height_mm": 594,
                    "titleblock": {"family_name": "TitleA1", "type_name": "Standard"},
                    "parameters": {"Drawn By": "Team"},
                },
            ],
            "items": [
                {
                    "sync_key": "item/text_note/00000000000000000000000000000011",
                    "kind": "text_note",
                    "view_key": "view/floor_plan/00000000000000000000000000000001",
                    "at": [1000, 2000],
                    "text": "Line 1\nLine 2",
                    "type_name": "Note 2.5",
                    "size_mm": None,
                    "angle_deg": 0,
                    "leader": {"to": [500, 1500], "style": "straight"},
                },
                {
                    "sync_key": "item/detail_line/00000000000000000000000000000012",
                    "kind": "detail_line",
                    "view_key": "view/floor_plan/00000000000000000000000000000001",
                    "style": "Thin Dash",
                    "curves": [
                        {"type": "line", "start": [0, 0], "end": [1000, 0]},
                        {"type": "arc", "start": [1000, 0], "mid": [1200, 200], "end": [1000, 400]},
                    ],
                },
                {
                    "sync_key": "item/filled_region/00000000000000000000000000000013",
                    "kind": "filled_region",
                    "view_key": "view/floor_plan/00000000000000000000000000000001",
                    "type_name": "Hatch",
                    "boundary_style": None,
                    "loops": [[{"type": "circle", "centre": [0, 0], "radius": 250}]],
                },
                {
                    "sync_key": "item/revision_cloud/00000000000000000000000000000014",
                    "kind": "revision_cloud",
                    "view_key": "view/section/00000000000000000000000000000003",
                    "style": "Thin Dash",
                    "curves": [{"type": "line", "start": [0, 0], "end": [1000, 0]}],
                    "arc_length": 400,
                    "revision": "B",
                },
                {
                    "sync_key": "item/dimension/00000000000000000000000000000015",
                    "kind": "dimension",
                    "view_key": "view/floor_plan/00000000000000000000000000000001",
                    "dim_kind": "aligned",
                    "orient": None,
                    "line_at": [0, 1500],
                    "type_name": "Linear 2.5mm",
                    "refs": [
                        {
                            "target_key": "wall/W01",
                            "link_key": None,
                            "anchor": {"face": "left", "index": None, "point": None},
                            "hint": {"line": [[0, 0], [0, 3000]]},
                        }
                    ],
                    "measured": [6000.0],
                },
                {
                    "sync_key": "item/viewport/00000000000000000000000000000016",
                    "kind": "viewport",
                    "sheet_key": "view/sheet/00000000000000000000000000000004",
                    "view_key": "view/floor_plan/00000000000000000000000000000001",
                    "center_mm": [400, 300],
                    "rotation_deg": 0,
                    "scale": 100,
                    "detail_number": 1,
                    "title": {"visible": True, "offset_mm": [0, 0], "text": "{View Name}"},
                },
            ],
        },
    }


def test_v04_schema_accepts_full_drawings_document(validate_ir: Callable[[dict[str, Any]], None]) -> None:
    doc = _sample_v04_doc()
    validate_ir(doc)


def test_v04_schema_rejects_drawings_in_v03_and_unknown_drawing_fields() -> None:
    doc_v03 = _sample_v04_doc()
    doc_v03["schema_version"] = "0.3"
    errors = list(VALIDATOR_V04.iter_errors(doc_v03))
    assert errors, "v0.4 schema must reject drawings/annotation_types when schema_version is 0.3"

    doc_extra = _sample_v04_doc()
    doc_extra["drawings"]["views"][0]["unexpected_field"] = 123
    errors_extra = list(VALIDATOR_V04.iter_errors(doc_extra))
    assert errors_extra, "drawing view objects must forbid additionalProperties"

    doc_solid = _sample_v04_doc()
    doc_solid["annotation_types"][1]["name"] = "Solid"
    errors_solid = list(VALIDATOR_V04.iter_errors(doc_solid))
    assert errors_solid, "line_pattern name 'Solid' is reserved"


def test_validate_ir_catches_duplicate_sync_keys_across_elements_and_drawings(
    validate_ir: Callable[[dict[str, Any]], None],
) -> None:
    dup_view = _sample_v04_doc()
    dup_view["drawings"]["views"][0]["sync_key"] = "level/L01"
    with pytest.raises(AssertionError, match="Duplicate sync_key"):
        validate_ir(dup_view)

    dup_item = _sample_v04_doc()
    dup_item["drawings"]["items"][0]["sync_key"] = dup_item["drawings"]["views"][0]["sync_key"]
    with pytest.raises(AssertionError, match="Duplicate sync_key"):
        validate_ir(dup_item)


def test_scene_py_v04_emits_version_only_with_drawings_and_never_downgrades_define(
    validate_ir: Callable[[dict[str, Any]], None],
) -> None:
    # Plain 3D scene stays at 0.1 / 0.3 (never emits 0.4 without drawings/annotation_types)
    plain = Scene("unit:plain", units="mm")
    plain.add_level("level/L01", 0, name="Level 1")
    assert plain.to_dict()["schema_version"] == "0.1"
    plain.define("materials", {"name": "Concrete", "rgb": [180, 180, 180]})
    assert plain.to_dict()["schema_version"] == "0.3"
    assert "drawings" not in plain.to_dict()
    assert "annotation_types" not in plain.to_dict()

    # Adding annotation_types/drawings bumps to 0.4, and subsequent define() must NOT downgrade to 0.3 (F4)
    sc = Scene("unit:v04", units="mm")
    sc.add_level("level/L01", 0, name="Level 1")
    sc.define_annotation_type({"kind": "text", "name": "Note 2.5", "size_mm": 2.5})
    sc.add_drawing_view(
        {
            "sync_key": "view/floor_plan/00000000000000000000000000000001",
            "kind": "floor_plan",
            "name": "Level 1",
            "level": "Level 1",
            "primary": True,
        }
    )
    sc.add_drawing_item(
        {
            "sync_key": "item/text_note/00000000000000000000000000000002",
            "kind": "text_note",
            "view_key": "view/floor_plan/00000000000000000000000000000001",
            "at": [1000, 2000],
            "text": "Sample",
            "type_name": "Note 2.5",
        }
    )
    # F4 regression check: calling define() after entering v0.4 must keep schema_version == "0.4"
    sc.define("materials", {"name": "Concrete", "rgb": [180, 180, 180]})
    sc.define("system_types", {"kind": "wall", "name": "Wall200", "thickness_mm": 200})
    assert sc.schema_version == "0.4"

    doc = sc.to_dict()
    assert doc["schema_version"] == "0.4"
    assert doc["drawings"]["complete"] is False
    validate_ir(doc)

    # Round-trip via Scene.from_dict preserves v0.4 drawings & annotation_types
    reloaded = Scene.from_dict(copy.deepcopy(doc))
    assert reloaded.schema_version == "0.4"
    assert reloaded.to_dict()["drawings"] == doc["drawings"]
    assert reloaded.to_dict()["annotation_types"] == doc["annotation_types"]

    # Rejects cross-array duplicate sync_key and v0.3 drawings in from_dict
    with pytest.raises(ValueError, match="Duplicate sync_key"):
        sc.add_drawing_item(
            {
                "sync_key": "level/L01",
                "kind": "text_note",
                "view_key": "view/floor_plan/00000000000000000000000000000001",
                "at": [0, 0],
                "text": "Dup",
                "type_name": "Note 2.5",
            }
        )

    bad_v03 = copy.deepcopy(doc)
    bad_v03["schema_version"] = "0.3"
    with pytest.raises(ValueError, match="DRAWING_REQUIRES_V04"):
        Scene.from_dict(bad_v03)


def test_v04_schema_is_strict_superset_of_v03_including_parametric_symbols_2d(
    validate_ir: Callable[[dict[str, Any]], None],
) -> None:
    schema_v03 = json.loads((REPO_ROOT / "schema" / "scene-ir.v0.3.json").read_text(encoding="utf-8"))
    for key, expected_def in schema_v03["$defs"].items():
        assert key in SCHEMA_V04["$defs"], f"scene-ir.v0.4.json missing v0.3 $defs.{key}"
        assert SCHEMA_V04["$defs"][key] == expected_def, (
            f"scene-ir.v0.4.json $defs.{key} diverged from scene-ir.v0.3.json"
        )
    for prop, expected_prop in schema_v03["properties"].items():
        if prop == "schema_version":
            continue
        assert prop in SCHEMA_V04["properties"], f"scene-ir.v0.4.json missing v0.3 property '{prop}'"
        assert SCHEMA_V04["properties"][prop] == expected_prop, (
            f"scene-ir.v0.4.json property '{prop}' diverged from scene-ir.v0.3.json"
        )

    doc = _sample_v04_doc()
    doc["family_definitions"] = [
        {
            "key": "fam/door_swing",
            "name": "DoorSwing",
            "category": "OST_Doors",
            "symbols_2d": [
                {"type": "circle", "cx": 0, "cy": 0, "radius": 450, "visible": "ShowArc"},
                {"type": "dot", "at": [450, 0], "visible": True},
            ],
            "parametric": {
                "forms": [],
                "symbols_2d": [
                    {
                        "type": "arc",
                        "cx": "0",
                        "cy": "0",
                        "radius": "Width",
                        "start_deg": "0",
                        "end_deg": "SwingAngle",
                        "visible": "ShowArc",
                    },
                    {"type": "circle", "cx": "Width / 2", "cy": "0", "radius": "50", "visible": "ShowHandle"},
                    {"type": "dot", "x": "Width", "y": "0", "visible": "ShowPivot"},
                ],
            },
        }
    ]
    validate_ir(doc)

    # Same document without drawings/annotation_types validates against both v0.3 and v0.4 schemas.
    v03_doc = copy.deepcopy(doc)
    v03_doc["schema_version"] = "0.3"
    del v03_doc["drawings"]
    del v03_doc["annotation_types"]
    validate_ir(v03_doc)
    assert list(VALIDATOR_V04.iter_errors(v03_doc)) == []
