"""Unit tests for the pure-Python incremental spawn guardrail in bimpipe_py (ARC-52)."""

from __future__ import annotations

import json
import subprocess
from pathlib import Path
from typing import Any

import pytest

from bimpipe_py import (
    GuardrailError,
    GuardrailFinding,
    GuardrailReport,
    Scene,
    line,
    poly_loop,
    rect_loop,
)


def _make_frozen_200_scene(units: str = "mm") -> dict[str, Any]:
    """Build a realistic 200+ element frozen base Scene/BIM IR v0.1 grid (walls, columns, slabs)."""
    scale = 1000.0 if units == "mm" else 1.0
    s = Scene("frozen:base-200", units=units, guardrail=False)
    s.add_level("level/L01", 0.0 * scale, name="L01")
    s.add_level("level/L02", 3.6 * scale, name="L02")

    # 10x10 bay grid (100 columns + 100 exterior/interior walls + 10 slabs = 210+ elements)
    bay = 6.0 * scale
    for gx in range(10):
        for gy in range(10):
            x = gx * bay
            y = gy * bay
            s.add_column(
                f"base/col/{gx}_{gy}",
                (x, y, 0.0),
                level="L01",
                height=3.4 * scale,
                type_name="400 x 400mm",
            )
            # Add a wall along X on every bay segment (100 walls, offset clear of columns)
            s.add_wall(
                f"base/wall/{gx}_{gy}",
                (x + 0.5 * scale, y + 3.0 * scale, 0.0),
                (x + 5.5 * scale, y + 3.0 * scale, 0.0),
                level="L01",
                height=3.4 * scale,
                type_name="Generic - 200mm",
            )
    for gx in range(10):
        s.add_floor(
            f"base/slab/{gx}",
            rect_loop(gx * bay, 0.0, bay, 10.0 * bay, z=0.0),
            level="L01",
            type_name="Generic - 200mm",
        )
    assert len(s.elements) >= 210
    return s.to_dict()


# ---------------------------------------------------------------------------
# 1. Wall joints (L-corner, T-junction) vs parallel overlap & X-crossing
# ---------------------------------------------------------------------------


def test_wall_l_corner_and_t_junction_excluded_while_parallel_and_x_clash() -> None:
    s = Scene("unit:wall-joints", units="mm", guardrail=True, strict_guardrail=True)
    s.add_level("level/L01", 0, name="L01")

    # Base exterior south wall
    s.add_wall("wall/south", (0, 0, 0), (10000, 0, 0), level="L01", height=3000)
    assert s.last_guardrail_report is not None
    assert s.last_guardrail_report["ok"] is True

    # L-corner east wall meeting south wall at (10000, 0)
    s.add_wall("wall/east", (10000, 0, 0), (10000, 6000, 0), level="L01", height=3000)
    rep_l = s.last_guardrail_report
    assert rep_l is not None
    assert rep_l["ok"] is True
    assert rep_l["status"] == "ok"
    assert rep_l["errors"] == []
    assert rep_l["excluded_joints"] >= 1

    # Interior T-junction partition abutting south wall at mid-span (5000, 0)
    s.add_wall("wall/part_t", (5000, 0, 0), (5000, 4000, 0), level="L01", height=3000)
    rep_t = s.last_guardrail_report
    assert rep_t is not None
    assert rep_t["ok"] is True
    assert rep_t["errors"] == []
    assert rep_t["excluded_joints"] >= 1

    # Parallel overlapping wall (shifted 80mm laterally -> 120mm overlap > 15mm) MUST raise
    with pytest.raises(GuardrailError) as exc_par:
        s.add_wall("wall/parallel_bad", (1000, 80, 0), (4000, 80, 0), level="L01", height=3000)
    assert any(e["code"] == "CLASH_3D" for e in exc_par.value.errors)
    assert any(e.get("other_sync_key") == "wall/south" for e in exc_par.value.errors)
    assert "wall/south" in str(exc_par.value)
    assert "wall/parallel_bad" not in [el["sync_key"] for el in s.elements]

    # X-crossing wall piercing straight across wall/part_t MUST raise
    with pytest.raises(GuardrailError) as exc_x:
        s.add_wall("wall/x_cross_bad", (2000, 2000, 0), (8000, 2000, 0), level="L01", height=3000)
    assert any(e["code"] == "CLASH_3D" for e in exc_x.value.errors)
    assert any(e.get("other_sync_key") == "wall/part_t" for e in exc_x.value.errors)
    assert "wall/x_cross_bad" not in [el["sync_key"] for el in s.elements]


