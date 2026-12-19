#!/usr/bin/env python3
"""Thin CLI wrapper delegating `bimmux-bimcraft ...` to `bimmux bimcraft ...`."""

from __future__ import annotations

import os
import shutil
import subprocess
import sys
from pathlib import Path


def _find_bimmux() -> str:
    env_bin = os.environ.get("BIMMUX_BIN")
    if env_bin and Path(env_bin).is_file():
        return env_bin
    repo_rel = Path(__file__).resolve().parents[2] / "cli" / "target" / "release" / "bimmux.exe"
    if repo_rel.is_file():
        return str(repo_rel)
    found = shutil.which("bimmux")
    if found:
        return found
    local = Path(os.environ.get("LOCALAPPDATA", "")) / "bimmux" / "bin" / "bimmux.exe"
    if local.is_file():
        return str(local)
    raise SystemExit("bimmux executable not found. Build cli/ or install bimmux first.")


def main() -> int:
    exe = _find_bimmux()
    proc = subprocess.run([exe, "bimcraft", *sys.argv[1:]])
    return proc.returncode


if __name__ == "__main__":
    raise SystemExit(main())
