"""Comprehensive unit tests for Scene/BIM IR v0.2 MEP SDK, guardrails & obstacle-aware routing (ARC-54)."""

from __future__ import annotations

import json
import math
from pathlib import Path
from typing import Any

import jsonschema
import pytest

from bimpipe_py import (
    GuardrailError,
    Scene,
    load_geometry_defaults,
    mep_connector,
    rect_loop,
)

REPO_ROOT = Path(__file__).resolve().parents[2]
SCHEMA_V02_PATH = REPO_ROOT / "schema" / "scene-ir.v0.2.json"
GEOM_DEFAULTS_PATH = REPO_ROOT / "schema" / "geometry-defaults.json"
MEP_EXAMPLE_PATH = REPO_ROOT / "examples" / "mep-routing.ir.json"


@pytest.fixture(scope="module")
def v02_validator() -> jsonschema.Draft202012Validator:
    schema = json.loads(SCHEMA_V02_PATH.read_text(encoding="utf-8"))
    jsonschema.Draft202012Validator.check_schema(schema)
    return jsonschema.Draft202012Validator(schema)


def _assert_valid_v02(doc: dict[str, Any], validator: jsonschema.Draft202012Validator) -> None:
    errs = sorted(validator.iter_errors(doc), key=lambda e: list(e.path))
    if errs:
        details = "; ".join(f"{list(e.path)}: {e.message}" for e in errs[:5])
        raise AssertionError(f"Scene/BIM IR v0.2 validation failed: {details}")


def _make_frozen_structural_bay() -> dict[str, Any]:
    """Build a frozen structural bay (slab/L01, slab/L02, hanging concrete beam, center column)."""
    s = Scene("frozen:struct-bay", units="mm", guardrail=False)
    s.add_level("level/L01", 0, name="Level 1")
    s.add_level("level/L02", 3600, name="Level 2")
    # Floor slab L01 (z: -200..0) and ceiling slab L02 (z: 3400..3600)
    s.add_floor("slab/L01", rect_loop(0, 0, 12000, 10000, z=0), level="Level 1", type_name="Generic - 200mm")
    s.add_floor("slab/L02", rect_loop(0, 0, 12000, 10000, z=3600), level="Level 2", type_name="Generic - 200mm")
    # Concrete beam hanging from ceiling slab L02 across Y (x: 4850..5150, y: 0..10000, z: 2950..3400)
    s.add_beam(
        "struct/beam/B_hang",
        (5000, 0, 3400),
        (5000, 10000, 3400),
        level="Level 2",
        type_name="300x450mm",
    )
    # Interior concrete column at (5000, 6000), 400x400mm (x: 4800..5200, y: 5800..6200, z: 0..3400)
    s.add_column(
        "struct/col/C_mid",
        (5000, 6000, 0),
        level="Level 1",
        height=3400,
        type_name="400 x 400mm",
    )
    return s.to_dict()


# ---------------------------------------------------------------------------
# 1. Shared geometry defaults & IR v0.2 auto-versioning
# ---------------------------------------------------------------------------


def test_load_geometry_defaults_matches_schema_json() -> None:
    expected = json.loads(GEOM_DEFAULTS_PATH.read_text(encoding="utf-8"))
    loaded = load_geometry_defaults()
    assert loaded == expected
    assert loaded["pipe_diameter_mm"] == 100.0
    assert loaded["duct_width_mm"] == 400.0
    assert loaded["duct_height_mm"] == 250.0
    assert loaded["duct_diameter_mm"] == 315.0
    assert loaded["cable_tray_width_mm"] == 300.0
    assert loaded["cable_tray_height_mm"] == 100.0
    assert loaded["conduit_diameter_mm"] == 32.0
    assert loaded["mep_equipment_size_mm"] == [800.0, 600.0, 800.0]
    assert loaded["mep_node_connect_tolerance_mm"] == 50.0

    # Verify mutating returned copy does not corrupt cached defaults
    loaded["wall_thickness_mm"] = 999.0
    loaded["mep_equipment_size_mm"][0] = 9999.0
    fresh = load_geometry_defaults()
    assert fresh["wall_thickness_mm"] == expected["wall_thickness_mm"]
    assert fresh["mep_equipment_size_mm"] == expected["mep_equipment_size_mm"]


