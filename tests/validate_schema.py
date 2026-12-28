#!/usr/bin/env python3
"""Validate bimmux Scene/BIM IR v0.1..v0.4 JSON Schemas, examples, auxiliary schemas, and sync_key invariants."""

from __future__ import annotations

import hashlib
import json
import math
import sys
from decimal import Decimal, ROUND_HALF_UP
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCHEMA_PATH = ROOT / "schema" / "scene-ir.v0.1.json"
SCHEMA_V02_PATH = ROOT / "schema" / "scene-ir.v0.2.json"
SCHEMA_V03_PATH = ROOT / "schema" / "scene-ir.v0.3.json"
SCHEMA_V04_PATH = ROOT / "schema" / "scene-ir.v0.4.json"
GEOMETRY_DEFAULTS_PATH = ROOT / "schema" / "geometry-defaults.json"
EXPORT_PRESET_SCHEMA_PATH = ROOT / "schema" / "export-preset.v0.1.json"
FAMILY_MAP_SCHEMA_PATH = ROOT / "schema" / "family-map.v1.json"
EXAMPLES_DIR = ROOT / "schema" / "examples"
ROOT_EXAMPLES_DIR = ROOT / "examples"
BIMCRAFT_ADAPTER_DIR = ROOT / "adapters" / "bimcraft"

EXCLUDED_HASH_KEYS = {"revit", "layer", "extensions", "annotations", "content_hash"}
EXCLUDED_GEOM_HASH_KEYS = EXCLUDED_HASH_KEYS | {"parameters"}

# Cross-language golden vector verified identically in cli/src/ir.rs and revit-daemon/ElementTracker.cs.
GOLDEN_VECTOR_ELEMENT = {
    "sync_key": "wall/golden_01",
    "kind": "wall",
    "name": "Стена наружная 200мм",
    "height": 3600.0,
    "base_offset": -0.0,
    "top_offset": -0.00001,
    "curve": {
        "type": "line",
        "start": [0.0, 1.00005, 0.0],
        "end": [6000.0, -1.00005, 0.0],
    },
    "parameters": {
        "Mark": "W-01",
        "МССК": "01.02.03",
    },
    "layer": "A-WALL-IGNORED",
    "revit": {"element_id": 99999},
    "extensions": {"custom": True},
    "annotations": [
        {
            "filter": "bimmux-struct",
            "domain": "structural",
            "status": "warn",
            "color_rgb": [255, 165, 0],
            "write_parameters": {"Comments": "Проверка прогиба: 1.0001"},
        }
    ],
}
GOLDEN_EXPECTED_FULL_HASH = "334d9c823dd1c09915414176bc1a852be3a7e4447b5562d9df83a5f674f47175"
GOLDEN_EXPECTED_GEOM_HASH = "81895b3d457a288557f397eee696aa43"
GOLDEN_EXPECTED_META_HASH = "c5fd4693c37d223fd7075cb9287eb4a4"


def _normalize_canonical(obj):
    if isinstance(obj, bool):
        return obj
    if isinstance(obj, float):
        if not math.isfinite(obj):
            return None
        # Round half-away-from-zero on binary64 scaled by 1e4 (matches Rust f64::round & C# Math.Round AwayFromZero)
        scaled = obj * 10000.0
        q = int(Decimal.from_float(scaled).to_integral_value(rounding=ROUND_HALF_UP))
        val = q / 10000.0
        if val == 0.0:
            return 0
        if abs(val - math.trunc(val)) < 1e-9 and abs(val) < 1e15:
            return int(math.trunc(val))
        return val
    if isinstance(obj, dict):
        return {k: _normalize_canonical(obj[k]) for k in sorted(obj.keys())}
    if isinstance(obj, list):
        return [_normalize_canonical(v) for v in obj]
    return obj


def _canonical_sha256(obj) -> str:
    payload = json.dumps(_normalize_canonical(obj), ensure_ascii=False, separators=(",", ":"), sort_keys=True)
    return hashlib.sha256(payload.encode("utf-8")).hexdigest()


def canonical_element_hash(element: dict) -> str:
    """Compute canonical SHA-256 hash matching Rust cli/src/ir.rs and C# ElementTracker.cs."""
    filtered = {k: v for k, v in element.items() if k not in EXCLUDED_HASH_KEYS}
    return _canonical_sha256(filtered)


