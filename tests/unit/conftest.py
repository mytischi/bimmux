"""Shared fixtures and environment helpers for bimmux headless unit tests."""

from __future__ import annotations

import copy
import importlib.util
import json
import os
import shutil
import subprocess
import sys
from functools import lru_cache
from pathlib import Path
from typing import Any, Callable

import jsonschema
import pytest

REPO_ROOT = Path(__file__).resolve().parents[2]
SCHEMA_PATH = REPO_ROOT / "schema" / "scene-ir.v0.1.json"
SCHEMA_V03_PATH = REPO_ROOT / "schema" / "scene-ir.v0.3.json"
SCHEMA_V04_PATH = REPO_ROOT / "schema" / "scene-ir.v0.4.json"

# Ensure repo-local packages/scripts are importable regardless of pytest invocation CWD.
for _rel in (
    "adapters/py",
    "adapters/rhino",
    "ui",
    "tests",
):
    _p = str(REPO_ROOT / _rel)
    if _p not in sys.path:
        sys.path.insert(0, _p)


def resolve_rust_bin(name: str = "bimmux") -> Path:
    """Locate a workspace Rust binary (e.g. 'bimmux', 'bimmux-import', 'bimmux-bimcraft').

    Fails loudly when BIMMUX_REQUIRE_BIN=1; skips gracefully otherwise (e.g. Python-only CI).
    """
    exe_name = f"{name}.exe" if os.name == "nt" else name
    env_bin = os.environ.get("BIMMUX_BIN")
    if env_bin:
        p = Path(env_bin)
        if name == "bimmux" and p.is_file():
            return p
        sibling = p.parent / exe_name
        if sibling.is_file():
            return sibling

    for candidate in (
        REPO_ROOT / "target" / "release" / exe_name,
        REPO_ROOT / "target" / "debug" / exe_name,
    ):
        if candidate.is_file():
            return candidate

    which = shutil.which(name)
    if which:
        return Path(which)

    msg = f"Rust binary '{name}' not built (run `cargo build --release -p {name}`)"
    if os.environ.get("BIMMUX_REQUIRE_BIN") == "1":
        pytest.fail(msg)
    pytest.skip(msg)


def _candidate_pythons() -> list[str]:
    """Return current Python first, followed by known local CAD/FEA venvs if present."""
    candidates: list[str] = [sys.executable]
    env_py = os.environ.get("BIMMUX_FILTER_PYTHON")
    if env_py and Path(env_py).is_file():
        candidates.append(env_py)

    home = Path.home()
    for rel in (
        ".gemini/antigravity/plugin_data/cad/venv/Scripts/python.exe",
        ".gemini/antigravity/plugin_data/cad/venv/bin/python",
    ):
        p = home / rel
        if p.is_file():
            candidates.append(str(p))

    deduped: list[str] = []
    seen: set[str] = set()
    for c in candidates:
        norm = os.path.normcase(os.path.abspath(c))
        if norm not in seen:
            seen.add(norm)
            deduped.append(c)
    return deduped


@lru_cache(maxsize=64)
def _python_has_modules(python_exe: str, modules: tuple[str, ...]) -> bool:
    if os.path.normcase(os.path.abspath(python_exe)) == os.path.normcase(os.path.abspath(sys.executable)):
        return all(importlib.util.find_spec(m) is not None for m in modules)
    probe = "; ".join(f"import {m}" for m in modules)
    try:
        proc = subprocess.run(
            [python_exe, "-c", probe],
            capture_output=True,
            text=True,
            timeout=15,
        )
        return proc.returncode == 0
    except Exception:
        return False


def _resolve_python_for_modules(modules: tuple[str, ...], optional: bool = False) -> str:
    for py in _candidate_pythons():
        if _python_has_modules(py, modules):
            return py
    if optional:
        pytest.skip(f"Optional Python dependencies not installed: {', '.join(modules)}")
    return sys.executable


