"""Cross-language canonical SHA-256 hash parity tests (Python == Rust cli/src/ir.rs == C# ElementTracker.cs)."""

from __future__ import annotations

import copy
import math

import pytest

import validate_schema as vs

EXPECTED_FULL = "334d9c823dd1c09915414176bc1a852be3a7e4447b5562d9df83a5f674f47175"
EXPECTED_GEOM = "81895b3d457a288557f397eee696aa43"
EXPECTED_META = "c5fd4693c37d223fd7075cb9287eb4a4"


def test_golden_vector_matches_rust_and_csharp_verbatim() -> None:
    assert vs.GOLDEN_EXPECTED_FULL_HASH == EXPECTED_FULL
    assert vs.GOLDEN_EXPECTED_GEOM_HASH == EXPECTED_GEOM
    assert vs.GOLDEN_EXPECTED_META_HASH == EXPECTED_META

    full_h, geom_h, meta_h = vs.compute_split_hashes(vs.GOLDEN_VECTOR_ELEMENT)
    assert full_h == EXPECTED_FULL
    assert geom_h == EXPECTED_GEOM
    assert meta_h == EXPECTED_META
    assert vs.canonical_element_hash(vs.GOLDEN_VECTOR_ELEMENT) == EXPECTED_FULL

    # Built-in self-test must also pass without assertion errors.
    vs.verify_canonical_hash_golden_vector()


def test_key_order_invariance_top_level_and_nested() -> None:
    el_a = {
        "sync_key": "wall/order_test",
        "kind": "wall",
        "height": 3000.0,
        "curve": {"type": "line", "start": [0, 0, 0], "end": [5000, 0, 0]},
        "parameters": {"Mark": "W-1", "Comments": "North", "МССК": "02.01.00.00"},
    }
    el_b = {
        "parameters": {"МССК": "02.01.00.00", "Comments": "North", "Mark": "W-1"},
        "curve": {"end": [5000.0, 0.0, 0.0], "start": [0.0, 0.0, 0.0], "type": "line"},
        "height": 3000,
        "kind": "wall",
        "sync_key": "wall/order_test",
    }

    assert vs.canonical_element_hash(el_a) == vs.canonical_element_hash(el_b)
    assert vs.compute_split_hashes(el_a) == vs.compute_split_hashes(el_b)


@pytest.mark.parametrize("zero_like", [-0.0, 0.0, 0, -0.00001, 0.00004, -0.00004])
def test_negative_zero_and_sub_epsilon_normalize_to_integer_zero(zero_like: float | int) -> None:
    base = {"sync_key": "el/zero", "kind": "level", "elevation": 0}
    variant = {"sync_key": "el/zero", "kind": "level", "elevation": zero_like}
    assert vs.canonical_element_hash(variant) == vs.canonical_element_hash(base)


@pytest.mark.parametrize(
    ("raw", "expected"),
    [
        (1.00005, 1.0001),
        (-1.00005, -1.0001),
        (2.00015, 2.0002),
        (-2.00015, -2.0002),
        (3600.0, 3600),
        (12.34500001, 12.345),
    ],
)
def test_half_away_from_zero_rounding_parity(raw: float, expected: float | int) -> None:
    el_raw = {"sync_key": "el/round", "kind": "level", "elevation": raw}
    el_exp = {"sync_key": "el/round", "kind": "level", "elevation": expected}
    assert vs.canonical_element_hash(el_raw) == vs.canonical_element_hash(el_exp)


def test_cyrillic_and_unicode_strings_sensitivity() -> None:
    base = copy.deepcopy(vs.GOLDEN_VECTOR_ELEMENT)
    full_base, geom_base, meta_base = vs.compute_split_hashes(base)

    # Modifying Cyrillic text in name changes full & geom but not meta.
    renamed = copy.deepcopy(base)
    renamed["name"] = "Стена внутренняя 200мм"
    f_r, g_r, m_r = vs.compute_split_hashes(renamed)
    assert f_r != full_base
    assert g_r != geom_base
    assert m_r == meta_base

    # Modifying Cyrillic value in parameters changes full & meta but not geom.
    reparam = copy.deepcopy(base)
    reparam["parameters"]["МССК"] = "01.02.04"
    f_p, g_p, m_p = vs.compute_split_hashes(reparam)
    assert f_p != full_base
    assert g_p == geom_base
    assert m_p != meta_base