@pytest.mark.parametrize("mep_kind", ["pipe", "duct", "cable_tray", "conduit", "mep_equipment"])
def test_scene_auto_upgrades_schema_version_on_mep_only(mep_kind: str) -> None:
    # Architectural-only scene MUST stay at schema_version "0.1"
    s_arch = Scene("unit:arch-only", units="mm")
    s_arch.add_level("level/L01", 0, name="Level 1")
    s_arch.add_wall("wall/w1", (0, 0, 0), (5000, 0, 0), level="Level 1", height=3000)
    s_arch.add_floor("slab/L01", rect_loop(0, 0, 5000, 5000), level="Level 1")
    assert s_arch.to_dict()["schema_version"] == "0.1"
    assert json.loads(s_arch.to_json())["schema_version"] == "0.1"

    # Adding any MEP primitive auto-upgrades emitted schema_version to "0.2"
    s_mep = Scene("unit:auto-v02", units="mm")
    s_mep.add_level("level/L01", 0, name="Level 1")
    if mep_kind == "pipe":
        s_mep.add_pipe("mep/p1", (0, 0, 2800), (4000, 0, 2800), level="Level 1")
    elif mep_kind == "duct":
        s_mep.add_duct("mep/d1", (0, 0, 2800), (4000, 0, 2800), level="Level 1")
    elif mep_kind == "cable_tray":
        s_mep.add_cable_tray("mep/ct1", (0, 0, 2800), (4000, 0, 2800), level="Level 1")
    elif mep_kind == "conduit":
        s_mep.add_conduit("mep/c1", (0, 0, 2800), (4000, 0, 2800), level="Level 1")
    else:
        s_mep.add_mep_equipment("mep/eq1", (1000, 1000, 0), level="Level 1")

    doc = s_mep.to_dict()
    assert doc["schema_version"] == "0.2"
    assert json.loads(s_mep.to_json())["schema_version"] == "0.2"

    # Explicit schema_version="0.2" round-trips through from_dict even without MEP
    s_explicit = Scene("unit:explicit-v02", units="mm", schema_version="0.2")
    s_explicit.add_level("level/L01", 0, name="Level 1")
    assert s_explicit.to_dict()["schema_version"] == "0.2"
    assert Scene.from_dict(s_explicit.to_dict()).to_dict()["schema_version"] == "0.2"


# ---------------------------------------------------------------------------
# 2. All 5 native MEP builders + mep_connector() + schema validation
# ---------------------------------------------------------------------------


