"""Unit tests for IR v0.3/v0.4 element builders on bimmux_py.Scene (#70)."""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import jsonschema
import pytest

from bimmux_py import Scene, arc, line, rect_loop

REPO_ROOT = Path(__file__).resolve().parents[2]
SCHEMA_V03 = json.loads((REPO_ROOT / "schema" / "scene-ir.v0.3.json").read_text(encoding="utf-8"))
SCHEMA_V04 = json.loads((REPO_ROOT / "schema" / "scene-ir.v0.4.json").read_text(encoding="utf-8"))
VALIDATOR_V03 = jsonschema.Draft202012Validator(SCHEMA_V03)
VALIDATOR_V04 = jsonschema.Draft202012Validator(SCHEMA_V04)


def _assert_valid(doc: dict[str, Any], validator: jsonschema.Draft202012Validator = VALIDATOR_V04) -> None:
    errs = sorted(validator.iter_errors(doc), key=lambda e: list(e.path))
    if errs:
        details = "; ".join(f"{list(e.path)}: {e.message}" for e in errs[:5])
        raise AssertionError(f"Schema validation failed: {details}")


def test_all_six_v03_v04_builders_validate_against_v04_schema() -> None:
    """Build stair, ramp, railing, room, area, and room_separator and validate with Draft202012Validator."""
    sc = Scene("unit:builders-v04", units="mm", schema_version="0.4", guardrail=True)
    sc.add_level("level/L01", 0, name="Level 1")
    sc.add_level("level/L02", 3300, name="Level 2")

    # 1. Stair (multi-run with landing + direct start/end + start/length variants)
    sc.add_stair(
        "arch/stair/core_01",
        level="Level 1",
        top_level="Level 2",
        base_offset=0,
        top_offset=0,
        height=3300,
        width=1200,
        riser_count=20,
        tread_depth=280,
        waist_thickness=180,
        auto_railings=False,
        type_name="Monolithic Concrete Stair",
        material="Concrete - Cast-in-Place",
        runs=[
            {
                "kind": "straight",
                "start": (0, 0, 0),
                "end": (2800, 0, 1650),
                "width": 1200,
                "justification": "center",
                "riser_count": 10,
                "tread_depth": 280,
                "base_elevation": 0,
            },
            {
                "kind": "straight",
                "start": (2800, 1400, 1650),
                "end": (0, 1400, 3300),
                "width": 1200,
                "justification": "center",
                "riser_count": 10,
                "tread_depth": 280,
                "base_elevation": 1650,
            },
        ],
        landings=[
            {
                "elevation": 1650,
                "thickness": 200,
                "boundary": rect_loop(2800, -600, 1400, 2600, z=1650),
            }
        ],
        name="Main Core Stair",
        layer="A-STAIR",
        parameters={"Mark": "ST-01", "Fire Rating": "REI 60"},
        type_parameters={"Type Mark": "ST-CONC"},
        extensions={"ifc": {"class": "IfcStair", "predefined_type": "HALF_TURN_STAIR"}},
    )
    sc.add_stair(
        "arch/stair/straight_02",
        "Level 1",
        (5000, 0, 0),
        (8000, 0, 1500),
        height=1500,
        width=1100,
    )
    sc.add_stair(
        level="Level 1",
        start=(9000, 0, 0),
        length=3000,
        angle_deg=90,
        height=1500,
    )

    # 2. Ramp (boundary + slope_arrow, curve, and start/length variants)
    sc.add_ramp(
        "arch/ramp/entry_01",
        level="Level 1",
        base_offset=-600,
        top_offset=0,
        height=600,
        width=1500,
        thickness=200,
        solid=True,
        slope=0.08,
        representation="sloped_floor",
        type_name="Concrete Ramp - 200mm",
        material="Concrete - Cast-in-Place",
        boundary=rect_loop(0, -3000, 7500, 1500, z=-600),
        slope_arrow=line((0, -2250, -600), (7500, -2250, 0)),
        name="Entry Ramp",
        parameters={"Mark": "RP-01"},
        extensions={"ifc": {"class": "IfcRamp"}},
    )
    sc.add_ramp(
        "arch/ramp/service_02",
        level="Level 1",
        curve=line((0, -5000, 0), (4000, -5000, 300)),
        width=1200,
        height=300,
        representation="direct_shape",
    )
    sc.add_ramp(
        level="Level 1",
        start=(6000, -5000, 0),
        end=(10000, -5000, 300),
        width=1200,
    )

    # 3. Railing (standalone path with inline railing_type + stair-hosted railing)
    sc.add_railing(
        "arch/railing/terrace_01",
        level="Level 1",
        path=[line((0, 6000, 0), (8000, 6000, 0)), line((8000, 6000, 0), (8000, 9000, 0))],
        base_offset=0,
        height=1100,
        thickness_mm=50,
        type_name="Terrace Guardrail 1100mm",
        material="Steel - Painted",
        flip=False,
        edge_inset_mm=50,
        railing_type={
            "height_mm": 1100,
            "spacing_mm": 120,
            "rails": [
                {"name": "Top Rail", "width_mm": 50, "height_mm": 40, "material": "Steel - Painted"}
            ],
            "posts": [
                {"name": "Main Post", "kind": "post", "width_mm": 40, "depth_mm": 40, "spacing_mm": 1500}
            ],
        },
        part_edits=[{"kind": "rail", "name": "Top Rail", "extend_end_mm": 100}],
        name="Terrace Guardrail",
        parameters={"Mark": "RL-01"},
        extensions={"ifc": {"class": "IfcRailing"}},
    )
    sc.add_railing(
        level="Level 1",
        host_sync_key="arch/stair/core_01",
        side="both",
        placement_position="treads",
        height=950,
    )

    # 4. Room (explicit & auto-key)
    sc.add_room(
        "spatial/room/lobby_01",
        level="Level 1",
        location=(2000, 2000, 0),
        name="Main Lobby",
        number="101",
        boundary=rect_loop(0, 0, 4000, 4000, z=0),
        area_m2=16.0,
        volume_m3=52.8,
        layer="A-AREA",
        parameters={"Department": "Circulation", "Occupancy": "Public"},
        extensions={"ifc": {"class": "IfcSpace"}},
    )
    sc.add_room(level="Level 1", location=(6000, 2000, 0), name="Office 02", number="102")

    # 5. Area (explicit & auto-key)
    sc.add_area(
        "spatial/area/gross_L01",
        level="Level 1",
        location=(4000, 3000, 0),
        name="Gross Floor Area L01",
        number="A-01",
        boundary=rect_loop(0, 0, 10000, 6000, z=0),
        area_m2=60.0,
        parameters={"Area Type": "Gross Building Area"},
        extensions={"ifc": {"class": "IfcSpace"}},
    )
    sc.add_area(level="Level 1", boundary=rect_loop(0, 0, 5000, 4000, z=0), area_m2=20.0)

    # 6. Room separator (line start/end, arc curve, and auto-key)
    sc.add_room_separator(
        "arch/room_sep/lobby_split",
        (4000, 0, 0),
        (4000, 4000, 0),
        level="Level 1",
        name="Lobby Split Line",
        parameters={"Comments": "Open lobby partition"},
        extensions={"source_rule": "zone-split"},
    )
    sc.add_room_separator(
        "arch/room_sep/curved_split",
        level="Level 1",
        curve=arc((4000, 4000, 0), (5000, 4500, 0), (6000, 4000, 0)),
    )
    sc.add_room_separator(start=(6000, 0, 0), end=(6000, 4000, 0), level="Level 1")

    doc = sc.to_dict()
    assert doc["schema_version"] == "0.4"
    _assert_valid(doc, VALIDATOR_V04)

    # Verify auto-generated sync_keys and element kinds
    by_key = {el["sync_key"]: el for el in doc["elements"]}
    assert "stair/0001" in by_key and by_key["stair/0001"]["kind"] == "stair"
    assert "ramp/0001" in by_key and by_key["ramp/0001"]["kind"] == "ramp"
    assert "railing/0001" in by_key and by_key["railing/0001"]["kind"] == "railing"
    assert "room/0001" in by_key and by_key["room/0001"]["kind"] == "room"
    assert "area/0001" in by_key and by_key["area/0001"]["kind"] == "area"
    assert "room_separator/0001" in by_key and by_key["room_separator/0001"]["kind"] == "room_separator"

    # Verify JSON round-trip preserves all 6 element types and remains v0.4 valid
    roundtripped = Scene.from_dict(json.loads(sc.to_json())).to_dict()
    assert roundtripped["elements"] == doc["elements"]
    _assert_valid(roundtripped, VALIDATOR_V04)


