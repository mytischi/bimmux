"""Fluent Scene/BIM IR v0.1..v0.4 builder, MEP router & CadQuery / build123d / trimesh bridge.

Designed for AI-agent and computational design scripts:
    from bimmux_py import Scene, rect_loop

    s = Scene("tower-concept", units="mm")
    s.add_level("level/L01", 0, name="Level 1")
    s.add_wall("core/wall/south", (0, 0, 0), (8000, 0, 0), level="Level 1", height=3600)
    s.add_floor("slab/L01", rect_loop(0, 0, 8000, 6000), level="Level 1")
    s.add_duct("mep/duct/supply_01", (500, 3000, 2900), (7500, 3000, 2900), level="Level 1")
    s.emit()  # -> stdout -> | bimmux apply - --fallback-types
"""

from __future__ import annotations

import datetime as _dt
import json
import subprocess
import sys
from pathlib import Path
from typing import Any, Iterable

from ._scene_defaults import (
    GuardrailError,
    GuardrailFinding,
    GuardrailReport,
    _DimensionHints,
    _MEP_KINDS,
    _SYNC_KEY_RE,
    _V03_ELEMENT_KINDS,
    load_geometry_defaults,
)
from ._scene_elements import _SceneElementsMixin
from ._scene_geometry import _IndexedElem
from ._scene_guardrail import _SceneGuardrailMixin
from ._scene_mep import _SceneMepMixin
from ._scene_primitives import (
    arc,
    box_mesh,
    curtain_door_family,
    extract_mesh,
    line,
    mep_connector,
    nurbs,
    poly_loop,
    rect_loop,
    sanitize_sync_key,
)

BIMMUX_VERSION = "0.9.3"


def _resolve_bimmux_version() -> str:
    root = Path(__file__).resolve().parents[3]
    ver_file = root / "VERSION"
    if ver_file.is_file():
        txt = ver_file.read_text(encoding="utf-8").strip().lstrip("vV")
        if txt:
            return txt
    return BIMMUX_VERSION


