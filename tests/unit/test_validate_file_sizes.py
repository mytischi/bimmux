"""Unit tests for the CI file-size ratchet check and baseline updater."""

from __future__ import annotations

import importlib.util
import json
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
VALIDATOR_PATH = REPO_ROOT / "tests" / "validate_file_sizes.py"


def _load_validator():
    spec = importlib.util.spec_from_file_location("validate_file_sizes", VALIDATOR_PATH)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


def _write_lines(path: Path, count: int, line_text: str = "// line") -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("\n".join([line_text] * count) + "\n", encoding="utf-8")
    return path


def test_current_repo_passes_file_size_ratchet():
    validator = _load_validator()
    checked_count, violations = validator.check_file_sizes(validator.ROOT)
    assert checked_count > 0
    assert violations == [], "\n".join(violations)


def test_new_prod_rs_cs_py_under_and_over_1500_lines(tmp_path: Path):
    validator = _load_validator()

    _write_lines(tmp_path / "crates" / "demo" / "src" / "ok.rs", 1500)
    _write_lines(tmp_path / "revit-daemon" / "Ok.cs", 1500)
    _write_lines(tmp_path / "adapters" / "ok.py", 1500, "# line")

    checked, violations = validator.check_file_sizes(tmp_path)
    assert checked == 3
    assert violations == []

    _write_lines(tmp_path / "crates" / "demo" / "src" / "big.rs", 1501)
    _write_lines(tmp_path / "revit-daemon" / "Big.cs", 1501)
    _write_lines(tmp_path / "adapters" / "big.py", 1501, "# line")

    checked, violations = validator.check_file_sizes(tmp_path)
    assert checked == 6
    assert len(violations) == 3
    assert any("crates/demo/src/big.rs: 1501 prod lines" in v for v in violations)
    assert any("revit-daemon/Big.cs: 1501 total lines" in v for v in violations)
    assert any("adapters/big.py: 1501 total lines" in v for v in violations)


def test_rust_cfg_test_use_does_not_trigger_inline_test_split(tmp_path: Path):
    validator = _load_validator()

    # Early #[cfg(test)] use ...; must NOT hide the 1,500+ production lines below it.
    lines = [
        "#[cfg(test)]",
        "use std::collections::HashMap;",
        "#[cfg(test)] use std::fs;",
        "#[cfg(test)]",
        "mod external_tests;",
    ] + ["fn prod() {}" for _ in range(1500)]
    rs_file = tmp_path / "crates" / "demo" / "src" / "lib.rs"
    rs_file.parent.mkdir(parents=True, exist_ok=True)
    rs_file.write_text("\n".join(lines) + "\n", encoding="utf-8")

    metrics = validator.measure_file(rs_file, tmp_path)
    assert metrics.prod_lines == 1505
    assert metrics.total_lines == 1505

    _, violations = validator.check_file_sizes(tmp_path)
    assert len(violations) == 1
    assert "1505 prod lines exceeds default limit 1500" in violations[0]


def test_rust_cfg_test_use_followed_by_prod_mod_does_not_trigger_split(tmp_path: Path):
    validator = _load_validator()

    lines = [
        "#[cfg(test)]",
        "use super::helper;",
        "mod prod_submod {",
    ] + ["    fn f() {}" for _ in range(1500)] + ["}"]
    rs_file = tmp_path / "crates" / "demo" / "src" / "sub.rs"
    rs_file.parent.mkdir(parents=True, exist_ok=True)
    rs_file.write_text("\n".join(lines) + "\n", encoding="utf-8")

    metrics = validator.measure_file(rs_file, tmp_path)
    assert metrics.prod_lines == len(lines)