@pytest.mark.parametrize("kind", ["stair", "ramp", "railing", "room_separator"])
def test_v03_elements_auto_upgrade_schema_version_to_03_and_validate(kind: str) -> None:
    sc = Scene("unit:auto-v03", units="mm")
    sc.add_level("level/L01", 0, name="Level 1")
    if kind == "stair":
        sc.add_stair(level="Level 1", start=(0, 0, 0), end=(3000, 0, 1500))
    elif kind == "ramp":
        sc.add_ramp(level="Level 1", curve=line((0, 0, 0), (4000, 0, 300)))
    elif kind == "railing":
        sc.add_railing(level="Level 1", path=[line((0, 0, 0), (3000, 0, 0))])
    else:
        sc.add_room_separator(start=(0, 0, 0), end=(3000, 0, 0), level="Level 1")

    doc = sc.to_dict()
    assert doc["schema_version"] == "0.3"
    _assert_valid(doc, VALIDATOR_V03)
    _assert_valid(doc, VALIDATOR_V04)


def test_spatial_only_keeps_v01_and_skips_taken_auto_sync_keys() -> None:
    sc = Scene("unit:spatial-v01", units="mm")
    sc.add_level("level/L01", 0, name="Level 1")
    sc.add_room("room/0001", level="Level 1", location=(1000, 1000, 0), name="Explicit 1")
    sc.add_room(level="Level 1", location=(2000, 1000, 0), name="Auto Skips 0001")
    sc.add_area(level="Level 1", location=(1500, 1000, 0), area_m2=12.5)

    doc = sc.to_dict()
    assert doc["schema_version"] == "0.1"
    keys = [el["sync_key"] for el in doc["elements"]]
    assert "room/0001" in keys
    assert "room/0002" in keys
    assert "area/0001" in keys
    _assert_valid(doc, VALIDATOR_V04)


