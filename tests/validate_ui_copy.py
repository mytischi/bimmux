#!/usr/bin/env python3
"""Check bimmux UI and scene sources for forbidden middle dot separators (ARC-75 / {arch++})."""

from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

TEXT_EXTENSIONS = {
    ".html",
    ".htm",
    ".css",
    ".ts",
    ".tsx",
    ".js",
    ".jsx",
    ".mjs",
    ".cjs",
    ".rs",
    ".json",
    ".svg",
}

SKIP_DIRS = {"node_modules", "dist", "target", ".git", "__pycache__"}

# Directories and individual files that produce user-facing UI, viewer templates, or scene metadata.
UI_TARGETS = (
    "cockpit/index.html",
    "cockpit/src",
    "cockpit/src-tauri/src",
    "cockpit/src-tauri/tauri.conf.json",
    "ui/viewer_template.html",
    "ui/webgpu/src",
    "crates/bimmux-geom/src/scene.rs",
    "crates/bimmux-viewer/src",
    "crates/bimmux-clash/src/export.rs",
)

FORBIDDEN_MIDDOT_RE = re.compile(
    r"\u00b7|&middot;|&#183;|&#x0*b7;|\\u\{?0*b7\}?",
    re.IGNORECASE,
)


def iter_ui_files(root: Path = ROOT) -> list[Path]:
    files: list[Path] = []
    seen: set[Path] = set()
    for rel in UI_TARGETS:
        target = root / rel
        if not target.exists():
            raise FileNotFoundError(f"Missing expected UI check target: {rel}")
        if target.is_file():
            resolved = target.resolve()
            if resolved not in seen:
                seen.add(resolved)
                files.append(target)
            continue
        for candidate in sorted(target.rglob("*")):
            if not candidate.is_file():
                continue
            if any(part in SKIP_DIRS for part in candidate.relative_to(target).parts):
                continue
            if candidate.suffix.lower() not in TEXT_EXTENSIONS:
                continue
            resolved = candidate.resolve()
            if resolved not in seen:
                seen.add(resolved)
                files.append(candidate)
    return files


def scan_file(path: Path, root: Path = ROOT) -> list[str]:
    try:
        rel = str(path.relative_to(root)).replace("\\", "/")
    except ValueError:
        rel = str(path).replace("\\", "/")
    violations: list[str] = []
    text = path.read_text(encoding="utf-8")
    for lineno, line in enumerate(text.splitlines(), 1):
        match = FORBIDDEN_MIDDOT_RE.search(line)
        if match:
            violations.append(
                f'{rel}:{lineno}: "{match.group(0)}" is a forbidden middle dot separator (ARC-75 / {{arch++}})'
            )
    return violations


def check_ui_sources(root: Path = ROOT) -> tuple[int, list[str]]:
    files = iter_ui_files(root)
    violations: list[str] = []
    for path in files:
        violations.extend(scan_file(path, root))
    return len(files), violations


def main() -> int:
    checked_count, violations = check_ui_sources(ROOT)
    if violations:
        for item in violations:
            print(f"FAIL {item}", file=sys.stderr)
        print(
            f"\nUI copy check FAILED ({len(violations)} violation(s) across {checked_count} files)",
            file=sys.stderr,
        )
        return 1
    print(f"PASS: UI and scene middot check succeeded ({checked_count} files verified)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