def test_all_mep_builders_and_connectors_validate_against_v02_schema(
    v02_validator: jsonschema.Draft202012Validator,
) -> None:
    c_ahu_supply = mep_connector(
        (1600, 2000, 1100),
        id="supply_out",
        direction=(1, 0, 0),
        domain="hvac",
        shape="rectangular",
        width_mm=400,
        height_mm=250,
        flow_direction="out",
        connected_to="mep/duct/rect_01",
    )
    c_duct_in = mep_connector(
        (1600, 2000, 1100),
        id="inlet",
        direction=(-1, 0, 0),
        domain="hvac",
        shape="rectangular",
        width_mm=400,
        height_mm=250,
        flow_direction="in",
        connected_to="mep/equip/ahu_01",
    )

    s = Scene("unit:all-mep-builders", units="mm", guardrail=True, strict_guardrail=True)
    res = (
        s.add_level("level/L01", 0, name="Level 1")
        .add_mep_equipment(
            "mep/equip/ahu_01",
            (1000, 2000, 0),
            level="Level 1",
            family_name="AHU-Standard",
            type_name="AHU-2500",
            category="OST_MechanicalEquipment",
            system_type="Supply Air",
            width_mm=1200,
            depth_mm=800,
            height_mm=1400,
            rotation_deg=0.0,
            connectors=[c_ahu_supply],
            name="AHU-01",
            parameters={"Mark": "AHU-01"},
        )
        .add_duct(
            "mep/duct/rect_01",
            (1600, 2000, 1100),
            (5600, 2000, 1100),
            level="Level 1",
            # Omitted width_mm/height_mm -> geometry-defaults.json (400 / 250)
            system_type="Supply Air",
            type_name="Rectangular Duct",
            insulation_mm=20.0,
            insulation_type="Acoustic Wrap",
            connectors=[c_duct_in],
        )
        .add_duct(
            "mep/duct/round_01",
            (1000, 3500, 2800),
            (5600, 3500, 2800),
            level="Level 1",
            shape="round",
            # Omitted diameter_mm -> geometry-defaults.json (315)
            system_type="Exhaust Air",
        )
        .add_pipe(
            "mep/pipe/sanitary_01",
            (1000, 4500, 2600),
            (5600, 4500, 2646),
            level="Level 1",
            diameter_mm=100.0,
            system_type="Sanitary",
            type_name="PVC-U",
            insulation_mm=25.0,
            insulation_type="Elastomeric",
            slope=0.01,
        )
        .add_cable_tray(
            "mep/tray/power_01",
            (1000, 5500, 2900),
            (5600, 5500, 2900),
            level="Level 1",
            system_type="Power",
            service_type="Feeder",
            type_name="Ladder Tray",
        )
        .add_conduit(
            "mep/conduit/em_01",
            (1000, 6200, 2950),
            (5600, 6200, 2950),
            level="Level 1",
            system_type="Emergency Lighting",
            type_name="EMT",
        )
    )
    assert res is s  # fluent chaining

    doc = s.to_dict()
    assert doc["schema_version"] == "0.2"
    _assert_valid_v02(doc, v02_validator)

    by_key = {el["sync_key"]: el for el in doc["elements"]}
    assert by_key["mep/duct/rect_01"]["width_mm"] == 400.0
    assert by_key["mep/duct/rect_01"]["height_mm"] == 250.0
    assert by_key["mep/duct/round_01"]["diameter_mm"] == 315.0
    assert "width_mm" not in by_key["mep/duct/round_01"]
    assert by_key["mep/pipe/sanitary_01"]["slope"] == 0.01
    assert by_key["mep/pipe/sanitary_01"]["insulation_mm"] == 25.0
    assert by_key["mep/tray/power_01"]["width_mm"] == 300.0
    assert by_key["mep/tray/power_01"]["height_mm"] == 100.0
    assert by_key["mep/conduit/em_01"]["diameter_mm"] == 32.0


# ---------------------------------------------------------------------------
# 3. Structural clashes (beam, column, wall, floor), insulation & rollback
# ---------------------------------------------------------------------------