def test_builder_input_validation_guards() -> None:
    sc = Scene("unit:validation", units="mm")
    with pytest.raises(ValueError, match="level"):
        sc.add_stair(start=(0, 0, 0), end=(3000, 0, 0))
    with pytest.raises(ValueError, match="runs"):
        sc.add_stair(level="Level 1")
    with pytest.raises(ValueError, match="riser_count"):
        sc.add_stair(level="Level 1", start=(0, 0, 0), end=(3000, 0, 0), riser_count=0)
    with pytest.raises(ValueError, match="curve"):
        sc.add_ramp(level="Level 1")
    with pytest.raises(ValueError, match="representation"):
        sc.add_ramp(level="Level 1", start=(0, 0, 0), representation="invalid_rep")
    with pytest.raises(ValueError, match="path"):
        sc.add_railing(level="Level 1")
    with pytest.raises(ValueError, match="side"):
        sc.add_railing(level="Level 1", host_sync_key="stair/01", side="middle")
    with pytest.raises(ValueError, match="placement_position"):
        sc.add_railing(level="Level 1", host_sync_key="stair/01", placement_position="nosings")
    with pytest.raises(ValueError, match="level"):
        sc.add_room(location=(0, 0, 0))
    with pytest.raises(ValueError, match="level"):
        sc.add_area(location=(0, 0, 0))
    with pytest.raises(ValueError, match="line"):
        sc.add_room_separator(
            level="Level 1",
            curve={"type": "nurbs", "degree": 2, "control_points": [[0, 0, 0], [1, 1, 0]], "knots": [0, 1]},
        )
