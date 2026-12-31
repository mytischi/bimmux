#!/usr/bin/env python3
"""Enforce repository source file-size limits with a monotonic baseline ratchet."""

from __future__ import annotations

import argparse
import json
import os
import re
import sys
from pathlib import Path, PurePosixPath
from typing import Any, NamedTuple

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_BASELINE_PATH = Path(__file__).resolve().parent / "file_size_baseline.json"

SOURCE_EXTENSIONS = frozenset({".rs", ".cs", ".py", ".ts", ".tsx"})
FRONTEND_EXTENSIONS = frozenset({".ts", ".tsx"})

SKIP_DIRS = frozenset(
    {
        "node_modules",
        "dist",
        "target",
        "bin",
        "obj",
        ".git",
        "__pycache__",
        ".venv",
        "venv",
        ".pytest_cache",
    }
)

PROD_LINE_LIMIT = 1500
RUST_TOTAL_LINE_LIMIT = 2500
TEST_LINE_LIMIT = 2500
FRONTEND_LINE_LIMIT = 800

_RUST_CFG_TEST_RE = re.compile(r"^#\[cfg\(test\)\](.*)$")
_RUST_MOD_DECL_RE = re.compile(r"^(?:pub(?:\([^)]*\))?\s+)?mod\s+[A-Za-z_][A-Za-z0-9_]*\b")


class FileMetrics(NamedTuple):
    rel_path: str
    category: str
    total_lines: int
    prod_lines: int | None
    default_limits: dict[str, int]


def normalize_rel_path(path: Path, root: Path = ROOT) -> str:
    try:
        rel = path.relative_to(root)
    except ValueError:
        rel = path
    return rel.as_posix()


def is_dedicated_test_file(rel_path: str) -> bool:
    posix = PurePosixPath(rel_path.replace("\\", "/"))
    dir_parts = posix.parts[:-1]
    name = posix.name
    if any(part == "tests" or part.endswith("_tests") for part in dir_parts):
        return True
    if name == "tests.rs" or name.endswith("_tests.rs"):
        return True
    if name.endswith("Tests.cs"):
        return True
    if name.startswith("test_") and name.endswith(".py"):
        return True
    return False


def classify_file(rel_path: str) -> tuple[str, dict[str, int]]:
    suffix = PurePosixPath(rel_path).suffix.lower()
    if is_dedicated_test_file(rel_path):
        return "test", {"max_total_lines": TEST_LINE_LIMIT}
    if suffix in FRONTEND_EXTENSIONS:
        return "frontend", {"max_total_lines": FRONTEND_LINE_LIMIT}
    if suffix == ".rs":
        return "rust_prod", {
            "max_prod_lines": PROD_LINE_LIMIT,
            "max_total_lines": RUST_TOTAL_LINE_LIMIT,
        }
    return "prod", {"max_total_lines": PROD_LINE_LIMIT}


def _strip_rust_line_comment(line: str) -> str:
    return line.split("//", 1)[0].strip()


def _starts_inline_mod_block(lines: list[str], mod_line_idx: int, mod_head: str) -> bool:
    if not _RUST_MOD_DECL_RE.match(mod_head) or mod_head.endswith(";"):
        return False
    if "{" in mod_head:
        return True
    for look_idx in range(mod_line_idx + 1, min(mod_line_idx + 3, len(lines))):
        next_head = _strip_rust_line_comment(lines[look_idx])
        if not next_head:
            continue
        return next_head.startswith("{")
    return False


def count_rust_prod_lines(lines: list[str]) -> int:
    """Count production lines in a Rust source file before a trailing inline #[cfg(test)] mod block.

    Only treats top-level #[cfg(test)] as starting an inline test module when followed
    within 3 lines by a top-level `mod <ident> {` declaration (not `use ...;`, `fn ...`,
    or an external `mod tests;` declaration).
    """
    total = len(lines)
    for idx, line in enumerate(lines):
        raw = line.lstrip("\ufeff") if idx == 0 else line
        if raw.startswith((" ", "\t")):
            continue
        match = _RUST_CFG_TEST_RE.match(raw)
        if not match:
            continue
        rest = _strip_rust_line_comment(match.group(1))
        if rest:
            if _starts_inline_mod_block(lines, idx, rest):
                return idx
            continue
        for j in range(idx + 1, min(idx + 4, total)):
            cand = lines[j]
            cand_head = _strip_rust_line_comment(cand)
            if not cand_head or cand_head.startswith("#["):
                continue
            if not cand.startswith((" ", "\t")) and _starts_inline_mod_block(lines, j, cand_head):
                return idx
            break
    return total


def iter_source_files(root: Path = ROOT) -> list[Path]:
    files: list[Path] = []
    for dirpath, dirnames, filenames in os.walk(root):
        dirnames[:] = sorted(d for d in dirnames if d not in SKIP_DIRS)
        base = Path(dirpath)
        for filename in sorted(filenames):
            candidate = base / filename
            if candidate.suffix.lower() in SOURCE_EXTENSIONS:
                files.append(candidate)
    files.sort(key=lambda p: normalize_rel_path(p, root))
    return files