def test_ignore_construction_joints_false_flags_l_corner() -> None:
    s = Scene(
        "unit:no-joint-exclusions",
        units="mm",
        guardrail=True,
        strict_guardrail=True,
        ignore_construction_joints=False,
    )
    s.add_level("level/L01", 0, name="L01")
    s.add_wall("wall/south", (0, 0, 0), (6000, 0, 0), level="L01", height=3000)
    with pytest.raises(GuardrailError) as exc:
        s.add_wall("wall/east", (6000, 0, 0), (6000, 6000, 0), level="L01", height=3000)
    assert exc.value.report["excluded_joints"] == 0
    assert any(e["code"] == "CLASH_3D" for e in exc.value.errors)


# ---------------------------------------------------------------------------
# 2. Beam end-bearing on column/wall vs beam piercing mid-span
# ---------------------------------------------------------------------------


def test_beam_end_bearing_excluded_and_midspan_pierce_raises() -> None:
    s = Scene("unit:beam-bearing", units="mm", guardrail=True, strict_guardrail=True)
    s.add_level("level/L01", 0, name="L01")
    s.add_level("level/L02", 3600, name="L02")

    s.add_column("col/C1", (0, 4000, 0), level="L01", top_level="L02", type_name="400 x 400mm")
    s.add_column("col/C2", (6000, 4000, 0), level="L01", top_level="L02", type_name="400 x 400mm")

    # Beam bearing cleanly at both column ends -> excluded (>= 2 joints)
    s.add_beam("beam/B_clean", (0, 4000, 3600), (6000, 4000, 3600), level="L02", type_name="300x450mm")
    rep = s.last_guardrail_report
    assert rep is not None
    assert rep["ok"] is True
    assert rep["excluded_joints"] >= 2

    # Add a center partition wall that a beam will pierce mid-span
    s.add_wall("wall/center", (3000, 0, 0), (3000, 3000, 0), level="L01", height=3600)

    # Beam ending on the wall -> end-bearing excluded
    s.add_beam("beam/B_wall_end", (3000, 1500, 3600), (8000, 1500, 3600), level="L02")
    assert s.last_guardrail_report is not None
    assert s.last_guardrail_report["ok"] is True
    assert s.last_guardrail_report["excluded_joints"] >= 1

    # Beam piercing mid-span straight through wall/center MUST raise GuardrailError
    with pytest.raises(GuardrailError) as exc:
        s.add_beam("beam/B_pierce", (1000, 1000, 2400), (5000, 1000, 2400), level="L02")
    assert any(e["code"] == "CLASH_3D" for e in exc.value.errors)
    assert any(e.get("other_sync_key") == "wall/center" for e in exc.value.errors)
    assert "beam/B_pierce" not in [el["sync_key"] for el in s.elements]

    # Beam piercing mid-span through col/C2 MUST also raise GuardrailError
    with pytest.raises(GuardrailError) as exc_col:
        s.add_beam("beam/B_pierce_col", (3000, 4000, 2400), (9000, 4000, 2400), level="L02")
    assert any(e["code"] == "CLASH_3D" and e.get("other_sync_key") == "col/C2" for e in exc_col.value.errors)


# ---------------------------------------------------------------------------
# 3. Hosted door / window exclusion & flush Z contact
# ---------------------------------------------------------------------------