def test_mep_piercing_beam_column_and_insulation_clash_rollback() -> None:
    s = Scene("unit:mep-struct-clash", units="mm", guardrail=True, strict_guardrail=True)
    s.add_level("level/L01", 0, name="Level 1")
    s.add_level("level/L02", 3600, name="Level 2")
    s.add_beam("struct/beam/B1", (4000, 0, 3400), (4000, 8000, 3400), level="Level 2", type_name="300x450mm")
    s.add_column("struct/col/C1", (2500, 4000, 0), level="Level 1", height=3400, type_name="400 x 400mm")
    s.add_wall("struct/wall/W1", (7000, 0, 0), (7000, 6000, 0), level="Level 1", height=3400)

    count_before = len(s.elements)

    # 1. Duct piercing beam mid-span (beam z: 2950..3400) -> CLASH_3D + clean rollback
    with pytest.raises(GuardrailError) as exc_beam:
        s.add_duct("mep/duct/hit_beam", (1000, 2000, 3100), (6000, 2000, 3100), level="Level 1")
    assert any(e["code"] == "CLASH_3D" and e.get("other_sync_key") == "struct/beam/B1" for e in exc_beam.value.errors)
    assert len(s.elements) == count_before
    assert "mep/duct/hit_beam" not in [el["sync_key"] for el in s.elements]

    # Same sync_key can be reused immediately once lowered below beam soffit (z=2750 -> top 2875 < 2950)
    s.add_duct("mep/duct/hit_beam", (1000, 2000, 2750), (6000, 2000, 2750), level="Level 1")
    assert len(s.elements) == count_before + 1
    assert s.last_guardrail_report is not None and s.last_guardrail_report["ok"] is True

    # 2. Pipe piercing column -> CLASH_3D + clean rollback
    with pytest.raises(GuardrailError) as exc_col:
        s.add_pipe("mep/pipe/hit_col", (1000, 4000, 2400), (3500, 4000, 2400), level="Level 1", diameter_mm=100)
    assert any(e["code"] == "CLASH_3D" and e.get("other_sync_key") == "struct/col/C1" for e in exc_col.value.errors)
    assert "mep/pipe/hit_col" not in [el["sync_key"] for el in s.elements]

    # 3. Cable tray piercing wall -> CLASH_3D
    with pytest.raises(GuardrailError) as exc_wall:
        s.add_cable_tray("mep/tray/hit_wall", (6000, 3000, 2500), (8000, 3000, 2500), level="Level 1")
    assert any(e["code"] == "CLASH_3D" and e.get("other_sync_key") == "struct/wall/W1" for e in exc_wall.value.errors)

    # 4. Insulation thickness counts toward Z/XY footprint:
    # Beam soffit = 2950mm. Pipe center at 2885mm, diameter=100mm (bare top = 2935mm -> 15mm clear)
    # With insulation_mm=40 -> insulated top = 2975mm -> penetrates beam by 25mm (>15mm) -> CLASH_3D!
    with pytest.raises(GuardrailError) as exc_ins:
        s.add_pipe(
            "mep/pipe/insulated_hit",
            (1000, 6000, 2885),
            (6000, 6000, 2885),
            level="Level 1",
            diameter_mm=100,
            insulation_mm=40,
        )
    assert any(e["code"] == "CLASH_3D" and e.get("other_sync_key") == "struct/beam/B1" for e in exc_ins.value.errors)

    # Without insulation it clears cleanly
    s.add_pipe(
        "mep/pipe/insulated_hit",
        (1000, 6000, 2885),
        (6000, 6000, 2885),
        level="Level 1",
        diameter_mm=100,
        insulation_mm=0,
    )
    assert s.last_guardrail_report is not None and s.last_guardrail_report["ok"] is True

    # 5. Short MEP curve (< 5 mm) raises SHORT_SEGMENT
    with pytest.raises(GuardrailError) as exc_short:
        s.add_conduit("mep/conduit/tiny", (0, 0, 2500), (3.0, 0, 2500), level="Level 1")
    assert any(e["code"] == "SHORT_SEGMENT" for e in exc_short.value.errors)


# ---------------------------------------------------------------------------
# 4. Smart MEP joint exclusions vs mid-span crossings
# ---------------------------------------------------------------------------


