"""Structured dependency guard for optional Python extras under `extras/`.

Emits a clean UNIX JSON error envelope (exit code 2) instead of a raw Python Traceback
when an optional heavy dependency (OpenSeesPy, matplotlib, shapely, trimesh) is absent.
"""

from __future__ import annotations

import importlib
import json
import sys
from pathlib import Path
from typing import Any


def require_modules(
    tool_name: str,
    requirements_rel: str,
    modules: list[tuple[str, str]],
) -> dict[str, Any]:
    """Import `(alias_or_mod, pip_name)` pairs or exit(2) with a structured JSON error."""
    loaded: dict[str, Any] = {}
    missing: list[str] = []
    for mod_name, pip_name in modules:
        try:
            loaded[mod_name] = importlib.import_module(mod_name)
        except ImportError:
            missing.append(pip_name)
    if missing:
        extras_root = Path(__file__).resolve().parent
        req_path = extras_root / requirements_rel
        payload = {
            "ok": False,
            "error": {
                "code": "MISSING_DEPENDENCY",
                "tool": tool_name,
                "missing": missing,
                "message": f"{tool_name} requires optional Python packages: {', '.join(missing)}.",
                "hint": f"Install with: pip install -r \"{req_path}\"",
            },
        }
        sys.stderr.write(json.dumps(payload, ensure_ascii=False) + "\n")
        sys.stderr.flush()
        raise SystemExit(2)
    return loaded
