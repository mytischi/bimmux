#!/usr/bin/env python3
"""Validate bimpipe Scene/BIM IR v0.1 JSON Schema, examples, and sync_key invariants."""

from __future__ import annotations

import hashlib
import json
import math
import sys
from decimal import Decimal, ROUND_HALF_UP
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCHEMA_PATH = ROOT / "schema" / "scene-ir.v0.1.json"
EXAMPLES_DIR = ROOT / "schema" / "examples"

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
            "filter": "bimpipe-struct",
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
    geom_filtered = {k: v for k, v in element.items() if k not in EXCLUDED_GEOM_HASH_KEYS}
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
    meta_hash = _canonical_sha256({"parameters": params, "write_parameters": write_params})[:32]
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

    schema = json.loads(SCHEMA_PATH.read_text(encoding="utf-8"))
    print(f"Loaded schema: {SCHEMA_PATH.name} ($id={schema.get('$id')})")

    try:
        import jsonschema  # type: ignore
        validator_cls = jsonschema.Draft202012Validator
        validator_cls.check_schema(schema)
        validator = validator_cls(schema)
        has_jsonschema = True
        print("Using jsonschema Draft202012Validator")
    except ImportError:
        validator = None
        has_jsonschema = False
        print("WARN: 'jsonschema' package not installed; running built-in structural validation")

    examples = sorted(EXAMPLES_DIR.glob("*.ir.json"))
    if not examples:
        print("ERROR: No *.ir.json examples found", file=sys.stderr)
        return 1

    errors = 0
    for path in examples:
        doc = json.loads(path.read_text(encoding="utf-8"))
        if validator is not None:
            errs = sorted(validator.iter_errors(doc), key=lambda e: list(e.path))
            for err in errs:
                print(f"FAIL [{path.name}] {list(err.path)}: {err.message}", file=sys.stderr)
                errors += 1
        else:
            assert doc.get("schema_version") == "0.1", f"{path.name}: bad schema_version"
            assert doc.get("units") in ("mm", "m"), f"{path.name}: bad units"
            assert isinstance(doc.get("elements"), list) and doc["elements"], f"{path.name}: empty elements"

        seen_keys: set[str] = set()
        for el in doc["elements"]:
            key = el["sync_key"]
            if key in seen_keys:
                print(f"FAIL [{path.name}] duplicate sync_key: {key}", file=sys.stderr)
                errors += 1
            seen_keys.add(key)
            h = canonical_element_hash(el)
            assert len(h) == 64

        print(f"OK   [{path.name}] {len(doc['elements'])} elements, unique sync_keys verified")

    if errors:
        print(f"\nValidation FAILED ({errors} errors)", file=sys.stderr)
        return 2

    mode = "full Draft 2020-12" if has_jsonschema else "structural"
    print(f"\nAll {len(examples)} examples passed ({mode}).")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