def test_mep_elbow_tee_and_ahu_nozzle_excluded_while_midspan_cross_clashes() -> None:
    s = Scene("unit:mep-joints", units="mm", guardrail=True, strict_guardrail=True)
    s.add_level("level/L01", 0, name="Level 1")

    # AHU centered at (1000, 3000, 0), width=1200 (x: 400..1600), depth=800 (y: 2600..3400), height=1400
    s.add_mep_equipment(
        "mep/equip/ahu_01",
        (1000, 3000, 0),
        level="Level 1",
        width_mm=1200,
        depth_mm=800,
        height_mm=1400,
        connectors=[
            mep_connector((1600, 3000, 900), id="out_1", domain="piping", shape="round", diameter_mm=100),
        ],
    )

    # 1. Pipe starting at AHU nozzle (slightly socketed inside face at x=1560) -> excluded!
    s.add_pipe("mep/pipe/main_01", (1560, 3000, 900), (6000, 3000, 900), level="Level 1", diameter_mm=100)
    rep_ahu = s.last_guardrail_report
    assert rep_ahu is not None and rep_ahu["ok"] is True
    assert rep_ahu["excluded_joints"] >= 1

    # 2. Connected 90-degree pipe elbow at (6000, 3000, 900) -> excluded!
    s.add_pipe("mep/pipe/elbow_02", (6000, 3000, 900), (6000, 7000, 900), level="Level 1", diameter_mm=100)
    rep_elbow = s.last_guardrail_report
    assert rep_elbow is not None and rep_elbow["ok"] is True
    assert rep_elbow["excluded_joints"] >= 1

    # 3. 3-way tee branch taking off mid-span of main_01 at (3500, 3000, 900) -> excluded!
    s.add_pipe("mep/pipe/tee_branch_01", (3500, 3000, 900), (3500, 5500, 900), level="Level 1", diameter_mm=80)
    rep_tee = s.last_guardrail_report
    assert rep_tee is not None and rep_tee["ok"] is True
    assert rep_tee["excluded_joints"] >= 1

    # 4. Mid-span crossing of two unjoined pipes at same Z=900 MUST raise CLASH_3D!
    with pytest.raises(GuardrailError) as exc_cross:
        s.add_pipe("mep/pipe/bad_cross", (4500, 1000, 900), (4500, 5000, 900), level="Level 1", diameter_mm=100)
    assert any(
        e["code"] == "CLASH_3D" and e.get("other_sync_key") == "mep/pipe/main_01"
        for e in exc_cross.value.errors
    )
    assert "mep/pipe/bad_cross" not in [el["sync_key"] for el in s.elements]

    # 5. Pipe piercing straight through AHU mid-span MUST raise CLASH_3D!
    with pytest.raises(GuardrailError) as exc_ahu_pierce:
        s.add_pipe("mep/pipe/bad_ahu_pierce", (0, 3000, 700), (3000, 3000, 700), level="Level 1", diameter_mm=100)
    assert any(
        e["code"] == "CLASH_3D" and e.get("other_sync_key") == "mep/equip/ahu_01"
        for e in exc_ahu_pierce.value.errors
    )

    # 6. Explicit connectors[*].connected_to excludes connected pair even with custom offset
    s.add_pipe(
        "mep/pipe/explicit_a",
        (0, 8000, 2000),
        (3000, 8000, 2000),
        level="Level 1",
        diameter_mm=100,
    )
    s.add_pipe(
        "mep/pipe/explicit_b",
        (2850, 7950, 2000),
        (5000, 7950, 2000),
        level="Level 1",
        diameter_mm=100,
        connectors=[mep_connector((2850, 7950, 2000), connected_to="mep/pipe/explicit_a")],
    )
    assert s.last_guardrail_report is not None and s.last_guardrail_report["ok"] is True
    assert s.last_guardrail_report["excluded_joints"] >= 1


# ---------------------------------------------------------------------------
# 5. Obstacle-aware incremental MEP router (route_mep_path)
# ---------------------------------------------------------------------------