def compute_split_hashes(element: dict) -> tuple[str, str, str]:
    """Compute (full64, geom32, meta32) matching Rust compute_split_hashes and C# ElementTracker.ComputeHashes."""
    full_hash = canonical_element_hash(element)
    geom_filtered = {}
    for k, v in element.items():
        if k in EXCLUDED_GEOM_HASH_KEYS:
            continue
        if k == "curtain" and isinstance(v, dict):
            cw_geom = {
                ck: cv
                for ck, cv in v.items()
                if ck not in ("mullion_parameters", "panel_parameters", "panel_parameters_by_type")
            }
            if cw_geom:
                geom_filtered[k] = cw_geom
            continue
        geom_filtered[k] = v
    geom_hash = _canonical_sha256(geom_filtered)[:32]

    params = element.get("parameters")
    if not isinstance(params, dict):
        params = {}
    write_params = []
    anns = element.get("annotations")
    if isinstance(anns, list):
        for ann in anns:
            if isinstance(ann, dict):
                wp = ann.get("write_parameters")
                if isinstance(wp, dict) and len(wp) > 0:
                    write_params.append(wp)
    meta_obj: dict = {"parameters": params, "write_parameters": write_params}
    cw = element.get("curtain")
    if isinstance(cw, dict):
        mp = cw.get("mullion_parameters")
        if isinstance(mp, dict) and len(mp) > 0:
            meta_obj["curtain_mullion_parameters"] = mp
        pp = cw.get("panel_parameters")
        if isinstance(pp, dict) and len(pp) > 0:
            meta_obj["curtain_panel_parameters"] = pp
        pbt = cw.get("panel_parameters_by_type")
        if isinstance(pbt, dict) and len(pbt) > 0:
            meta_obj["curtain_panel_parameters_by_type"] = pbt
    meta_hash = _canonical_sha256(meta_obj)[:32]
    return full_hash, geom_hash, meta_hash


def verify_canonical_hash_golden_vector() -> None:
    """Self-test guaranteeing Python == Rust == C# canonical SHA-256 bit-for-bit alignment."""
    full_h, geom_h, meta_h = compute_split_hashes(GOLDEN_VECTOR_ELEMENT)
    assert full_h == GOLDEN_EXPECTED_FULL_HASH, (
        f"Canonical full_hash mismatch: got {full_h}, expected {GOLDEN_EXPECTED_FULL_HASH}"
    )
    assert geom_h == GOLDEN_EXPECTED_GEOM_HASH, (
        f"Canonical geom_hash mismatch: got {geom_h}, expected {GOLDEN_EXPECTED_GEOM_HASH}"
    )
    assert meta_h == GOLDEN_EXPECTED_META_HASH, (
        f"Canonical meta_hash mismatch: got {meta_h}, expected {GOLDEN_EXPECTED_META_HASH}"
    )
    # Verify integer-valued float, -0.0, and round-half-away-from-zero equivalence
    equiv = {
        "kind": "wall",
        "sync_key": "wall/golden_01",
        "name": "Стена наружная 200мм",
        "height": 3600,
        "base_offset": 0,
        "top_offset": 0,
        "curve": {
            "end": [6000, -1.0001, 0],
            "start": [0, 1.0001, 0],
            "type": "line",
        },
        "parameters": {"МССК": "01.02.03", "Mark": "W-01"},
    }
    assert canonical_element_hash(equiv) == GOLDEN_EXPECTED_FULL_HASH
    equiv_full, equiv_geom, equiv_meta = compute_split_hashes(equiv)
    assert equiv_full == GOLDEN_EXPECTED_FULL_HASH
    assert equiv_geom == GOLDEN_EXPECTED_GEOM_HASH
    assert equiv_meta != GOLDEN_EXPECTED_META_HASH