def test_rust_trailing_inline_cfg_test_mod_counts_prod_and_total(tmp_path: Path):
    validator = _load_validator()

    # 1,400 prod lines + 900 inline test lines = 2,300 total -> passes both 1,500 prod and 2,500 total.
    prod_part = ["fn prod() {}" for _ in range(1400)]
    test_part = [
        "#[cfg(test)]",
        "#[allow(clippy::unwrap_used)]",
        "mod tests {",
    ] + ["    #[test] fn t() {}" for _ in range(896)] + ["}"]
    rs_file = tmp_path / "crates" / "demo" / "src" / "engine.rs"
    rs_file.parent.mkdir(parents=True, exist_ok=True)
    rs_file.write_text("\n".join(prod_part + test_part) + "\n", encoding="utf-8")

    metrics = validator.measure_file(rs_file, tmp_path)
    assert metrics.prod_lines == 1400
    assert metrics.total_lines == 2300

    _, violations = validator.check_file_sizes(tmp_path)
    assert violations == []

    # Growing inline tests past 2,500 total lines MUST fail even when prod_lines <= 1,500.
    huge_test_part = [
        "#[cfg(test)]",
        "mod tests {",
    ] + ["    #[test] fn t() {}" for _ in range(1098)] + ["}"]
    rs_file.write_text("\n".join(prod_part + huge_test_part) + "\n", encoding="utf-8")

    metrics2 = validator.measure_file(rs_file, tmp_path)
    assert metrics2.prod_lines == 1400
    assert metrics2.total_lines == 2501

    _, violations2 = validator.check_file_sizes(tmp_path)
    assert len(violations2) == 1
    assert "2501 total lines exceeds default limit 2500" in violations2[0]


def test_frontend_ts_and_tsx_limits(tmp_path: Path):
    validator = _load_validator()

    _write_lines(tmp_path / "cockpit" / "src" / "ok.ts", 800)
    _write_lines(tmp_path / "cockpit" / "src" / "Ok.tsx", 800)
    _, violations = validator.check_file_sizes(tmp_path)
    assert violations == []

    _write_lines(tmp_path / "cockpit" / "src" / "too_big.ts", 801)
    _write_lines(tmp_path / "cockpit" / "src" / "TooBig.tsx", 801)
    _, violations = validator.check_file_sizes(tmp_path)
    assert len(violations) == 2
    assert any("cockpit/src/too_big.ts: 801 total lines exceeds default limit 800" in v for v in violations)
    assert any("cockpit/src/TooBig.tsx: 801 total lines exceeds default limit 800" in v for v in violations)


def test_dedicated_test_files_limit_2500(tmp_path: Path):
    validator = _load_validator()

    test_files = [
        tmp_path / "tests" / "unit" / "test_alpha.py",
        tmp_path / "crates" / "demo" / "tests" / "integration.rs",
        tmp_path / "apps" / "demo" / "src" / "feature_tests.rs",
        tmp_path / "crates" / "demo" / "src" / "tests.rs",
        tmp_path / "revit-daemon" / "tests" / "DemoTests.cs",
        tmp_path / "revit-daemon" / "StandaloneTests.cs",
        tmp_path / "adapters" / "test_local.py",
    ]
    for path in test_files:
        _write_lines(path, 2500, "# line" if path.suffix == ".py" else "// line")

    checked, violations = validator.check_file_sizes(tmp_path)
    assert checked == len(test_files)
    assert violations == []

    _write_lines(tmp_path / "tests" / "unit" / "test_alpha.py", 2501, "# line")
    _write_lines(tmp_path / "apps" / "demo" / "src" / "feature_tests.rs", 2501)
    _, violations = validator.check_file_sizes(tmp_path)
    assert len(violations) == 2
    assert any("tests/unit/test_alpha.py: 2501 total lines exceeds default limit 2500" in v for v in violations)
    assert any("apps/demo/src/feature_tests.rs: 2501 total lines exceeds default limit 2500" in v for v in violations)


def test_skipped_directories_are_ignored(tmp_path: Path):
    validator = _load_validator()

    for dirname in ("node_modules", "dist", "target", "bin", "obj", ".git", "__pycache__", ".venv", "venv", ".pytest_cache"):
        _write_lines(tmp_path / dirname / "generated.ts", 5000)

    checked, violations = validator.check_file_sizes(tmp_path)
    assert checked == 0
    assert violations == []