def test_route_mep_path_ducks_under_beam_and_jogs_around_column(
    v02_validator: jsonschema.Draft202012Validator,
) -> None:
    frozen = _make_frozen_structural_bay()
    s = Scene(
        "patch:mep-routed",
        units="mm",
        guardrail=True,
        base_scene=frozen,
        strict_guardrail=True,
    )

    # Case A: Rectangular supply duct (400x250mm) at Z=3150 hits hanging concrete beam B_hang
    # (x: 4850..5150, z: 2950..3400) with slab/L02 above (z: 3400..3600).
    # Router MUST drop UNDER the beam soffit (z <= 2950 - 125 - 50 = 2775)!
    duct_keys = s.route_mep_path(
        "mep/duct/supply_trunk",
        [(1000, 2000, 3150), (9000, 2000, 3150)],
        kind="duct",
        level="Level 1",
        clearance_mm=50.0,
        width_mm=400.0,
        height_mm=250.0,
        system_type="Supply Air",
    )
    assert len(duct_keys) == 5
    assert duct_keys == [f"mep/duct/supply_trunk/seg_{i:02d}" for i in range(1, 6)]

    by_key = {el["sync_key"]: el for el in s.elements}
    duct_segs = [by_key[k] for k in duct_keys]

    # Verify bypass drops below beam soffit (2950 - 125 - 50 = 2775)
    min_duct_z = min(min(seg["curve"]["start"][2], seg["curve"]["end"][2]) for seg in duct_segs)
    assert min_duct_z <= 2775.0 + 1e-3
    # Verify start & end match requested waypoints and every consecutive elbow shares exact node + connected_to
    assert duct_segs[0]["curve"]["start"] == [1000.0, 2000.0, 3150.0]
    assert duct_segs[-1]["curve"]["end"] == [9000.0, 2000.0, 3150.0]
    for i in range(len(duct_segs) - 1):
        assert duct_segs[i]["curve"]["end"] == duct_segs[i + 1]["curve"]["start"]
        end_conn = next(c for c in duct_segs[i]["connectors"] if c["id"] == "end")
        start_conn = next(c for c in duct_segs[i + 1]["connectors"] if c["id"] == "start")
        assert end_conn["connected_to"] == duct_segs[i + 1]["sync_key"]
        assert start_conn["connected_to"] == duct_segs[i]["sync_key"]

    # Case B: Chilled water pipe (diameter 100mm) at Y=6000, Z=2200 hits full-height concrete column C_mid
    # (x: 4800..5200, y: 5800..6200, z: 0..3400).
    # Router MUST jog LATERALLY AROUND the column in XY (|y - 6000| >= 200 + 50 + 50 = 300mm) at Z=2200!
    pipe_keys = s.route_mep_path(
        "mep/pipe/chw_main",
        [(1000, 6000, 2200), (9000, 6000, 2200)],
        kind="pipe",
        level="Level 1",
        clearance_mm=50.0,
        diameter_mm=100.0,
        system_type="Hydronic Supply",
    )
    assert len(pipe_keys) == 5
    assert pipe_keys == [f"mep/pipe/chw_main/seg_{i:02d}" for i in range(1, 6)]

    by_key = {el["sync_key"]: el for el in s.elements}
    pipe_segs = [by_key[k] for k in pipe_keys]

    # Constant elevation Z=2200, lateral detour clear of column by >= 300mm
    for seg in pipe_segs:
        assert seg["curve"]["start"][2] == pytest.approx(2200.0, abs=0.1)
        assert seg["curve"]["end"][2] == pytest.approx(2200.0, abs=0.1)
    max_lat_offset = max(
        max(abs(seg["curve"]["start"][1] - 6000.0), abs(seg["curve"]["end"][1] - 6000.0))
        for seg in pipe_segs
    )
    assert max_lat_offset >= 300.0 - 1e-3
    assert pipe_segs[0]["curve"]["start"] == [1000.0, 6000.0, 2200.0]
    assert pipe_segs[-1]["curve"]["end"] == [9000.0, 6000.0, 2200.0]
    for i in range(len(pipe_segs) - 1):
        assert pipe_segs[i]["curve"]["end"] == pipe_segs[i + 1]["curve"]["start"]

    # Entire routed Scene validates cleanly against schema/scene-ir.v0.2.json
    doc = s.to_dict()
    assert doc["schema_version"] == "0.2"
    _assert_valid_v02(doc, v02_validator)

    # Re-verify every emitted segment has 0 clashes against frozen base + all other segments
    verifier = Scene("verify:routed", units="mm", guardrail=True, base_scene=frozen, strict_guardrail=True)
    for el in doc["elements"]:
        verifier._add(dict(el))
    assert len(verifier.elements) == len(duct_keys) + len(pipe_keys)