def test_hosted_door_and_window_inside_host_wall_excluded() -> None:
    s = Scene("unit:hosted", units="mm", guardrail=True, strict_guardrail=True)
    s.add_level("level/L01", 0, name="L01")
    s.add_wall("wall/south", (0, 0, 0), (8000, 0, 0), level="L01", height=3000)

    # Hosted door at floor level
    s.add_family_instance(
        "door/D1",
        family_name="Single-Flush",
        type_name="900x2100mm",
        location=(2500, 0, 0),
        level="L01",
        host_sync_key="wall/south",
    )
    rep_d = s.last_guardrail_report
    assert rep_d is not None
    assert rep_d["ok"] is True
    assert rep_d["excluded_joints"] >= 1
    assert rep_d["warnings"] == []

    # Hosted window at sill height Z=900mm (must neither clash nor emit FLOATING_ELEMENT!)
    s.add_family_instance(
        "win/W1",
        family_name="Fixed-Window",
        type_name="1200x1500mm",
        location=(5500, 0, 900),
        level="L01",
        host_sync_key="wall/south",
    )
    rep_w = s.last_guardrail_report
    assert rep_w is not None
    assert rep_w["ok"] is True
    assert rep_w["excluded_joints"] >= 1
    assert rep_w["warnings"] == []


def test_flush_z_contact_slab_and_column_excluded() -> None:
    s = Scene("unit:flush-z", units="mm", guardrail=True, strict_guardrail=True)
    s.add_level("level/L01", 0, name="L01")
    s.add_level("level/L02", 3600, name="L02")

    s.add_floor("slab/L01", rect_loop(0, 0, 10000, 8000, z=0), level="L01", type_name="Generic - 200mm")
    # Column sits flush on slab/L01 (z=0..3400)
    s.add_column("col/C1", (2000, 2000, 0), level="L01", height=3400)
    assert s.last_guardrail_report is not None
    assert s.last_guardrail_report["ok"] is True
    assert s.last_guardrail_report["excluded_joints"] >= 1

    # Overhead slab at L02 (z=3400..3600) sits flush atop col/C1 (z=0..3400)
    s.add_floor("slab/L02", rect_loop(0, 0, 10000, 8000, z=3600), level="L02", type_name="Generic - 200mm")
    assert s.last_guardrail_report is not None
    assert s.last_guardrail_report["ok"] is True
    assert s.last_guardrail_report["excluded_joints"] >= 1


# ---------------------------------------------------------------------------
# 4. Duplicate overlap & clean rollback allowing same sync_key reuse
# ---------------------------------------------------------------------------


def test_duplicate_wall_raises_and_rolls_back_cleanly() -> None:
    s = Scene("unit:dup-rollback", units="mm", guardrail=True, strict_guardrail=True)
    s.add_level("level/L01", 0, name="L01")
    s.add_wall("wall/south", (0, 0, 0), (8000, 0, 0), level="L01", height=3000)

    count_before = len(s.elements)
    with pytest.raises(GuardrailError) as exc:
        s.add_wall("wall/north", (0, 0, 0), (8000, 0, 0), level="L01", height=3000)

    assert exc.value.sync_key == "wall/north"
    assert any(e["code"] == "DUPLICATE_OVERLAP" for e in exc.value.errors)
    assert any(e.get("other_sync_key") == "wall/south" for e in exc.value.errors)
    assert "DUPLICATE_OVERLAP" in str(exc.value)
    assert "wall/south" in str(exc.value)

    # Verify rollback: element NOT left in scene.elements or _seen_keys
    assert len(s.elements) == count_before
    assert "wall/north" not in [el["sync_key"] for el in s.elements]

    # Same sync_key can immediately be re-added after fixing its position!
    s.add_wall("wall/north", (0, 6000, 0), (8000, 6000, 0), level="L01", height=3000)
    assert len(s.elements) == count_before + 1
    assert s.last_guardrail_report is not None
    assert s.last_guardrail_report["ok"] is True


# ---------------------------------------------------------------------------
# 5. Short segment (< 5 mm)
# ---------------------------------------------------------------------------


