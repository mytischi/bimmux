"""Every component that reports a bimmux version must match Cargo.toml.

A forgotten one makes `plan` and `apply` print a false STALE_CONVERTER_VERSION warning.
"""

from __future__ import annotations

import re
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[2]

VERSION_FILES = {
    "adapters/blender/blender_worker.py": r'^BIMMUX_VERSION = "([^"]+)"',
    "adapters/py/bimmux_py/scene.py": r'^BIMMUX_VERSION = "([^"]+)"',
    "adapters/rhino/rhino_adapter/ir_export.py": r'^BIMMUX_VERSION = "([^"]+)"',
    "adapters/sketchup/skp_capi.py": r'^BIMMUX_VERSION = "([^"]+)"',
    "adapters/sketchup/ruby_bridge/bimmux_bridge/main.rb": r"^\s*BIMMUX_VERSION = '([^']+)'",
    "cockpit/package.json": r'^\s*"version": "([^"]+)"',
    "cockpit/src-tauri/tauri.conf.json": r'^\s*"version": "([^"]+)"',
    "revit-daemon/Bimmux.RevitDaemon.csproj": r"<Version>([^<]+)</Version>",
}


def _version(rel: str, pattern: str) -> str:
    match = re.search(pattern, (ROOT / rel).read_text(encoding="utf-8"), re.MULTILINE)
    assert match, f"No version found in {rel}"
    return match.group(1)


@pytest.mark.parametrize("rel", sorted(VERSION_FILES))
def test_component_version_matches_cargo_toml(rel: str):
    expected = _version("Cargo.toml", r'^version = "([^"]+)"')
    assert _version(rel, VERSION_FILES[rel]) == expected
