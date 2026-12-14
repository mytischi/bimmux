#!/usr/bin/env python3
"""Validate bimpipe Scene/BIM IR v0.1 JSON Schema, examples, and sync_key invariants."""

from __future__ import annotations

import hashlib
import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCHEMA_PATH = ROOT / "schema" / "scene-ir.v0.1.json"
EXAMPLES_DIR = ROOT / "schema" / "examples"

EXCLUDED_HASH_KEYS = {"revit", "layer", "extensions", "annotations", "content_hash"}


def canonical_element_hash(element: dict) -> str:
    """Compute canonical SHA-256 hash per unix-contract.md."""
    def normalize(obj):
        if isinstance(obj, float):
            val = round(obj, 4)
            return 0.0 if val == 0.0 else val
        if isinstance(obj, dict):
            return {k: normalize(obj[k]) for k in sorted(obj.keys())}
        if isinstance(obj, list):
            return [normalize(v) for v in obj]
        return obj

    filtered = {k: v for k, v in element.items() if k not in EXCLUDED_HASH_KEYS}
    payload = json.dumps(normalize(filtered), ensure_ascii=False, separators=(",", ":"), sort_keys=True)
    return hashlib.sha256(payload.encode("utf-8")).hexdigest()


def main() -> int:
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