def measure_file(path: Path, root: Path = ROOT) -> FileMetrics:
    rel_path = normalize_rel_path(path, root)
    category, default_limits = classify_file(rel_path)
    lines = path.read_text(encoding="utf-8").splitlines()
    total_lines = len(lines)
    prod_lines = count_rust_prod_lines(lines) if category == "rust_prod" else None
    return FileMetrics(
        rel_path=rel_path,
        category=category,
        total_lines=total_lines,
        prod_lines=prod_lines,
        default_limits=default_limits,
    )


def _normalize_baseline_entry(rel_path: str, raw_value: Any) -> dict[str, int]:
    if isinstance(raw_value, int) and not isinstance(raw_value, bool):
        return {"max_total_lines": raw_value}
    if isinstance(raw_value, dict):
        caps: dict[str, int] = {}
        for key in ("max_prod_lines", "max_total_lines"):
            if key in raw_value:
                val = raw_value[key]
                if not isinstance(val, int) or isinstance(val, bool) or val < 0:
                    raise ValueError(
                        f"Invalid baseline value for {rel_path}.{key}: expected non-negative integer"
                    )
                caps[key] = val
        unknown = set(raw_value.keys()) - {"max_prod_lines", "max_total_lines"}
        if unknown:
            raise ValueError(f"Unknown baseline keys for {rel_path}: {sorted(unknown)}")
        return caps
    raise ValueError(
        f"Invalid baseline entry for {rel_path}: expected object or integer, got {type(raw_value).__name__}"
    )


def load_baseline(baseline_path: Path) -> dict[str, dict[str, int]]:
    raw = json.loads(baseline_path.read_text(encoding="utf-8"))
    if not isinstance(raw, dict):
        raise ValueError(f"Baseline file {baseline_path} must contain a JSON object")
    normalized: dict[str, dict[str, int]] = {}
    for key, value in raw.items():
        if not isinstance(key, str):
            raise ValueError(f"Baseline key must be a string, got {type(key).__name__}")
        norm_key = key.replace("\\", "/")
        normalized[norm_key] = _normalize_baseline_entry(norm_key, value)
    return normalized


def compute_baseline(root: Path = ROOT) -> dict[str, dict[str, int]]:
    baseline: dict[str, dict[str, int]] = {}
    for path in iter_source_files(root):
        metrics = measure_file(path, root)
        caps: dict[str, int] = {}
        if (
            metrics.prod_lines is not None
            and "max_prod_lines" in metrics.default_limits
            and metrics.prod_lines > metrics.default_limits["max_prod_lines"]
        ):
            caps["max_prod_lines"] = metrics.prod_lines
        if metrics.total_lines > metrics.default_limits["max_total_lines"]:
            caps["max_total_lines"] = metrics.total_lines
        if caps:
            baseline[metrics.rel_path] = caps
    return dict(sorted(baseline.items()))


def write_baseline(baseline: dict[str, dict[str, int]], baseline_path: Path) -> None:
    baseline_path.parent.mkdir(parents=True, exist_ok=True)
    payload = json.dumps(dict(sorted(baseline.items())), indent=2, sort_keys=True) + "\n"
    baseline_path.write_text(payload, encoding="utf-8", newline="\n")


def update_baseline(root: Path = ROOT, baseline_path: Path | None = None) -> dict[str, dict[str, int]]:
    target = baseline_path if baseline_path is not None else (root / "tests" / "file_size_baseline.json")
    baseline = compute_baseline(root)
    write_baseline(baseline, target)
    return baseline


def _resolve_baseline(
    root: Path,
    baseline_path: Path | None,
    baseline: dict[str, dict[str, int]] | None,
) -> dict[str, dict[str, int]]:
    if baseline is not None:
        return {
            k.replace("\\", "/"): _normalize_baseline_entry(k.replace("\\", "/"), v)
            for k, v in baseline.items()
        }
    if baseline_path is not None:
        return load_baseline(baseline_path)
    candidate = root / "tests" / "file_size_baseline.json"
    if candidate.exists():
        return load_baseline(candidate)
    return {}


def _split_hint(category: str, metric_name: str) -> str:
    if category == "frontend":
        return "Split into smaller focused components, hooks, or helper modules."
    if category == "test":
        return "Split tests into smaller topic-focused test files."
    if category == "rust_prod" and metric_name == "total":
        return "Move inline tests to a dedicated tests/ module or split the file into submodules."
    return "Extract cohesive helpers or submodules instead of adding lines to an oversized file."