def test_short_segment_raises_guardrail_error() -> None:
    s = Scene("unit:short-seg", units="mm", guardrail=True, strict_guardrail=True)
    s.add_level("level/L01", 0, name="L01")

    with pytest.raises(GuardrailError) as exc:
        s.add_wall("wall/tiny", (0, 0, 0), (3.0, 0, 0), level="L01", height=3000)

    assert any(e["code"] == "SHORT_SEGMENT" for e in exc.value.errors)
    err = next(e for e in exc.value.errors if e["code"] == "SHORT_SEGMENT")
    assert err["metrics"]["length_mm"] == 3.0
    assert err.get("hint")
    assert "wall/tiny" not in [el["sync_key"] for el in s.elements]

    # Short column (< 5 mm) also rejected
    with pytest.raises(GuardrailError) as exc_col:
        s.add_column("col/tiny", (2000, 2000, 0), level="L01", height=2.0)
    assert any(e["code"] == "SHORT_SEGMENT" for e in exc_col.value.errors)


# ---------------------------------------------------------------------------
# 6. Unclosed / sloppy / degenerate slab loops
# ---------------------------------------------------------------------------


def test_unclosed_and_degenerate_slab_loops_raise() -> None:
    s = Scene("unit:unclosed-loop", units="mm", guardrail=True, strict_guardrail=True)
    s.add_level("level/L01", 0, name="L01")

    # 1) Curve loop with 5 mm closure gap between final end and first start
    sloppy_boundary = [
        line((0, 0, 0), (5000, 0, 0)),
        line((5000, 0, 0), (5000, 4000, 0)),
        line((5000, 4000, 0), (0, 4000, 0)),
        line((0, 4000, 0), (5, 0, 0)),  # 5 mm gap from (0, 0, 0)!
    ]
    with pytest.raises(GuardrailError) as exc_gap:
        s.add_floor("slab/gap5mm", sloppy_boundary, level="L01")
    err_gap = next(e for e in exc_gap.value.errors if e["code"] == "UNCLOSED_LOOP")
    assert err_gap["metrics"]["gap_mm"] == pytest.approx(5.0, abs=0.1)
    assert "slab/gap5mm" not in [el["sync_key"] for el in s.elements]

    # 2) Fewer than 3 distinct points
    two_seg_boundary = [
        line((0, 0, 0), (5000, 0, 0)),
        line((5000, 0, 0), (0, 0, 0)),
    ]
    with pytest.raises(GuardrailError) as exc_few:
        s.add_floor("slab/too_few", two_seg_boundary, level="L01")
    assert any(e["code"] == "UNCLOSED_LOOP" for e in exc_few.value.errors)

    # 3) Raw vertex list with sloppy 5mm closing gap (via check_incremental)
    raw_elem = {
        "sync_key": "slab/raw_sloppy",
        "kind": "floor",
        "level": "L01",
        "boundary": [[0, 0, 0], [5000, 0, 0], [5000, 4000, 0], [0, 4000, 0], [5, 0, 0]],
    }
    raw_rep = s.check_incremental(raw_elem)
    assert raw_rep["ok"] is False
    assert any(e["code"] == "UNCLOSED_LOOP" for e in raw_rep["errors"])

    # 4) Degenerate collinear 3-vertex closed loop
    collinear = poly_loop([(0, 0, 0), (2000, 0, 0), (5000, 0, 0)])
    with pytest.raises(GuardrailError) as exc_deg:
        s.add_floor("slab/collinear", collinear, level="L01")
    assert any(e["code"] in ("DEGENERATE_LOOP", "UNCLOSED_LOOP") for e in exc_deg.value.errors)


# ---------------------------------------------------------------------------
# 7. Floating element warning (never blocks in strict_guardrail=True)
# ---------------------------------------------------------------------------