def test_volatile_fields_and_annotation_write_parameters_isolation() -> None:
    base = {
        "sync_key": "slab/L02",
        "kind": "floor",
        "level": "L02",
        "boundary": [
            {"type": "line", "start": [0, 0, 0], "end": [5000, 0, 0]},
            {"type": "line", "start": [5000, 0, 0], "end": [5000, 4000, 0]},
            {"type": "line", "start": [5000, 4000, 0], "end": [0, 4000, 0]},
            {"type": "line", "start": [0, 4000, 0], "end": [0, 0, 0]},
        ],
        "parameters": {"Mark": "S-01"},
    }
    f0, g0, m0 = vs.compute_split_hashes(base)

    # Volatile fields (layer, revit, extensions, content_hash, color-only annotations) do not affect any hash.
    volatile = copy.deepcopy(base)
    volatile["layer"] = "A-FLOOR"
    volatile["revit"] = {"element_id": 12345, "unique_id": "abc"}
    volatile["extensions"] = {"source_tag": "v1"}
    volatile["content_hash"] = "0" * 64
    volatile["annotations"] = [
        {"filter": "bimmux-insolation", "domain": "insolation", "status": "ok", "color_rgb": [0, 200, 0]}
    ]
    assert vs.compute_split_hashes(volatile) == (f0, g0, m0)

    # Adding annotations[].write_parameters changes meta_hash ONLY; geom_hash & full_hash stay identical.
    with_wp = copy.deepcopy(base)
    with_wp["annotations"] = [
        {
            "filter": "bimmux-agr",
            "domain": "agr",
            "status": "ok",
            "write_parameters": {"Comments": "АГР ОК"},
        }
    ]
    f_wp, g_wp, m_wp = vs.compute_split_hashes(with_wp)
    assert f_wp == f0
    assert g_wp == g0
    assert m_wp != m0

    # Changing parameters changes full_hash & meta_hash, keeping geom_hash stable.
    with_param = copy.deepcopy(base)
    with_param["parameters"]["Mark"] = "S-02"
    f_p, g_p, m_p = vs.compute_split_hashes(with_param)
    assert f_p != f0
    assert g_p == g0
    assert m_p != m0

    # Changing geometry changes full_hash & geom_hash, keeping meta_hash stable.
    with_geom = copy.deepcopy(base)
    with_geom["boundary"][0]["end"] = [6000, 0, 0]
    f_g, g_g, m_g = vs.compute_split_hashes(with_geom)
    assert f_g != f0
    assert g_g != g0
    assert m_g == m0


def test_non_finite_floats_normalize_to_null() -> None:
    el_nan = {"sync_key": "el/nan", "kind": "level", "a": math.nan, "b": math.inf, "c": -math.inf}
    el_null = {"sync_key": "el/nan", "kind": "level", "a": None, "b": None, "c": None}
    assert vs.compute_split_hashes(el_nan) == vs.compute_split_hashes(el_null)


def test_curtain_part_parameters_isolate_from_geometry_hash() -> None:
    base = {
        "sync_key": "wall/cw_01",
        "kind": "wall",
        "level": "L1",
        "height": 2800,
        "curve": {"type": "line", "start": [0, 0, 0], "end": [3000, 0, 0]},
        "curtain": {"columns": [1500, 1500], "rows": [2800]},
        "parameters": {"Mark": "CW-1"},
    }
    f0, g0, m0 = vs.compute_split_hashes(base)

    with_parts = copy.deepcopy(base)
    with_parts["curtain"]["mullion_parameters"] = {"RUS_Name": "Mullion"}
    with_parts["curtain"]["panel_parameters"] = {"RUS_Name": "Panel"}
    f1, g1, m1 = vs.compute_split_hashes(with_parts)
    assert g1 == g0
    assert m1 != m0
    assert f1 != f0

    updated = copy.deepcopy(with_parts)
    updated["curtain"]["mullion_parameters"]["RUS_Name"] = "Mullion-2"
    f2, g2, m2 = vs.compute_split_hashes(updated)
    assert g2 == g0
    assert m2 != m1
    assert f2 != f1

    with_by_type = copy.deepcopy(updated)
    with_by_type["curtain"]["panel_parameters_by_type"] = {"Solid": {"RUS_Name": "Spandrel"}}
    f3, g3, m3 = vs.compute_split_hashes(with_by_type)
    assert g3 == g0
    assert m3 != m2
    assert f3 != f2