def main() -> int:
    verify_canonical_hash_golden_vector()
    print(f"OK   [golden_hash_vector] full={GOLDEN_EXPECTED_FULL_HASH[:16]}... geom={GOLDEN_EXPECTED_GEOM_HASH[:12]}... meta={GOLDEN_EXPECTED_META_HASH[:12]}...")

    schema_v01 = json.loads(SCHEMA_PATH.read_text(encoding="utf-8"))
    schema_v02 = json.loads(SCHEMA_V02_PATH.read_text(encoding="utf-8"))
    schema_v03 = json.loads(SCHEMA_V03_PATH.read_text(encoding="utf-8"))
    schema_v04 = json.loads(SCHEMA_V04_PATH.read_text(encoding="utf-8"))
    export_preset_schema = json.loads(EXPORT_PRESET_SCHEMA_PATH.read_text(encoding="utf-8"))
    family_map_schema = json.loads(FAMILY_MAP_SCHEMA_PATH.read_text(encoding="utf-8"))
    geom_defaults = json.loads(GEOMETRY_DEFAULTS_PATH.read_text(encoding="utf-8"))

    print(f"Loaded schema: {SCHEMA_PATH.name} ($id={schema_v01.get('$id')})")
    print(f"Loaded schema: {SCHEMA_V02_PATH.name} ($id={schema_v02.get('$id')})")
    print(f"Loaded schema: {SCHEMA_V03_PATH.name} ($id={schema_v03.get('$id')})")
    print(f"Loaded schema: {SCHEMA_V04_PATH.name} ($id={schema_v04.get('$id')})")
    print(f"Loaded schema: {EXPORT_PRESET_SCHEMA_PATH.name} ($id={export_preset_schema.get('$id')})")
    print(f"Loaded schema: {FAMILY_MAP_SCHEMA_PATH.name} ($id={family_map_schema.get('$id')})")

    # Verify geometry-defaults.json structure & required keys
    required_geom_keys = (
        "wall_thickness_mm",
        "floor_thickness_mm",
        "roof_thickness_mm",
        "ceiling_thickness_mm",
        "column_width_mm",
        "column_depth_mm",
        "beam_width_mm",
        "beam_height_mm",
        "pipe_diameter_mm",
        "duct_width_mm",
        "duct_height_mm",
        "duct_diameter_mm",
        "cable_tray_width_mm",
        "cable_tray_height_mm",
        "conduit_diameter_mm",
        "mep_equipment_size_mm",
        "short_segment_min_mm",
        "loop_closure_max_gap_mm",
        "hard_clash_error_penetration_mm",
        "flush_z_tolerance_mm",
        "mep_node_connect_tolerance_mm",
    )
    assert isinstance(geom_defaults, dict), "geometry-defaults.json must be a JSON object"
    missing_geom = [k for k in required_geom_keys if k not in geom_defaults]
    assert not missing_geom, f"geometry-defaults.json missing required keys: {missing_geom}"
    assert isinstance(geom_defaults["mep_equipment_size_mm"], list) and len(geom_defaults["mep_equipment_size_mm"]) == 3
    print(f"OK   [{GEOMETRY_DEFAULTS_PATH.name}] {len(geom_defaults)} keys verified")

    try:
        import jsonschema  # type: ignore
        validator_cls = jsonschema.Draft202012Validator
        validator_cls.check_schema(schema_v01)
        validator_cls.check_schema(schema_v02)
        validator_cls.check_schema(schema_v03)
        validator_cls.check_schema(schema_v04)
        validator_cls.check_schema(export_preset_schema)
        validator_cls.check_schema(family_map_schema)
        validator_v01 = validator_cls(schema_v01)
        validator_v02 = validator_cls(schema_v02)
        validator_v03 = validator_cls(schema_v03)
        validator_v04 = validator_cls(schema_v04)
        validator_family_map = validator_cls(family_map_schema)
        has_jsonschema = True
        print("Using jsonschema Draft202012Validator (v0.1, v0.2, v0.3, v0.4, export-preset.v0.1, family-map.v1)")
    except ImportError:
        validator_v01 = None
        validator_v02 = None
        validator_v03 = None
        validator_v04 = None
        validator_family_map = None
        has_jsonschema = False
        print("WARN: 'jsonschema' package not installed; running built-in structural validation")

    examples: list[Path] = sorted(EXAMPLES_DIR.glob("*.ir.json"))
    if ROOT_EXAMPLES_DIR.is_dir():
        examples.extend(sorted(ROOT_EXAMPLES_DIR.glob("*.ir.json")))
    if not examples:
        print("ERROR: No *.ir.json examples found", file=sys.stderr)
        return 1

    errors = 0
    for path in examples:
        rel_label = str(path.relative_to(ROOT)).replace("\\", "/")
        doc = json.loads(path.read_text(encoding="utf-8"))
        ver = doc.get("schema_version")
        if ver not in ("0.1", "0.2", "0.3", "0.4"):
            print(f"FAIL [{rel_label}] bad schema_version: {ver!r}", file=sys.stderr)
            errors += 1

        if (
            validator_v01 is not None
            and validator_v02 is not None
            and validator_v03 is not None
            and validator_v04 is not None
        ):
            if ver == "0.1":
                errs_v01 = sorted(validator_v01.iter_errors(doc), key=lambda e: list(e.path))
                for err in errs_v01:
                    print(f"FAIL [{rel_label} @ v0.1] {list(err.path)}: {err.message}", file=sys.stderr)
                    errors += 1
            if ver in ("0.1", "0.2"):
                errs_v02 = sorted(validator_v02.iter_errors(doc), key=lambda e: list(e.path))
                for err in errs_v02:
                    print(f"FAIL [{rel_label} @ v0.2] {list(err.path)}: {err.message}", file=sys.stderr)
                    errors += 1
            if ver in ("0.1", "0.2", "0.3"):
                errs_v03 = sorted(validator_v03.iter_errors(doc), key=lambda e: list(e.path))
                for err in errs_v03:
                    print(f"FAIL [{rel_label} @ v0.3] {list(err.path)}: {err.message}", file=sys.stderr)
                    errors += 1
            errs_v04 = sorted(validator_v04.iter_errors(doc), key=lambda e: list(e.path))
            for err in errs_v04:
                print(f"FAIL [{rel_label} @ v0.4] {list(err.path)}: {err.message}", file=sys.stderr)
                errors += 1
        else:
            assert ver in ("0.1", "0.2", "0.3", "0.4"), f"{rel_label}: bad schema_version"
            assert doc.get("units") in ("mm", "m"), f"{rel_label}: bad units"
            assert isinstance(doc.get("elements"), list), f"{rel_label}: missing elements"

        seen_keys: set[str] = set()
        for el in doc["elements"]:
            key = el["sync_key"]
            if key in seen_keys:
                print(f"FAIL [{rel_label}] duplicate sync_key: {key}", file=sys.stderr)
                errors += 1
            seen_keys.add(key)
            h = canonical_element_hash(el)
            assert len(h) == 64

        drw = doc.get("drawings")
        drw_count = 0
        if isinstance(drw, dict):
            for section in ("views", "items"):
                for entry in drw.get(section) or []:
                    key = entry["sync_key"]
                    if key in seen_keys:
                        print(f"FAIL [{rel_label}] duplicate sync_key in drawings.{section}: {key}", file=sys.stderr)
                        errors += 1
                    seen_keys.add(key)
                    h = canonical_element_hash(entry)
                    assert len(h) == 64
                    drw_count += 1

        checked_schemas = (
            "v0.1+v0.2+v0.3+v0.4"
            if ver == "0.1"
            else ("v0.2+v0.3+v0.4" if ver == "0.2" else ("v0.3+v0.4" if ver == "0.3" else "v0.4"))
        )
        extra = f", {drw_count} drawing objects" if drw_count else ""
        print(f"OK   [{rel_label}] ({checked_schemas}) {len(doc['elements'])} elements{extra}, unique sync_keys verified")

    # Validate family-map YAML examples against schema/family-map.v1.json
    family_map_examples: list[Path] = sorted(EXAMPLES_DIR.glob("family-map*.yaml"))
    legacy_map_example = BIMCRAFT_ADAPTER_DIR / "family_map.example.yaml"
    if legacy_map_example.is_file():
        family_map_examples.append(legacy_map_example)

    if family_map_examples:
        try:
            import yaml  # type: ignore
        except ImportError:
            yaml = None
            print("WARN: 'PyYAML' not installed; skipping family-map YAML example validation")

        if yaml is not None:
            for fm_path in family_map_examples:
                rel_label = str(fm_path.relative_to(ROOT)).replace("\\", "/")
                fm_doc = yaml.safe_load(fm_path.read_text(encoding="utf-8"))
                if not isinstance(fm_doc, dict):
                    print(f"FAIL [{rel_label}] root must be a YAML mapping", file=sys.stderr)
                    errors += 1
                    continue
                if validator_family_map is not None:
                    errs_fm = sorted(validator_family_map.iter_errors(fm_doc), key=lambda e: list(e.path))
                    for err in errs_fm:
                        print(f"FAIL [{rel_label} @ family-map.v1] {list(err.path)}: {err.message}", file=sys.stderr)
                        errors += 1
                rules_count = len(fm_doc.get("rules", [])) + len(fm_doc.get("families", {})) + len(fm_doc.get("categories", {}))
                print(f"OK   [{rel_label}] (family-map.v1) map_version={fm_doc.get('map_version', '0.1')} rules={rules_count}")

    if errors:
        print(f"\nValidation FAILED ({errors} errors)", file=sys.stderr)
        return 2

    mode = "full Draft 2020-12" if has_jsonschema else "structural"
    print(f"\nAll {len(examples)} examples passed ({mode}).")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