def test_floating_wall_warns_without_raising_in_strict_mode() -> None:
    s = Scene("unit:floating", units="mm", guardrail=True, strict_guardrail=True)
    s.add_level("level/L01", 0, name="L01")
    s.add_level("level/L02", 3600, name="L02")

    # Wall floating at Z=500mm with base_offset=0 -> warning only, NOT raised!
    s.add_wall("wall/float", (0, 0, 500), (5000, 0, 500), level="L01", height=3000)
    assert any(el["sync_key"] == "wall/float" for el in s.elements)
    rep = s.last_guardrail_report
    assert rep is not None
    assert rep["ok"] is True
    assert rep["status"] == "warn"
    assert rep["errors"] == []
    assert any(w["code"] == "FLOATING_ELEMENT" for w in rep["warnings"])
    assert any(f["code"] == "FLOATING_ELEMENT" for f in s.guardrail_findings)

    # Explicit base_offset matching the Z elevation explains it -> no warning
    s.add_wall("wall/intentional_offset", (0, 5000, 500), (5000, 5000, 500), level="L01", base_offset=500, height=2500)
    assert s.last_guardrail_report is not None
    assert s.last_guardrail_report["status"] == "ok"
    assert s.last_guardrail_report["warnings"] == []

    # Undeclared level name -> FLOATING_ELEMENT warning, still does not raise
    s.add_wall("wall/bad_level", (0, 9000, 0), (5000, 9000, 0), level="L99_UNKNOWN", height=3000)
    assert s.last_guardrail_report is not None
    assert s.last_guardrail_report["ok"] is True
    assert any(w["code"] == "FLOATING_ELEMENT" for w in s.last_guardrail_report["warnings"])


# ---------------------------------------------------------------------------
# 8. Frozen 200-element base_scene (dict & .ir.json file) + latency < 50ms
# ---------------------------------------------------------------------------


@pytest.mark.parametrize("as_file", [False, True])
def test_frozen_200_element_base_scene_pierce_and_speed(tmp_path: Path, as_file: bool) -> None:
    base_doc = _make_frozen_200_scene(units="mm")
    base_arg: dict[str, Any] | Path
    if as_file:
        p = tmp_path / "frozen_base.ir.json"
        p.write_text(json.dumps(base_doc), encoding="utf-8")
        base_arg = p
    else:
        base_arg = base_doc

    s = Scene("patch:floor01", units="mm", guardrail=True, base_scene=base_arg, strict_guardrail=True)

    # Piercing beam straight through base/wall/3_4 at (21000, 27000, 2000) -> MUST raise!
    # base/wall/3_4 runs from (18500, 27000) to (23500, 27000), height 3400
    with pytest.raises(GuardrailError) as exc:
        s.add_beam("beam/pierce_base", (21000, 25000, 2000), (21000, 29000, 2000), level="L02")

    assert any(e["code"] == "CLASH_3D" for e in exc.value.errors)
    assert any(e.get("other_sync_key") == "base/wall/3_4" for e in exc.value.errors)
    assert "base/wall/3_4" in str(exc.value)
    assert "Hint:" in str(exc.value)
    assert exc.value.report["elapsed_ms"] < 50.0

    # Cleanly routed beam between grid lines clear of all base walls/columns -> passes fast!
    s.add_beam("beam/clean_routed", (18500, 25000, 3600), (23500, 25000, 3600), level="L02")
    rep = s.last_guardrail_report
    assert rep is not None
    assert rep["ok"] is True
    assert rep["elapsed_ms"] < 50.0

    # Updating an existing base_scene element in-place (same sync_key) must NOT self-clash!
    s.add_wall("base/wall/3_4", (18500, 27000, 0), (23400, 27000, 0), level="L01", height=3400)
    assert s.last_guardrail_report is not None
    assert s.last_guardrail_report["ok"] is True
    assert s.last_guardrail_report["elapsed_ms"] < 50.0

    # Verify JSON-serializability of report
    serialized = json.dumps(rep)
    assert json.loads(serialized)["sync_key"] == "beam/clean_routed"


# ---------------------------------------------------------------------------
# 9. Backwards compatibility: Scene(guardrail=False) preserves legacy behavior
# ---------------------------------------------------------------------------