def _make_clean_box_ir() -> dict[str, Any]:
    """Return a clean, defect-free Scene/BIM IR v0.1 box model (2 levels, 4 walls, slab+opening, col, beam)."""
    return {
        "schema_version": "0.1",
        "units": "mm",
        "coord_system": {"origin": "project_base", "offset": [0, 0, 0], "rotation_deg": 0},
        "source": {
            "id": "unit:clean-box",
            "tool": "bimmux-py",
            "generated_at": "2026-12-17T00:00:00Z",
        },
        "elements": [
            {"sync_key": "level/L01", "kind": "level", "name": "L01", "elevation": 0},
            {"sync_key": "level/L02", "kind": "level", "name": "L02", "elevation": 3600},
            {
                "sync_key": "wall/south",
                "kind": "wall",
                "name": "Wall South",
                "level": "L01",
                "top_level": "L02",
                "type_name": "Generic - 200mm",
                "structural": True,
                "curve": {"type": "line", "start": [0, 0, 0], "end": [12000, 0, 0]},
                "parameters": {"Mark": "W-S1"},
            },
            {
                "sync_key": "wall/east",
                "kind": "wall",
                "name": "Wall East",
                "level": "L01",
                "top_level": "L02",
                "type_name": "Generic - 200mm",
                "structural": True,
                "curve": {"type": "line", "start": [12000, 0, 0], "end": [12000, 8000, 0]},
                "parameters": {"Mark": "W-E1"},
            },
            {
                "sync_key": "wall/north",
                "kind": "wall",
                "name": "Wall North",
                "level": "L01",
                "top_level": "L02",
                "type_name": "Generic - 200mm",
                "structural": True,
                "curve": {"type": "line", "start": [12000, 8000, 0], "end": [0, 8000, 0]},
                "parameters": {"Mark": "W-N1"},
            },
            {
                "sync_key": "wall/west",
                "kind": "wall",
                "name": "Wall West",
                "level": "L01",
                "top_level": "L02",
                "type_name": "Generic - 200mm",
                "structural": True,
                "curve": {"type": "line", "start": [0, 8000, 0], "end": [0, 0, 0]},
                "parameters": {"Mark": "W-W1"},
            },
            {
                "sync_key": "slab/L02",
                "kind": "floor",
                "name": "Slab L02",
                "level": "L02",
                "type_name": "Generic - 250mm",
                "structural": True,
                "boundary": [
                    {"type": "line", "start": [0, 0, 3600], "end": [12000, 0, 3600]},
                    {"type": "line", "start": [12000, 0, 3600], "end": [12000, 8000, 3600]},
                    {"type": "line", "start": [12000, 8000, 3600], "end": [0, 8000, 3600]},
                    {"type": "line", "start": [0, 8000, 3600], "end": [0, 0, 3600]},
                ],
                "openings": [
                    [
                        {"type": "line", "start": [4500, 2500, 3600], "end": [4500, 5500, 3600]},
                        {"type": "line", "start": [4500, 5500, 3600], "end": [7500, 5500, 3600]},
                        {"type": "line", "start": [7500, 5500, 3600], "end": [7500, 2500, 3600]},
                        {"type": "line", "start": [7500, 2500, 3600], "end": [4500, 2500, 3600]},
                    ]
                ],
            },
            {
                "sync_key": "col/C1",
                "kind": "column",
                "name": "Column C1",
                "level": "L01",
                "top_level": "L02",
                "base_point": [6000, 4000, 0],
                "family_name": "Concrete-Rectangular-Column",
                "type_name": "400 x 400mm",
                "structural": True,
            },
            {
                "sync_key": "beam/B1",
                "kind": "beam",
                "name": "Beam B1",
                "level": "L02",
                "curve": {"type": "line", "start": [0, 4000, 3600], "end": [6000, 4000, 3600]},
                "family_name": "Steel-Wide-Flange",
                "type_name": "IPE300",
            },
        ],
    }


@pytest.fixture(scope="session")
def repo_root() -> Path:
    return REPO_ROOT


@pytest.fixture(scope="session")
def ir_schema() -> dict[str, Any]:
    return json.loads(SCHEMA_PATH.read_text(encoding="utf-8"))


@pytest.fixture(scope="session")
def validate_ir(ir_schema: dict[str, Any]) -> Callable[[dict[str, Any]], None]:
    v01 = jsonschema.Draft202012Validator(ir_schema)
    v03 = jsonschema.Draft202012Validator(json.loads(SCHEMA_V03_PATH.read_text(encoding="utf-8")))
    v04 = jsonschema.Draft202012Validator(json.loads(SCHEMA_V04_PATH.read_text(encoding="utf-8")))

    def _validate(doc: dict[str, Any]) -> None:
        ver = doc.get("schema_version")
        if ver == "0.4":
            validator = v04
        elif ver == "0.3":
            validator = v03
        else:
            validator = v01
        errors = sorted(validator.iter_errors(doc), key=lambda e: list(e.path))
        if errors:
            formatted = "; ".join(f"{list(e.path)}: {e.message}" for e in errors[:5])
            raise AssertionError(f"Scene/BIM IR schema validation failed: {formatted}")

        seen_keys: set[str] = set()
        for el in doc.get("elements") or []:
            key = el.get("sync_key")
            if isinstance(key, str):
                if key in seen_keys:
                    raise AssertionError(f"Duplicate sync_key across document: '{key}'")
                seen_keys.add(key)
        drw = doc.get("drawings")
        if isinstance(drw, dict):
            for section in ("views", "items"):
                for entry in drw.get(section) or []:
                    key = entry.get("sync_key")
                    if isinstance(key, str):
                        if key in seen_keys:
                            raise AssertionError(
                                f"Duplicate sync_key across elements/drawings.{section}: '{key}'"
                            )
                        seen_keys.add(key)

    return _validate


@pytest.fixture
def clean_box_ir() -> dict[str, Any]:
    return copy.deepcopy(_make_clean_box_ir())


@pytest.fixture(scope="session")
def python_for_modules() -> Callable[..., str]:
    return _resolve_python_for_modules


@pytest.fixture(scope="session")
def bimmux_bin() -> Path:
    return resolve_rust_bin("bimmux")


@pytest.fixture(scope="session")
def find_rust_bin() -> Callable[[str], Path]:
    return resolve_rust_bin