class Scene(_SceneGuardrailMixin, _SceneElementsMixin, _SceneMepMixin):
    """Fluent Scene/BIM IR v0.1 / v0.2 container for Python parametric BIM & MEP scripts."""

    def __init__(
        self,
        source_id: str,
        units: str = "mm",
        origin: str = "project_base",
        tool: str = "bimmux-py",
        file: str | None = None,
        version: str | None = None,
        guardrail: bool = False,
        base_scene: dict[str, Any] | str | Path | None = None,
        catalog: dict[str, Any] | str | Path | None = None,
        strict_guardrail: bool = False,
        ignore_construction_joints: bool = True,
        schema_version: str = "0.1",
    ) -> None:
        if units not in ("mm", "m"):
            raise ValueError(f"Unsupported units '{units}'; expected 'mm' or 'm'.")
        if schema_version not in ("0.1", "0.2", "0.3", "0.4"):
            raise ValueError(
                f"Unsupported schema_version '{schema_version}'; expected '0.1', '0.2', '0.3', or '0.4'."
            )
        self.schema_version: str = schema_version
        self.units = units
        self._scale = 1.0 if units == "m" else 0.001
        self.origin = origin
        self.source: dict[str, Any] = {
            "id": source_id,
            "tool": tool,
            "generated_at": _dt.datetime.now(_dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        }
        if version is not None:
            self.source["version"] = str(version)
        elif tool == "bimmux-py":
            self.source["version"] = _resolve_bimmux_version()
        if file:
            self.source["file"] = str(file)
        self.elements: list[dict[str, Any]] = []
        self.annotation_types: list[dict[str, Any]] = []
        self._has_annotation_types: bool = False
        self.drawings: dict[str, Any] | None = None
        self.diagnostics: list[dict[str, Any]] = []
        self.extensions: dict[str, Any] = {}
        self._extra_top_level: dict[str, Any] = {}
        self._seen_keys: set[str] = set()
        self._auto_key_counters: dict[str, int] = {}

        # Incremental spawn guardrail state
        self.guardrail: bool = bool(guardrail)
        self.strict_guardrail: bool = bool(strict_guardrail)
        self.ignore_construction_joints: bool = bool(ignore_construction_joints)
        self.guardrail_findings: list[dict[str, Any]] = []
        self.last_guardrail_report: dict[str, Any] | None = None

        self._dim_hints: _DimensionHints = _DimensionHints.from_catalog(catalog)
        self._levels_z: dict[str, float] = {}
        self._level_elevations: list[float] = []
        self._indexed_by_key: dict[str, _IndexedElem] = {}
        self._grid: dict[tuple[int, int], list[str]] = {}
        self._large_keys: set[str] = set()
        self._hosted_openings: dict[str, list[list[tuple[float, float]]]] = {}
        self._indexed_elem_count: int = 0
        self._index_initialized: bool = bool(guardrail or base_scene is not None)

        if base_scene is not None:
            self._load_base_scene(base_scene)

    def _next_sync_key(self, prefix: str, sync_key: str | None) -> str:
        if sync_key is not None and str(sync_key).strip():
            return str(sync_key)
        idx = self._auto_key_counters.get(prefix, 0) + 1
        while True:
            candidate = f"{prefix}/{idx:04d}"
            if candidate not in self._seen_keys:
                self._auto_key_counters[prefix] = idx
                return candidate
            idx += 1

    def _add(self, elem: dict[str, Any]) -> dict[str, Any]:
        sk = str(elem["sync_key"])
        if not _SYNC_KEY_RE.match(sk) or len(sk) > 200:
            raise ValueError(
                f"Invalid sync_key '{sk}'. Must match ^[A-Za-z0-9._:/-]+$ (use sanitize_sync_key())."
            )
        if sk in self._seen_keys:
            raise ValueError(f"Duplicate sync_key '{sk}' in Scene '{self.source['id']}'.")

        if self.guardrail:
            report = self.check_incremental(elem)
            self.last_guardrail_report = report
            if report["errors"] or report["warnings"]:
                self.guardrail_findings.extend(report["errors"])
                self.guardrail_findings.extend(report["warnings"])
            if self.strict_guardrail and report["errors"]:
                raise GuardrailError(report)

        self._seen_keys.add(sk)
        self.elements.append(elem)
        if self.guardrail or self._index_initialized:
            self._index_element(elem, self._scale)
            self._indexed_elem_count = len(self.elements)
        return elem

    def _attach_common(
        self,
        elem: dict[str, Any],
        name: str | None = None,
        layer: str | None = None,
        parameters: dict[str, Any] | None = None,
        type_parameters: dict[str, Any] | None = None,
        annotations: list[dict[str, Any]] | None = None,
        extensions: dict[str, Any] | None = None,
    ) -> dict[str, Any]:
        if name is not None:
            elem["name"] = name
        if layer is not None:
            elem["layer"] = layer
        if parameters:
            elem["parameters"] = dict(parameters)
        if type_parameters:
            elem["type_parameters"] = dict(type_parameters)
        if annotations:
            elem["annotations"] = list(annotations)
        if extensions:
            elem["extensions"] = dict(extensions)
        return self._add(elem)

    def define(self, section: str, definition: dict[str, Any]) -> Scene:
        """Add an IR v0.3/v0.4 definition ('materials', 'system_types', 'family_definitions', 'annotation_types') once."""
        if section == "annotation_types":
            return self.define_annotation_type(definition)
        ident = ("kind", "name") if section == "system_types" else ("key",) if section == "family_definitions" else ("name",)
        items = self._extra_top_level.setdefault(section, [])
        for item in items:
            if all(item.get(k) == definition.get(k) for k in ident):
                if item != definition:
                    raise ValueError(f"{section}: two different definitions of '{definition.get(ident[-1])}'.")
                return self
        items.append(definition)
        if self.schema_version in ("0.1", "0.2"):
            self.schema_version = "0.3"
        return self

    # ---- IR v0.4 2D drawings & annotation types ----

    def define_annotation_type(self, definition: dict[str, Any]) -> Scene:
        """Add an IR v0.4 annotation type definition keyed by (kind, name)."""
        kind = definition.get("kind")
        name = definition.get("name")
        if not kind or not name:
            raise ValueError("annotation_types entry requires non-empty 'kind' and 'name'.")
        for item in self.annotation_types:
            if item.get("kind") == kind and item.get("name") == name:
                if item != definition:
                    raise ValueError(f"annotation_types: two different definitions of ({kind!r}, {name!r}).")
                return self
        self.annotation_types.append(dict(definition))
        self._has_annotation_types = True
        self.schema_version = "0.4"
        return self

    def _ensure_drawings(self, complete: bool | None = None) -> dict[str, Any]:
        if self.drawings is None:
            self.drawings = {"complete": False, "views": [], "items": []}
        if complete is not None:
            self.drawings["complete"] = bool(complete)
        self.schema_version = "0.4"
        return self.drawings

    def set_drawings_complete(self, complete: bool) -> Scene:
        """Set drawings.complete flag and enable IR v0.4 drawings container."""
        self._ensure_drawings(complete=bool(complete))
        return self

    def _register_drawing_key(self, sync_key: str) -> None:
        if not _SYNC_KEY_RE.match(sync_key) or len(sync_key) > 200:
            raise ValueError(
                f"Invalid sync_key '{sync_key}'. Must match ^[A-Za-z0-9._:/-]+$ (use sanitize_sync_key())."
            )
        if sync_key in self._seen_keys:
            raise ValueError(f"Duplicate sync_key '{sync_key}' in Scene '{self.source['id']}'.")
        self._seen_keys.add(sync_key)

    def add_drawing_view(self, view: dict[str, Any]) -> Scene:
        """Append a 2D drawing view to drawings.views[] with cross-document sync_key uniqueness."""
        sk = str(view.get("sync_key") or "")
        self._register_drawing_key(sk)
        self._ensure_drawings()["views"].append(dict(view))
        return self

    def add_drawing_item(self, item: dict[str, Any]) -> Scene:
        """Append a 2D drawing item to drawings.items[] with cross-document sync_key uniqueness."""
        sk = str(item.get("sync_key") or "")
        self._register_drawing_key(sk)
        self._ensure_drawings()["items"].append(dict(item))
        return self

    def add_diagnostic(
        self,
        message: str,
        level: str = "info",
        code: str | None = None,
        metrics: dict[str, Any] | None = None,
        filter_name: str = "bimmux-py",
    ) -> Scene:
        diag: dict[str, Any] = {
            "filter": filter_name,
            "level": level,
            "message": message,
        }
        if code:
            diag["code"] = code
        if metrics:
            diag["metrics"] = metrics
        self.diagnostics.append(diag)
        return self

    # ---- Serialization & CLI integration ----

    def to_dict(self) -> dict[str, Any]:
        has_drawings = self.drawings is not None
        has_annotation_types = bool(self.annotation_types) or self._has_annotation_types
        effective_version = self.schema_version
        if has_drawings or has_annotation_types:
            effective_version = "0.4"
        elif effective_version in ("0.1", "0.2") and any(
            str(el.get("kind") or "").lower() in _V03_ELEMENT_KINDS for el in self.elements
        ):
            effective_version = "0.3"
        elif effective_version == "0.1" and any(
            str(el.get("kind") or "").lower() in _MEP_KINDS for el in self.elements
        ):
            effective_version = "0.2"
        doc: dict[str, Any] = dict(self._extra_top_level)
        doc.update({
            "schema_version": effective_version,
            "units": self.units,
            "coord_system": {"origin": self.origin},
            "source": dict(self.source),
            "elements": list(self.elements),
        })
        if has_annotation_types:
            doc["annotation_types"] = [dict(at) for at in self.annotation_types]
        if self.drawings is not None:
            drw_out = dict(self.drawings)
            drw_out["complete"] = bool(self.drawings.get("complete", False))
            drw_out["views"] = [dict(v) for v in (self.drawings.get("views") or [])]
            drw_out["items"] = [dict(it) for it in (self.drawings.get("items") or [])]
            doc["drawings"] = drw_out
        if self.diagnostics:
            doc["diagnostics"] = list(self.diagnostics)
        if self.extensions:
            doc["extensions"] = dict(self.extensions)
        return doc

    def to_json(self, indent: int | None = None) -> str:
        return json.dumps(self.to_dict(), ensure_ascii=False, indent=indent)

    def emit(self, out: str | Path | None = None, pretty: bool = False) -> None:
        """Write Scene IR JSON to stdout (UNIX pipe mode) or to a UTF-8 file."""
        text = self.to_json(indent=2 if (pretty or out is not None) else None)
        if out is None or str(out) == "-":
            if hasattr(sys.stdout, "reconfigure"):
                sys.stdout.reconfigure(encoding="utf-8")
            sys.stdout.write(text + "\n")
            sys.stdout.flush()
        else:
            p = Path(out)
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_text(text + "\n", encoding="utf-8")

    @classmethod
    def from_dict(cls, data: dict[str, Any]) -> Scene:
        ver = str(data.get("schema_version") or "0.1")
        if ver != "0.4" and ("drawings" in data or "annotation_types" in data):
            raise ValueError(
                f"DRAWING_REQUIRES_V04: 'drawings' and 'annotation_types' require schema_version '0.4' (got '{ver}')."
            )
        src = data.get("source") or {}
        cs = data.get("coord_system") or {}
        scene = cls(
            source_id=str(src.get("id") or "imported"),
            units=str(data.get("units") or "mm"),
            origin=str(cs.get("origin") or "project_base"),
            tool=str(src.get("tool") or "bimmux-py"),
            file=src.get("file"),
            schema_version=ver,
        )
        scene.source.update(src)
        if "version" not in src:
            scene.source.pop("version", None)
        _known = {
            "schema_version",
            "units",
            "coord_system",
            "source",
            "elements",
            "annotation_types",
            "drawings",
            "diagnostics",
            "extensions",
        }
        scene._extra_top_level = {k: v for k, v in data.items() if k not in _known}
        for el in data.get("elements") or []:
            scene._add(dict(el))
        if "annotation_types" in data:
            scene._has_annotation_types = True
            for at in data.get("annotation_types") or []:
                scene.define_annotation_type(dict(at))
        if "drawings" in data and data["drawings"] is not None:
            raw_drw = data["drawings"]
            if not isinstance(raw_drw, dict):
                raise ValueError("Top-level 'drawings' must be a JSON object.")
            extra_drw = {k: v for k, v in raw_drw.items() if k not in ("complete", "views", "items")}
            scene.drawings = {
                **extra_drw,
                "complete": bool(raw_drw.get("complete", False)),
                "views": [],
                "items": [],
            }
            for view in raw_drw.get("views") or []:
                scene.add_drawing_view(dict(view))
            for item in raw_drw.get("items") or []:
                scene.add_drawing_item(dict(item))
        scene.diagnostics = list(data.get("diagnostics") or [])
        scene.extensions = dict(data.get("extensions") or {})
        return scene

    @classmethod
    def load(cls, path: str | Path | None = None) -> Scene:
        if path is None or str(path) == "-":
            raw = sys.stdin.read()
        else:
            raw = Path(path).read_text(encoding="utf-8")
        return cls.from_dict(json.loads(raw))

    def _run_bimmux(
        self,
        subcommand: str,
        target: str | None = None,
        doc: str | None = None,
        extra_args: Iterable[str] = (),
    ) -> tuple[int, dict[str, Any]]:
        cmd = ["bimmux", "--json"]
        if target:
            cmd.extend(["--target", str(target)])
        if doc:
            cmd.extend(["--doc", str(doc)])
        cmd.extend([subcommand, "-"])
        cmd.extend(list(extra_args))
        proc = subprocess.run(
            cmd,
            input=self.to_json(),
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
        )
        out = proc.stdout.strip()
        payload = json.loads(out) if out else {"ok": False, "stderr": proc.stderr.strip()}
        return proc.returncode, payload

    def plan(
        self,
        target: str | None = None,
        doc: str | None = None,
        prune: bool = False,
        fallback_types: bool = False,
    ) -> tuple[int, dict[str, Any]]:
        extra: list[str] = []
        if prune:
            extra.append("--prune")
        if fallback_types:
            extra.append("--fallback-types")
        return self._run_bimmux("plan", target=target, doc=doc, extra_args=extra)

    def apply(
        self,
        target: str | None = None,
        doc: str | None = None,
        prune: bool = False,
        fallback_types: bool = False,
        colors: bool = False,
    ) -> tuple[int, dict[str, Any]]:
        extra: list[str] = []
        if prune:
            extra.append("--prune")
        if fallback_types:
            extra.append("--fallback-types")
        if colors:
            extra.append("--colors")
        return self._run_bimmux("apply", target=target, doc=doc, extra_args=extra)


__all__ = [
    "BIMMUX_VERSION",
    "GuardrailError",
    "GuardrailFinding",
    "GuardrailReport",
    "Scene",
    "arc",
    "box_mesh",
    "curtain_door_family",
    "extract_mesh",
    "line",
    "load_geometry_defaults",
    "mep_connector",
    "nurbs",
    "poly_loop",
    "rect_loop",
    "sanitize_sync_key",
]