def test_guardrail_false_preserves_legacy_behavior() -> None:
    s = Scene("unit:legacy", units="mm", guardrail=False)
    s.add_level("level/L01", 0, name="L01")
    # Overlapping duplicate wall, micro-segment, unclosed boundary, floating wall:
    # NONE should raise when guardrail=False!
    s.add_wall("wall/a", (0, 0, 0), (5000, 0, 0), level="L01", height=3000)
    s.add_wall("wall/a_dup", (0, 0, 0), (5000, 0, 0), level="L01", height=3000)
    s.add_wall("wall/micro", (0, 0, 0), (1, 0, 0), level="L01", height=3000)
    s.add_floor("slab/open", [line((0, 0, 0), (5000, 0, 0)), line((5000, 0, 0), (5000, 5000, 0))], level="L01")
    assert len(s.elements) == 5
    assert s.last_guardrail_report is None
    assert s.guardrail_findings == []


# ---------------------------------------------------------------------------
# 10. Catalog thickness hints, 2D SAT diagonal walls, concave slab & Rust helper
# ---------------------------------------------------------------------------


def test_catalog_thickness_hints_affect_clash_detection(tmp_path: Path) -> None:
    catalog = {
        "wall_types": [
            {"name": "Core-Shear-Wall", "thickness_mm": 400.0},
        ]
    }
    cat_path = tmp_path / "catalog.json"
    cat_path.write_text(json.dumps(catalog), encoding="utf-8")

    # Two parallel walls 300mm apart center-to-center:
    # - Without catalog: default 200mm -> 100mm clear gap -> OK
    s_default = Scene("unit:no-cat", units="mm", guardrail=True, strict_guardrail=True)
    s_default.add_wall("wall/a", (0, 0, 0), (6000, 0, 0), level="L01", height=3000, type_name="Core-Shear-Wall")
    s_default.add_wall("wall/b", (0, 300, 0), (6000, 300, 0), level="L01", height=3000, type_name="Core-Shear-Wall")
    assert s_default.last_guardrail_report is not None
    assert s_default.last_guardrail_report["ok"] is True

    # - With catalog (400mm): 100mm overlap -> CLASH_3D error!
    s_cat = Scene("unit:with-cat", units="mm", guardrail=True, catalog=cat_path, strict_guardrail=True)
    s_cat.add_wall("wall/a", (0, 0, 0), (6000, 0, 0), level="L01", height=3000, type_name="Core-Shear-Wall")
    with pytest.raises(GuardrailError) as exc:
        s_cat.add_wall("wall/b", (0, 300, 0), (6000, 300, 0), level="L01", height=3000, type_name="Core-Shear-Wall")
    err = next(e for e in exc.value.errors if e["code"] == "CLASH_3D")
    assert err["metrics"]["penetration_mm"] == pytest.approx(100.0, abs=1.0)


def test_diagonal_walls_sat_no_aabb_false_positive_and_x_is_clash_not_duplicate() -> None:
    s = Scene("unit:diag-sat", units="mm", guardrail=True, strict_guardrail=True)
    s.add_level("level/L01", 0, name="L01")

    # Two parallel 45-degree walls whose AABBs heavily overlap, but OBBs have ~150mm clear gap
    s.add_wall("wall/diag_a", (0, 0, 0), (6000, 6000, 0), level="L01", height=3000)
    s.add_wall("wall/diag_b", (500, 0, 0), (6500, 6000, 0), level="L01", height=3000)
    assert s.last_guardrail_report is not None
    assert s.last_guardrail_report["ok"] is True

    # Diagonal X-crossing wall has identical AABB to diag_a, but MUST report CLASH_3D (NOT DUPLICATE_OVERLAP!)
    with pytest.raises(GuardrailError) as exc:
        s.add_wall("wall/diag_x", (0, 6000, 0), (6000, 0, 0), level="L01", height=3000)
    codes = {e["code"] for e in exc.value.errors}
    assert "CLASH_3D" in codes
    assert "DUPLICATE_OVERLAP" not in codes