def check_file_sizes(
    root: Path = ROOT,
    baseline_path: Path | None = None,
    baseline: dict[str, dict[str, int]] | None = None,
) -> tuple[int, list[str]]:
    """Validate all source files under root against default limits and ratchet baseline.

    Entries in the baseline whose paths no longer exist on disk are ignored cleanly so
    parallel refactoring PRs can merge in any order without breaking CI.
    """
    resolved_baseline = _resolve_baseline(root, baseline_path, baseline)
    files = iter_source_files(root)
    violations: list[str] = []

    for path in files:
        metrics = measure_file(path, root)
        file_caps = resolved_baseline.get(metrics.rel_path, {})

        checks: list[tuple[str, str, int, int]] = []
        if metrics.prod_lines is not None and "max_prod_lines" in metrics.default_limits:
            checks.append(
                (
                    "prod",
                    "max_prod_lines",
                    metrics.prod_lines,
                    metrics.default_limits["max_prod_lines"],
                )
            )
        checks.append(
            (
                "total",
                "max_total_lines",
                metrics.total_lines,
                metrics.default_limits["max_total_lines"],
            )
        )

        for label, key, actual, default_limit in checks:
            baseline_cap = file_caps.get(key)
            if baseline_cap is not None:
                effective_cap = max(default_limit, baseline_cap)
                if actual > effective_cap:
                    hint = _split_hint(metrics.category, label)
                    violations.append(
                        f"{metrics.rel_path}: {actual} {label} lines exceeds baseline ceiling "
                        f"{effective_cap} (default limit: {default_limit}). {hint}"
                    )
            elif actual > default_limit:
                hint = _split_hint(metrics.category, label)
                violations.append(
                    f"{metrics.rel_path}: {actual} {label} lines exceeds default limit "
                    f"{default_limit} ({metrics.category}). {hint}"
                )

    return len(files), violations


def find_stale_baseline_entries(
    root: Path = ROOT,
    baseline_path: Path | None = None,
    baseline: dict[str, dict[str, int]] | None = None,
) -> list[str]:
    """Return stale or tightenable baseline entries (missing files, resolved files, or shrunk files)."""
    resolved_baseline = _resolve_baseline(root, baseline_path, baseline)
    if not resolved_baseline:
        return []
    current_metrics = {
        normalize_rel_path(path, root): measure_file(path, root) for path in iter_source_files(root)
    }
    stale: list[str] = []
    for rel_path, caps in sorted(resolved_baseline.items()):
        metrics = current_metrics.get(rel_path)
        if metrics is None:
            stale.append(f"{rel_path}: file no longer exists (can be pruned)")
            continue
        for key, cap in sorted(caps.items()):
            actual = metrics.prod_lines if key == "max_prod_lines" else metrics.total_lines
            default_limit = metrics.default_limits.get(key)
            if actual is None or default_limit is None:
                stale.append(f"{rel_path}: metric {key} no longer applies (can be pruned)")
            elif actual <= default_limit:
                stale.append(
                    f"{rel_path}: {key} now within default limit ({actual} <= {default_limit}; can be pruned)"
                )
            elif actual < cap:
                stale.append(
                    f"{rel_path}: {key} shrank from {cap} to {actual} (ceiling can be tightened)"
                )
    return stale


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Validate repository source file sizes against limits and ratchet baseline."
    )
    parser.add_argument(
        "--root",
        type=Path,
        default=ROOT,
        help="Repository root directory to scan (default: repo root).",
    )
    parser.add_argument(
        "--baseline",
        type=Path,
        default=None,
        help="Path to baseline JSON file (default: <root>/tests/file_size_baseline.json).",
    )
    parser.add_argument(
        "--update-baseline",
        action="store_true",
        help="Regenerate and tighten the baseline JSON file from current repository state.",
    )
    parser.add_argument(
        "--check-stale",
        action="store_true",
        help="Also report stale or tightenable baseline entries and exit non-zero if any exist.",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    root = args.root.resolve()
    baseline_path = (
        args.baseline.resolve()
        if args.baseline is not None
        else (root / "tests" / "file_size_baseline.json")
    )

    if args.update_baseline:
        baseline = update_baseline(root=root, baseline_path=baseline_path)
        print(
            f"Updated {normalize_rel_path(baseline_path, root)} "
            f"({len(baseline)} baselined file(s))"
        )
        return 0

    if not baseline_path.exists():
        print(f"FAIL Missing baseline file: {baseline_path}", file=sys.stderr)
        return 1

    checked_count, violations = check_file_sizes(root=root, baseline_path=baseline_path)
    if violations:
        for item in violations:
            print(f"FAIL {item}", file=sys.stderr)
        print(
            f"\nFile-size ratchet check FAILED ({len(violations)} violation(s) across {checked_count} files)",
            file=sys.stderr,
        )
        return 1

    if args.check_stale:
        stale = find_stale_baseline_entries(root=root, baseline_path=baseline_path)
        if stale:
            for item in stale:
                print(f"STALE {item}", file=sys.stderr)
            print(
                f"\nBaseline has {len(stale)} stale/tightenable entry(ies). "
                "Run `python tests/validate_file_sizes.py --update-baseline` to tighten.",
                file=sys.stderr,
            )
            return 1

    baseline_entries = len(load_baseline(baseline_path))
    print(
        f"PASS: File-size ratchet check succeeded "
        f"({checked_count} files verified, {baseline_entries} baselined)"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
