"""Unit tests for the ARC-75 / {arch++} no-middot UI and scene copy check."""

from __future__ import annotations

import importlib.util
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
VALIDATOR_PATH = REPO_ROOT / "tests" / "validate_ui_copy.py"


def _load_validator():
    spec = importlib.util.spec_from_file_location("validate_ui_copy", VALIDATOR_PATH)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def test_ui_and_scene_sources_have_no_middot():
    validator = _load_validator()
    checked_count, violations = validator.check_ui_sources(REPO_ROOT)
    assert checked_count > 0
    assert violations == [], "\n".join(violations)


def test_validator_rejects_middot_variants(tmp_path: Path):
    validator = _load_validator()
    samples = [
        ("literal.tsx", "export const label = 'bimmux \u00b7 project';\n"),
        ("entity.html", "<span>a</span>&middot;<span>b</span>\n"),
        ("numeric.html", "<span>a</span>&#183;<span>b</span>\n"),
        ("hex.html", "<span>a</span>&#xB7;<span>b</span>\n"),
        ("escape_js.ts", "const sep = '\\u00b7';\n"),
        ("escape_rs.rs", 'const SEP: &str = "\\u{00b7}";\n'),
    ]
    for name, content in samples:
        p = tmp_path / name
        p.write_text(content, encoding="utf-8")
        hits = validator.scan_file(p, tmp_path)
        assert len(hits) == 1, f"Expected violation in {name}, got {hits}"


def test_validator_allows_clean_separators(tmp_path: Path):
    validator = _load_validator()
    p = tmp_path / "clean.tsx"
    p.write_text('export const title = "bimmux — project";\n', encoding="utf-8")
    assert validator.scan_file(p, tmp_path) == []