def test_concave_slab_notch_and_slab_opening_no_false_clash() -> None:
    s = Scene("unit:slab-shapes", units="mm", guardrail=True, strict_guardrail=True)
    # L-shaped slab with a 3000x3000 opening inside its solid wing
    l_outer = poly_loop([(0, 0), (10000, 0), (10000, 5000), (5000, 5000), (5000, 10000), (0, 10000)], z=0)
    opening = rect_loop(1000, 1000, 3000, 3000, z=0, ccw=False)
    s.add_floor("slab/L", l_outer, level="L01", openings=[opening], type_name="Generic - 250mm")

    # Column in concave empty notch (7500, 7500) -> 0 clashes
    s.add_column("col/notch", (7500, 7500, -1000), level="L01", height=3000)
    assert s.last_guardrail_report is not None and s.last_guardrail_report["ok"] is True

    # Column passing cleanly through opening center (2500, 2500) -> 0 clashes
    s.add_column("col/shaft", (2500, 2500, -1000), level="L01", height=3000)
    assert s.last_guardrail_report is not None and s.last_guardrail_report["ok"] is True

    # Column piercing solid wing (7500, 2500) -> CLASH_3D error
    with pytest.raises(GuardrailError) as exc:
        s.add_column("col/pierce", (7500, 2500, -1000), level="L01", height=3000)
    assert any(e["code"] == "CLASH_3D" and e.get("other_sync_key") == "slab/L" for e in exc.value.errors)


def test_non_strict_guardrail_accumulates_findings_and_commits() -> None:
    s = Scene("unit:non-strict", units="mm", guardrail=True, strict_guardrail=False)
    s.add_level("level/L01", 0, name="L01")
    s.add_wall("wall/base", (0, 0, 0), (6000, 0, 0), level="L01", height=3000)
    s.add_wall("wall/dup", (0, 0, 0), (6000, 0, 0), level="L01", height=3000)

    assert len(s.elements) == 3  # committed in non-strict mode
    assert s.last_guardrail_report is not None
    assert s.last_guardrail_report["ok"] is False
    assert s.last_guardrail_report["status"] == "error"
    assert any(f["code"] == "DUPLICATE_OVERLAP" for f in s.guardrail_findings)