def test_baseline_ratchet_passes_shrink_fails_growth_and_ignores_deleted(tmp_path: Path):
    validator = _load_validator()

    target = _write_lines(tmp_path / "revit-daemon" / "Legacy.cs", 1800)
    baseline = {
        "revit-daemon/Legacy.cs": {"max_total_lines": 1800},
        "revit-daemon/DeletedByParallelPR.cs": {"max_total_lines": 2100},
    }

    # Exact ceiling + missing baseline entry -> PASS (merge-order safe).
    _, violations = validator.check_file_sizes(tmp_path, baseline=baseline)
    assert violations == []

    # Shrinking -> PASS.
    _write_lines(target, 1750)
    _, violations = validator.check_file_sizes(tmp_path, baseline=baseline)
    assert violations == []

    # Growing by +1 line past baseline ceiling -> FAIL with actionable details.
    _write_lines(target, 1801)
    _, violations = validator.check_file_sizes(tmp_path, baseline=baseline)
    assert len(violations) == 1
    msg = violations[0]
    assert "revit-daemon/Legacy.cs" in msg
    assert "1801" in msg
    assert "1800" in msg
    assert "1500" in msg


def test_update_baseline_tightens_and_prunes_entries(tmp_path: Path):
    validator = _load_validator()

    shrunk = _write_lines(tmp_path / "revit-daemon" / "Shrunk.cs", 1650)
    resolved = _write_lines(tmp_path / "cockpit" / "src" / "Resolved.tsx", 750)
    rs_file = tmp_path / "crates" / "demo" / "src" / "mixed.rs"
    rs_file.parent.mkdir(parents=True, exist_ok=True)
    rs_file.write_text(
        "\n".join(
            ["fn prod() {}" for _ in range(1600)]
            + ["#[cfg(test)]", "mod tests {"]
            + ["    #[test] fn t() {}" for _ in range(1000)]
            + ["}"]
        )
        + "\n",
        encoding="utf-8",
    )

    baseline_path = tmp_path / "tests" / "file_size_baseline.json"
    baseline_path.parent.mkdir(parents=True, exist_ok=True)
    baseline_path.write_text(
        json.dumps(
            {
                "revit-daemon/Shrunk.cs": {"max_total_lines": 1900},
                "cockpit/src/Resolved.tsx": {"max_total_lines": 950},
                "crates/demo/src/Removed.rs": {"max_prod_lines": 1700},
            },
            indent=2,
        )
        + "\n",
        encoding="utf-8",
    )

    # Before update: --check-stale flags deleted, resolved, and shrunk entries.
    stale = validator.find_stale_baseline_entries(tmp_path, baseline_path=baseline_path)
    assert any("Removed.rs" in s for s in stale)
    assert any("Resolved.tsx" in s for s in stale)
    assert any("Shrunk.cs" in s for s in stale)

    # Run CLI --update-baseline.
    exit_code = validator.main(
        ["--root", str(tmp_path), "--baseline", str(baseline_path), "--update-baseline"]
    )
    assert exit_code == 0

    updated = json.loads(baseline_path.read_text(encoding="utf-8"))
    assert updated == {
        "crates/demo/src/mixed.rs": {
            "max_prod_lines": 1600,
            "max_total_lines": 2603,
        },
        "revit-daemon/Shrunk.cs": {
            "max_total_lines": 1650,
        },
    }
    assert "cockpit/src/Resolved.tsx" not in updated
    assert "crates/demo/src/Removed.rs" not in updated

    # After update: default check and --check-stale both exit 0.
    assert (
        validator.main(["--root", str(tmp_path), "--baseline", str(baseline_path)])
        == 0
    )
    assert (
        validator.main(
            ["--root", str(tmp_path), "--baseline", str(baseline_path), "--check-stale"]
        )
        == 0
    )
    assert shrunk.exists() and resolved.exists()