def test_route_mep_path_picks_open_side_around_wall_and_rolls_back_when_blocked() -> None:
    s = Scene("unit:route-asymmetric", units="mm", guardrail=True, strict_guardrail=True)
    s.add_level("level/L01", 0, name="Level 1")
    # Column at (5000, 5000) (400x400 -> y: 4800..5200)
    s.add_column("struct/col/C1", (5000, 5000, 0), level="Level 1", height=3400, type_name="400 x 400mm")
    # Blocking wall right on the +Y side of the column (y=5350, thick 200 -> y: 5250..5450)
    s.add_wall("struct/wall/block_pos_y", (3000, 5350, 0), (7000, 5350, 0), level="Level 1", height=3400)

    # Pipe running along Y=5000, Z=2000 cannot jog +Y (hits wall), so MUST choose -Y side (y <= 4700)!
    keys = s.route_mep_path(
        "mep/pipe/asym",
        [(1000, 5000, 2000), (9000, 5000, 2000)],
        kind="pipe",
        level="Level 1",
        clearance_mm=50.0,
        diameter_mm=100.0,
    )
    by_key = {el["sync_key"]: el for el in s.elements}
    min_y = min(min(by_key[k]["curve"]["start"][1], by_key[k]["curve"]["end"][1]) for k in keys)
    assert min_y <= 4700.0 + 1e-3

    # Impossible route with tiny detour bounds MUST raise GuardrailError and roll back all segments!
    count_before = len(s.elements)
    with pytest.raises(GuardrailError) as exc_fail:
        s.route_mep_path(
            "mep/pipe/impossible",
            [(1000, 5000, 1500), (9000, 5000, 1500)],
            kind="pipe",
            level="Level 1",
            max_detour_z_mm=100.0,
            max_detour_xy_mm=100.0,
            diameter_mm=100.0,
        )
    assert any(e["code"] == "MEP_ROUTING_FAILED" for e in exc_fail.value.errors)
    assert len(s.elements) == count_before
    assert not any(el["sync_key"].startswith("mep/pipe/impossible") for el in s.elements)


# ---------------------------------------------------------------------------
# 6. Example IR v0.2 file validation & zero-clash guardrail verification
# ---------------------------------------------------------------------------


def test_examples_mep_routing_ir_validates_and_is_clash_free(
    v02_validator: jsonschema.Draft202012Validator,
) -> None:
    assert MEP_EXAMPLE_PATH.is_file(), f"Missing {MEP_EXAMPLE_PATH}"
    doc = json.loads(MEP_EXAMPLE_PATH.read_text(encoding="utf-8"))
    assert doc["schema_version"] == "0.2"
    assert doc["units"] == "mm"
    _assert_valid_v02(doc, v02_validator)

    kinds = {el["kind"] for el in doc["elements"]}
    assert {"level", "column", "beam", "mep_equipment", "duct", "pipe", "cable_tray", "conduit"}.issubset(kinds)

    # Verify pipe carries slope=0.01 and insulation_mm=25
    pipes = [el for el in doc["elements"] if el["kind"] == "pipe"]
    assert any(
        math.isclose(p.get("slope", 0.0), 0.01, abs_tol=1e-6)
        and math.isclose(p.get("insulation_mm", 0.0), 25.0, abs_tol=1e-6)
        for p in pipes
    )

    # Load entire example through strict guardrail -> 0 clashes!
    s = Scene("verify:example", units=doc["units"], guardrail=True, strict_guardrail=True, schema_version="0.2")
    for el in doc["elements"]:
        s._add(dict(el))
    assert len(s.elements) == len(doc["elements"])