def test_check_with_rust_clash_builds_exact_command(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> None:
    captured: dict[str, Any] = {}

    def fake_run(cmd: list[str], **kwargs: Any) -> subprocess.CompletedProcess[str]:
        captured["cmd"] = cmd
        captured["input"] = kwargs.get("input")
        return subprocess.CompletedProcess(
            cmd,
            0,
            stdout=json.dumps({"ok": True, "summary": {"total_clashes": 0}, "clashes": []}),
            stderr="",
        )

    monkeypatch.setattr(subprocess, "run", fake_run)

    s = Scene("unit:rust-helper", units="mm")
    s.add_wall("wall/w1", (0, 0, 0), (4000, 0, 0), level="L01", height=3000)

    base_p = tmp_path / "frozen.ir.json"
    mat_p = tmp_path / "matrix.yaml"
    cat_p = tmp_path / "catalog.json"

    res = s.check_with_rust_clash(
        base_p,
        matrix=mat_p,
        catalog=cat_p,
        no_joint_exclusions=True,
        bimpipe_bin="bimpipe",
    )
    assert res["ok"] is True
    assert captured["cmd"] == [
        "bimpipe",
        "clash",
        "--base",
        str(base_p),
        "--incremental",
        "-",
        "--matrix",
        str(mat_p),
        "--catalog",
        str(cat_p),
        "--no-joint-exclusions",
        "--json",
    ]
    assert json.loads(captured["input"])["elements"][0]["sync_key"] == "wall/w1"
    # Verify typed exports exist
    assert GuardrailFinding is not None
    assert GuardrailReport is not None


def test_minor_overlap_warns_without_raising_in_strict_mode() -> None:
    s = Scene("unit:minor-clash", units="mm", guardrail=True, strict_guardrail=True)
    s.add_level("level/L01", 0, name="L01")
    # Two parallel 200mm walls 190mm apart -> 10mm overlap (<= 15mm -> warning only!)
    s.add_wall("wall/a", (0, 0, 0), (6000, 0, 0), level="L01", height=3000)
    s.add_wall("wall/b_minor", (0, 190, 0), (6000, 190, 0), level="L01", height=3000)
    rep = s.last_guardrail_report
    assert rep is not None
    assert rep["ok"] is True
    assert rep["status"] == "warn"
    assert rep["errors"] == []
    assert any(w["code"] == "CLASH_3D" and w["metrics"]["penetration_mm"] == pytest.approx(10.0, abs=0.5) for w in rep["warnings"])


def test_mixed_units_meter_scene_against_mm_base_scene() -> None:
    base_mm = Scene("base:mm", units="mm")
    base_mm.add_level("level/L01", 0, name="L01")
    base_mm.add_wall("wall/base", (0, 0, 0), (6000, 0, 0), level="L01", height=3000)

    s_m = Scene("patch:m", units="m", guardrail=True, base_scene=base_mm.to_dict(), strict_guardrail=True)
    # Piercing beam in meters through base wall at y=0
    with pytest.raises(GuardrailError) as exc:
        s_m.add_beam("beam/pierce_m", (3.0, -1.5, 2.0), (3.0, 1.5, 2.0), level="L01")
    assert any(e["code"] == "CLASH_3D" and e.get("other_sync_key") == "wall/base" for e in exc.value.errors)

    # Short 2mm wall in meters
    with pytest.raises(GuardrailError) as exc_short:
        s_m.add_wall("wall/short_m", (0.0, 5.0, 0.0), (0.002, 5.0, 0.0), level="L01", height=3.0)
    assert any(e["code"] == "SHORT_SEGMENT" for e in exc_short.value.errors)


def test_wall_profile_and_slab_opening_loop_checks() -> None:
    s = Scene("unit:profiles-openings", units="mm", guardrail=True, strict_guardrail=True)
    s.add_level("level/L01", 0, name="L01")

    # Valid vertical wall profile in XZ plane passes
    good_profile = [
        line((0, 0, 0), (5000, 0, 0)),
        line((5000, 0, 0), (5000, 0, 3000)),
        line((5000, 0, 3000), (0, 0, 3000)),
        line((0, 0, 3000), (0, 0, 0)),
    ]
    s.add_wall_profile("wall/prof_ok", good_profile, level="L01")
    assert s.last_guardrail_report is not None and s.last_guardrail_report["ok"] is True

    # Unclosed vertical wall profile (10mm gap) raises UNCLOSED_LOOP
    bad_profile = [
        line((0, 3000, 0), (5000, 3000, 0)),
        line((5000, 3000, 0), (5000, 3000, 3000)),
        line((5000, 3000, 3000), (0, 3000, 3000)),
        line((0, 3000, 3000), (0, 3000, 10)),
    ]
    with pytest.raises(GuardrailError) as exc_p:
        s.add_wall_profile("wall/prof_bad", bad_profile, level="L01")
    assert any(e["code"] == "UNCLOSED_LOOP" for e in exc_p.value.errors)

    # Valid outer floor boundary with an unclosed opening raises UNCLOSED_LOOP
    bad_opening = [
        line((1000, 1000, 0), (3000, 1000, 0)),
        line((3000, 1000, 0), (3000, 3000, 0)),
        line((3000, 3000, 0), (1000, 3000, 0)),
        line((1000, 3000, 0), (1008, 1000, 0)),
    ]
    with pytest.raises(GuardrailError) as exc_op:
        s.add_floor("slab/bad_op", rect_loop(0, 5000, 6000, 6000, z=0), level="L01", openings=[bad_opening])
    assert any(e["code"] == "UNCLOSED_LOOP" for e in exc_op.value.errors)

