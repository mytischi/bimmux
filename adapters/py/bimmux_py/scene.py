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
import math
import re
import subprocess
import sys
import time
from pathlib import Path
from typing import Any, Iterable, Sequence, TypedDict

_SYNC_KEY_RE = re.compile(r"^[A-Za-z0-9._:/-]+$")

_DEFAULT_GEOMETRY_DEFAULTS: dict[str, Any] = {
    "schema_version": "0.2",
    "description": (
        "Single source of truth for offline BIM geometry approximations and spatial guardrail "
        "thresholds shared across Rust (cli/src/clash), Python (bimmux_py, bimmux_audit, "
        "bimmux_audit), and C# (Bimmux.RevitDaemon)."
    ),
    "wall_thickness_mm": 200.0,
    "wall_default_height_mm": 3000.0,
    "floor_thickness_mm": 200.0,
    "roof_thickness_mm": 200.0,
    "ceiling_thickness_mm": 100.0,
    "column_width_mm": 400.0,
    "column_depth_mm": 400.0,
    "column_default_height_mm": 3000.0,
    "beam_width_mm": 300.0,
    "beam_height_mm": 450.0,
    "pipe_diameter_mm": 100.0,
    "duct_width_mm": 400.0,
    "duct_height_mm": 250.0,
    "duct_diameter_mm": 315.0,
    "cable_tray_width_mm": 300.0,
    "cable_tray_height_mm": 100.0,
    "conduit_diameter_mm": 32.0,
    "mep_equipment_size_mm": [800.0, 600.0, 800.0],
    "short_segment_min_mm": 5.0,
    "loop_closure_max_gap_mm": 0.5,
    "large_coord_max_m": 500.0,
    "hard_clash_error_penetration_mm": 15.0,
    "flush_z_tolerance_mm": 2.0,
    "mep_node_connect_tolerance_mm": 50.0,
}

_CACHED_GEOMETRY_DEFAULTS: dict[str, Any] | None = None


def _copy_defaults_dict(data: dict[str, Any]) -> dict[str, Any]:
    out = dict(data)
    if isinstance(out.get("mep_equipment_size_mm"), list):
        out["mep_equipment_size_mm"] = list(out["mep_equipment_size_mm"])
    return out


def load_geometry_defaults() -> dict[str, Any]:
    """Load shared BIM geometry fallback dimensions and guardrail thresholds.

    Reads ``schema/geometry-defaults.json`` relative to the repository/package root
    when present, falling back to an identical in-code dictionary when packaged standalone.
    """
    global _CACHED_GEOMETRY_DEFAULTS
    if _CACHED_GEOMETRY_DEFAULTS is None:
        loaded: dict[str, Any] | None = None
        here = Path(__file__).resolve()
        for parent in here.parents:
            candidate = parent / "schema" / "geometry-defaults.json"
            if candidate.is_file():
                try:
                    raw = json.loads(candidate.read_text(encoding="utf-8"))
                    if isinstance(raw, dict):
                        merged = _copy_defaults_dict(_DEFAULT_GEOMETRY_DEFAULTS)
                        merged.update(raw)
                        loaded = merged
                        break
                except (OSError, json.JSONDecodeError):
                    break
        _CACHED_GEOMETRY_DEFAULTS = (
            loaded if loaded is not None else _copy_defaults_dict(_DEFAULT_GEOMETRY_DEFAULTS)
        )
    return _copy_defaults_dict(_CACHED_GEOMETRY_DEFAULTS)


_GEOM_DEFAULTS = load_geometry_defaults()

_MIN_SEGMENT_M = float(_GEOM_DEFAULTS["short_segment_min_mm"]) * 0.001
_LOOP_GAP_TOL_M = float(_GEOM_DEFAULTS["loop_closure_max_gap_mm"]) * 0.001
_SLOPPY_LOOP_MAX_GAP_M = 0.25
_FLUSH_Z_TOL_M = float(_GEOM_DEFAULTS["flush_z_tolerance_mm"]) * 0.001
_CLASH_ERROR_PEN_M = float(_GEOM_DEFAULTS["hard_clash_error_penetration_mm"]) * 0.001
_MEP_NODE_CONNECT_TOL_M = float(_GEOM_DEFAULTS["mep_node_connect_tolerance_mm"]) * 0.001
_DUPLICATE_IOU_THRESHOLD = 0.90
_FLOATING_Z_TOL_M = 0.01
_SPATIAL_CELL_M = 5.0
_MAX_CELLS_PER_ELEM = 256

_WALL_DEFAULT_THICK_M = float(_GEOM_DEFAULTS["wall_thickness_mm"]) * 0.001
_WALL_DEFAULT_HEIGHT_M = float(_GEOM_DEFAULTS["wall_default_height_mm"]) * 0.001
_FLOOR_DEFAULT_THICK_M = float(_GEOM_DEFAULTS["floor_thickness_mm"]) * 0.001
_ROOF_DEFAULT_THICK_M = float(_GEOM_DEFAULTS["roof_thickness_mm"]) * 0.001
_CEILING_DEFAULT_THICK_M = float(_GEOM_DEFAULTS["ceiling_thickness_mm"]) * 0.001
_COLUMN_DEFAULT_DIMS_M = (
    float(_GEOM_DEFAULTS["column_width_mm"]) * 0.001,
    float(_GEOM_DEFAULTS["column_depth_mm"]) * 0.001,
)
_COLUMN_DEFAULT_HEIGHT_M = float(_GEOM_DEFAULTS["column_default_height_mm"]) * 0.001
_BEAM_DEFAULT_DIMS_M = (
    float(_GEOM_DEFAULTS["beam_width_mm"]) * 0.001,
    float(_GEOM_DEFAULTS["beam_height_mm"]) * 0.001,
)

_LINEAR_MEP_KINDS = frozenset({"pipe", "duct", "cable_tray", "conduit"})
_MEP_KINDS = _LINEAR_MEP_KINDS | frozenset({"mep_equipment"})
_V03_ELEMENT_KINDS = frozenset({"stair", "ramp", "railing", "room_separator"})
_RAMP_REPRESENTATIONS = frozenset({"sloped_floor", "direct_shape"})
_RAILING_SIDES = frozenset({"left", "right", "both"})
_RAILING_PLACEMENTS = frozenset({"treads", "stringer"})
_MEP_CONNECTOR_DOMAINS = frozenset({"hvac", "piping", "electrical", "cable_tray", "conduit", "other"})
_MEP_CONNECTOR_SHAPES = frozenset({"round", "rectangular", "oval"})
_MEP_FLOW_DIRECTIONS = frozenset({"in", "out", "bidirectional"})

_WALL_THICK_BOUNDS_MM = (30.0, 1500.0)
_SLAB_THICK_BOUNDS_MM = (40.0, 2000.0)
_SECTION_DIM_BOUNDS_MM = (20.0, 2500.0)

_CROSS_SEPS = frozenset("xX×хХ")
_BAD_PREFIX_WORDS = frozenset(
    {
        "type", "тип", "mark", "марка", "no", "num", "id", "rev", "ver", "level",
        "этаж", "gost", "гост", "iso", "din", "en", "class", "класс", "grade",
        "rei", "ei", "fire", "огнест",
    }
)
_BAD_SUFFIX_WORDS = frozenset(
    {
        "m", "cm", "см", "м", "m2", "m3", "м2", "м3", "kg", "кг", "kn", "кн",
        "mpa", "мпа", "db", "дб", "min", "мин", "hr", "hrs", "ч",
    }
)
_UNIT_TO_MM: dict[str, float] = {
    "mm": 1.0,
    "мм": 1.0,
    "millimeters": 1.0,
    "millimetres": 1.0,
    "cm": 10.0,
    "см": 10.0,
    "centimeters": 10.0,
    "centimetres": 10.0,
    "m": 1000.0,
    "м": 1000.0,
    "meters": 1000.0,
    "metres": 1000.0,
    "ft": 304.8,
    "feet": 304.8,
    "foot": 304.8,
    "in": 25.4,
    "inch": 25.4,
    "inches": 25.4,
}


class GuardrailFinding(TypedDict, total=False):
    """Single finding emitted by the incremental spawn guardrail."""

    code: str
    severity: str
    sync_key: str
    other_sync_key: str
    message: str
    hint: str
    metrics: dict[str, Any]


class GuardrailReport(TypedDict):
    """JSON-serializable report returned by `Scene.check_incremental()`."""

    ok: bool
    status: str
    sync_key: str
    errors: list[GuardrailFinding]
    warnings: list[GuardrailFinding]
    excluded_joints: int
    elapsed_ms: float


class GuardrailError(ValueError):
    """Raised when `Scene(..., guardrail=True, strict_guardrail=True)` rejects an element."""

    def __init__(self, report: dict[str, Any]) -> None:
        self.report: dict[str, Any] = report
        self.errors: list[dict[str, Any]] = list(report.get("errors") or [])
        self.sync_key: str = str(report.get("sync_key") or "")
        super().__init__(self._format_message())

    def _format_message(self) -> str:
        parts: list[str] = []
        for err in self.errors[:5]:
            code = err.get("code", "GUARDRAIL_ERROR")
            msg = str(err.get("message") or "")
            other = err.get("other_sync_key")
            hint = err.get("hint")
            chunk = f"[{code}] {msg}"
            if other and str(other) not in msg:
                chunk += f" (collides with '{other}')"
            if hint:
                chunk += f" Hint: {hint}"
            parts.append(chunk)
        if len(self.errors) > 5:
            parts.append(f"(+{len(self.errors) - 5} more)")
        detail = "; ".join(parts) if parts else "Incremental guardrail check failed."
        return f"Guardrail rejected '{self.sync_key}': {detail}"


# ---- Pure-Python Dimension Hints & Spatial Guardrail Helpers ----


def _parse_number_at(s: str, start: int) -> tuple[float, int] | None:
    n = len(s)
    if start >= n or not s[start].isdigit():
        return None
    end = start
    seen_dot = False
    while end < n:
        ch = s[end]
        if ch.isdigit():
            end += 1
        elif ch == "." and not seen_dot and end + 1 < n and s[end + 1].isdigit():
            seen_dot = True
            end += 1
        else:
            break
    try:
        val = float(s[start:end])
    except ValueError:
        return None
    if not math.isfinite(val):
        return None
    return val, end


def _word_before(s: str, pos: int) -> str:
    j = pos
    while j > 0 and (s[j - 1].isspace() or s[j - 1] in "_-:="):
        j -= 1
    end = j
    while j > 0 and s[j - 1].isalpha():
        j -= 1
    return s[j:end].lower()


def _word_after(s: str, pos: int) -> str:
    n = len(s)
    j = pos
    while j < n and s[j].isspace():
        j += 1
    start = j
    while j < n and s[j].isalnum():
        j += 1
    return s[start:j].lower()


def _preceded_by_cross_pair(s: str, num_start: int) -> bool:
    j = num_start
    while j > 0 and s[j - 1].isspace():
        j -= 1
    if j == 0 or s[j - 1] not in _CROSS_SEPS:
        return False
    j -= 1
    while j > 0 and s[j - 1].isspace():
        j -= 1
    return j > 0 and s[j - 1].isdigit()


def _followed_by_cross_pair(s: str, num_end: int) -> bool:
    n = len(s)
    j = num_end
    while j < n and s[j].isspace():
        j += 1
    if j >= n or s[j] not in _CROSS_SEPS:
        return False
    j += 1
    while j < n and s[j].isspace():
        j += 1
    return j < n and s[j].isdigit()


def _parse_single_dim_mm(name: str, min_mm: float, max_mm: float) -> float | None:
    if not name:
        return None
    n = len(name)
    # Pass 1: explicit mm / мм suffix
    i = 0
    while i < n:
        parsed = _parse_number_at(name, i)
        if parsed is not None:
            val, end = parsed
            bad_prev = (i > 0 and name[i - 1] in "/:%#№") or _preceded_by_cross_pair(name, i)
            unit = _word_after(name, end)
            if (
                not bad_prev
                and not _followed_by_cross_pair(name, end)
                and unit in ("mm", "мм")
                and min_mm <= val <= max_mm
            ):
                return val
            i = end
            continue
        i += 1

    # Pass 2: standalone delimited number
    i = 0
    while i < n:
        parsed = _parse_number_at(name, i)
        if parsed is not None:
            val, end = parsed
            prev_ch = name[i - 1] if i > 0 else ""
            next_ch = name[end] if end < n else ""
            attached_prev = bool(prev_ch) and (prev_ch.isalpha() or prev_ch in "#№/:.%")
            attached_next = bool(next_ch) and (next_ch.isalpha() or next_ch in "%/:.")
            is_year = abs(val - round(val)) < 1e-9 and 1990.0 <= val <= 2099.0
            if (
                not attached_prev
                and not attached_next
                and not is_year
                and not _preceded_by_cross_pair(name, i)
                and not _followed_by_cross_pair(name, end)
            ):
                prev_w = _word_before(name, i)
                next_w = _word_after(name, end)
                if prev_w not in _BAD_PREFIX_WORDS and next_w not in _BAD_SUFFIX_WORDS:
                    if min_mm <= val <= max_mm:
                        return val
            i = end
            continue
        i += 1
    return None


def _parse_section_dims_mm(name: str, min_mm: float, max_mm: float) -> tuple[float, float] | None:
    if not name:
        return None
    n = len(name)
    i = 0
    while i < n:
        parsed_w = _parse_number_at(name, i)
        if parsed_w is not None:
            w, end_w = parsed_w
            bad_prev = i > 0 and name[i - 1] in "/:#№."
            if not bad_prev:
                j = end_w
                while j < n and name[j].isspace():
                    j += 1
                if j < n and name[j] in _CROSS_SEPS:
                    j += 1
                    while j < n and name[j].isspace():
                        j += 1
                    parsed_d = _parse_number_at(name, j)
                    if parsed_d is not None:
                        d, end_d = parsed_d
                        bad_next = end_d < n and name[end_d] in "%/:."
                        next_w = _word_after(name, end_d)
                        if (
                            not bad_next
                            and next_w not in ("m", "cm", "см", "м", "m2", "m3", "kg", "кг")
                            and min_mm <= w <= max_mm
                            and min_mm <= d <= max_mm
                        ):
                            return (w, d)
            i = end_w
            continue
        i += 1
    single = _parse_single_dim_mm(name, min_mm, max_mm)
    return (single, single) if single is not None else None


def _bounded_mm_from_obj(
    obj: dict[str, Any],
    keys: Sequence[str],
    bounds_mm: tuple[float, float],
) -> float | None:
    lo, hi = bounds_mm
    for k in keys:
        raw = obj.get(k)
        if isinstance(raw, (int, float)) and not isinstance(raw, bool):
            v = float(raw)
            if not math.isfinite(v) or v <= 0.0:
                continue
            if not k.endswith("_mm") and v <= hi * 0.001 and v >= lo * 0.001:
                v *= 1000.0
            if lo <= v <= hi:
                return v
    return None


def _parse_param_mm(val: Any, doc_scale_m: float) -> float | None:
    if isinstance(val, (int, float)) and not isinstance(val, bool):
        v = float(val)
        if not math.isfinite(v) or v <= 0.0:
            return None
        return v * 1000.0 if (doc_scale_m >= 0.5 and v < 10.0) else v
    if isinstance(val, dict):
        raw = val.get("value")
        if isinstance(raw, (int, float)) and not isinstance(raw, bool) and float(raw) > 0.0:
            unit = str(val.get("unit") or "").strip().lower()
            factor = _UNIT_TO_MM.get(unit, 1.0)
            return float(raw) * factor
        return None
    if isinstance(val, str):
        s = val.strip()
        parsed = _parse_number_at(s, 0)
        if parsed is None:
            return None
        v, end = parsed
        if v <= 0.0:
            return None
        rest = s[end:].strip().lower()
        if not rest:
            return v * 1000.0 if (doc_scale_m >= 0.5 and v < 10.0) else v
        factor = _UNIT_TO_MM.get(rest)
        return v * factor if factor is not None else None
    return None


class _DimensionHints:
    """Real wall/slab/column/beam thicknesses (in meters) parsed from a Revit catalog."""

    def __init__(self) -> None:
        self.wall_thickness_m: dict[str, float] = {}
        self.slab_thickness_m: dict[str, float] = {}
        self.section_dims_m: dict[str, tuple[float, float]] = {}

    @classmethod
    def from_catalog(cls, catalog: dict[str, Any] | str | Path | None) -> _DimensionHints:
        hints = cls()
        if catalog is None:
            return hints
        if isinstance(catalog, (str, Path)):
            doc = json.loads(Path(catalog).read_text(encoding="utf-8"))
        elif isinstance(catalog, dict):
            doc = catalog
        else:
            return hints
        root = doc.get("result") if isinstance(doc.get("result"), dict) else doc
        if not isinstance(root, dict):
            return hints

        for item in root.get("wall_types") or []:
            if not isinstance(item, dict):
                continue
            name = str(item.get("name") or item.get("type_name") or "").strip()
            if not name:
                continue
            t_mm = _bounded_mm_from_obj(
                item, ("thickness_mm", "width_mm", "thickness", "width"), _WALL_THICK_BOUNDS_MM
            )
            if t_mm is None:
                t_mm = _parse_single_dim_mm(name, *_WALL_THICK_BOUNDS_MM)
            if t_mm is not None:
                t_m = t_mm * 0.001
                key = name.lower()
                hints.wall_thickness_m[key] = t_m
                fam = str(item.get("family") or item.get("family_name") or "").strip().lower()
                if fam:
                    hints.wall_thickness_m[f"{fam}:{key}"] = t_m

        for slab_key in ("floor_types", "roof_types", "ceiling_types", "toposolid_types"):
            for item in root.get(slab_key) or []:
                if not isinstance(item, dict):
                    continue
                name = str(item.get("name") or item.get("type_name") or "").strip()
                if not name:
                    continue
                t_mm = _bounded_mm_from_obj(
                    item, ("thickness_mm", "depth_mm", "height_mm", "thickness"), _SLAB_THICK_BOUNDS_MM
                )
                if t_mm is None:
                    t_mm = _parse_single_dim_mm(name, *_SLAB_THICK_BOUNDS_MM)
                if t_mm is not None:
                    t_m = t_mm * 0.001
                    key = name.lower()
                    hints.slab_thickness_m[key] = t_m
                    fam = str(item.get("family") or item.get("family_name") or "").strip().lower()
                    if fam:
                        hints.slab_thickness_m[f"{fam}:{key}"] = t_m

        for sym_key in ("family_symbols", "column_types", "beam_types"):
            for item in root.get(sym_key) or []:
                if not isinstance(item, dict):
                    continue
                name = str(item.get("name") or item.get("type_name") or "").strip()
                if not name:
                    continue
                w_mm = _bounded_mm_from_obj(
                    item, ("width_mm", "b_mm", "diameter_mm", "width"), _SECTION_DIM_BOUNDS_MM
                )
                d_mm = _bounded_mm_from_obj(
                    item,
                    ("depth_mm", "height_mm", "h_mm", "thickness_mm", "diameter_mm", "depth", "height"),
                    _SECTION_DIM_BOUNDS_MM,
                )
                if w_mm is not None and d_mm is not None:
                    pair_mm: tuple[float, float] | None = (w_mm, d_mm)
                elif w_mm is not None:
                    pair_mm = (w_mm, w_mm)
                elif d_mm is not None:
                    pair_mm = (d_mm, d_mm)
                else:
                    pair_mm = _parse_section_dims_mm(name, *_SECTION_DIM_BOUNDS_MM)
                if pair_mm is not None:
                    pair_m = (pair_mm[0] * 0.001, pair_mm[1] * 0.001)
                    key = name.lower()
                    hints.section_dims_m[key] = pair_m
                    fam = str(item.get("family") or item.get("family_name") or "").strip().lower()
                    if fam:
                        hints.section_dims_m[f"{fam}:{key}"] = pair_m

        return hints

    @staticmethod
    def _lookup_el_dim_mm(
        el: dict[str, Any],
        mm_keys: Sequence[str],
        scaled_keys: Sequence[str],
        param_keys: Sequence[str],
        doc_scale_m: float,
        bounds_mm: tuple[float, float],
    ) -> float | None:
        lo, hi = bounds_mm
        for k in mm_keys:
            raw = el.get(k)
            if isinstance(raw, (int, float)) and not isinstance(raw, bool):
                v = float(raw)
                if math.isfinite(v) and lo <= v <= hi:
                    return v
        unit_to_mm = 1000.0 if doc_scale_m >= 0.5 else 1.0
        for k in scaled_keys:
            raw = el.get(k)
            if isinstance(raw, (int, float)) and not isinstance(raw, bool):
                v = float(raw) * unit_to_mm
                if math.isfinite(v) and lo <= v <= hi:
                    return v
        params = el.get("parameters")
        if isinstance(params, dict):
            target_set = set(param_keys)
            for pk, pv in params.items():
                if str(pk).strip().lower() in target_set:
                    mm = _parse_param_mm(pv, doc_scale_m)
                    if mm is not None and lo <= mm <= hi:
                        return mm
        return None

    def wall_thickness(self, el: dict[str, Any], doc_scale_m: float) -> float:
        mm = self._lookup_el_dim_mm(
            el,
            ("thickness_mm", "width_mm"),
            ("thickness", "width"),
            ("thickness_mm", "width_mm", "thickness", "width", "толщина", "ширина"),
            doc_scale_m,
            _WALL_THICK_BOUNDS_MM,
        )
        if mm is not None:
            return mm * 0.001
        fam = str(el.get("family_name") or "").strip().lower()
        typ = str(el.get("type_name") or "").strip()
        t_low = typ.lower()
        if t_low:
            if fam and f"{fam}:{t_low}" in self.wall_thickness_m:
                return self.wall_thickness_m[f"{fam}:{t_low}"]
            if t_low in self.wall_thickness_m:
                return self.wall_thickness_m[t_low]
            parsed = _parse_single_dim_mm(typ, *_WALL_THICK_BOUNDS_MM)
            if parsed is not None:
                return parsed * 0.001
        return _WALL_DEFAULT_THICK_M

    def slab_thickness(self, el: dict[str, Any], kind: str, doc_scale_m: float) -> float:
        mm = self._lookup_el_dim_mm(
            el,
            ("thickness_mm", "depth_mm"),
            ("thickness", "depth"),
            ("thickness_mm", "thickness", "default thickness", "толщина", "толщина по умолчанию"),
            doc_scale_m,
            _SLAB_THICK_BOUNDS_MM,
        )
        if mm is not None:
            return mm * 0.001
        fam = str(el.get("family_name") or "").strip().lower()
        typ = str(el.get("type_name") or "").strip()
        t_low = typ.lower()
        if t_low:
            if fam and f"{fam}:{t_low}" in self.slab_thickness_m:
                return self.slab_thickness_m[f"{fam}:{t_low}"]
            if t_low in self.slab_thickness_m:
                return self.slab_thickness_m[t_low]
            parsed = _parse_single_dim_mm(typ, *_SLAB_THICK_BOUNDS_MM)
            if parsed is not None:
                return parsed * 0.001
        if kind == "toposolid":
            return 0.60
        if kind == "ceiling":
            return _CEILING_DEFAULT_THICK_M
        if kind == "roof":
            return _ROOF_DEFAULT_THICK_M
        return _FLOOR_DEFAULT_THICK_M

    def column_dims(self, el: dict[str, Any], doc_scale_m: float) -> tuple[float, float]:
        w_mm = self._lookup_el_dim_mm(
            el,
            ("width_mm", "diameter_mm"),
            ("width", "diameter"),
            ("width_mm", "width", "diameter", "b", "ширина", "диаметр"),
            doc_scale_m,
            _SECTION_DIM_BOUNDS_MM,
        )
        d_mm = self._lookup_el_dim_mm(
            el,
            ("depth_mm", "thickness_mm", "diameter_mm"),
            ("depth", "thickness", "diameter"),
            ("depth_mm", "depth", "thickness", "h", "толщина", "глубина"),
            doc_scale_m,
            _SECTION_DIM_BOUNDS_MM,
        )
        if w_mm is not None and d_mm is not None:
            return (w_mm * 0.001, d_mm * 0.001)
        fam = str(el.get("family_name") or "").strip().lower()
        typ = str(el.get("type_name") or "").strip()
        t_low = typ.lower()
        fallback: tuple[float, float] | None = None
        if t_low:
            if fam and f"{fam}:{t_low}" in self.section_dims_m:
                fallback = self.section_dims_m[f"{fam}:{t_low}"]
            elif t_low in self.section_dims_m:
                fallback = self.section_dims_m[t_low]
            else:
                parsed = _parse_section_dims_mm(typ, *_SECTION_DIM_BOUNDS_MM)
                if parsed is not None:
                    fallback = (parsed[0] * 0.001, parsed[1] * 0.001)
        if w_mm is not None:
            return (w_mm * 0.001, fallback[1] if fallback else w_mm * 0.001)
        if d_mm is not None:
            return (fallback[0] if fallback else d_mm * 0.001, d_mm * 0.001)
        return fallback if fallback is not None else _COLUMN_DEFAULT_DIMS_M

    def beam_dims(self, el: dict[str, Any], doc_scale_m: float) -> tuple[float, float]:
        w_mm = self._lookup_el_dim_mm(
            el,
            ("width_mm", "thickness_mm"),
            ("width", "thickness"),
            ("width_mm", "width", "b", "ширина"),
            doc_scale_m,
            _SECTION_DIM_BOUNDS_MM,
        )
        d_mm = self._lookup_el_dim_mm(
            el,
            ("depth_mm", "height_mm"),
            ("depth",),
            ("depth_mm", "depth", "height", "h", "высота", "толщина"),
            doc_scale_m,
            _SECTION_DIM_BOUNDS_MM,
        )
        if w_mm is not None and d_mm is not None:
            return (w_mm * 0.001, d_mm * 0.001)
        fam = str(el.get("family_name") or "").strip().lower()
        typ = str(el.get("type_name") or "").strip()
        t_low = typ.lower()
        fallback: tuple[float, float] | None = None
        if t_low:
            if fam and f"{fam}:{t_low}" in self.section_dims_m:
                fallback = self.section_dims_m[f"{fam}:{t_low}"]
            elif t_low in self.section_dims_m:
                fallback = self.section_dims_m[t_low]
            else:
                parsed = _parse_section_dims_mm(typ, *_SECTION_DIM_BOUNDS_MM)
                if parsed is not None:
                    fallback = (parsed[0] * 0.001, parsed[1] * 0.001)
        fw, fd = fallback if fallback is not None else _BEAM_DEFAULT_DIMS_M
        return (w_mm * 0.001 if w_mm is not None else fw, d_mm * 0.001 if d_mm is not None else fd)


def _positive_mm(raw: Any, fallback_mm: float) -> float:
    if isinstance(raw, (int, float)) and not isinstance(raw, bool):
        v = float(raw)
        if math.isfinite(v) and v > 0.0:
            return v
    return fallback_mm


def _mep_linear_dims_m(kind: str, el: dict[str, Any]) -> tuple[float, float]:
    """Return effective (width_m, height_m) including 2 * insulation_mm for a linear MEP element."""
    ins_raw = el.get("insulation_mm")
    ins_mm = 0.0
    if isinstance(ins_raw, (int, float)) and not isinstance(ins_raw, bool):
        v = float(ins_raw)
        if math.isfinite(v) and v > 0.0:
            ins_mm = v

    if kind == "pipe":
        d_mm = _positive_mm(el.get("diameter_mm"), float(_GEOM_DEFAULTS["pipe_diameter_mm"]))
        eff = (d_mm + 2.0 * ins_mm) * 0.001
        return (eff, eff)
    if kind == "duct":
        shape = str(el.get("shape") or "rectangular").strip().lower()
        if shape == "round":
            d_mm = _positive_mm(el.get("diameter_mm"), float(_GEOM_DEFAULTS["duct_diameter_mm"]))
            eff = (d_mm + 2.0 * ins_mm) * 0.001
            return (eff, eff)
        w_mm = _positive_mm(el.get("width_mm"), float(_GEOM_DEFAULTS["duct_width_mm"]))
        h_mm = _positive_mm(el.get("height_mm"), float(_GEOM_DEFAULTS["duct_height_mm"]))
        return ((w_mm + 2.0 * ins_mm) * 0.001, (h_mm + 2.0 * ins_mm) * 0.001)
    if kind == "cable_tray":
        w_mm = _positive_mm(el.get("width_mm"), float(_GEOM_DEFAULTS["cable_tray_width_mm"]))
        h_mm = _positive_mm(el.get("height_mm"), float(_GEOM_DEFAULTS["cable_tray_height_mm"]))
        return (w_mm * 0.001, h_mm * 0.001)
    if kind == "conduit":
        d_mm = _positive_mm(el.get("diameter_mm"), float(_GEOM_DEFAULTS["conduit_diameter_mm"]))
        eff = d_mm * 0.001
        return (eff, eff)
    return (0.10, 0.10)


def _mep_equipment_dims_m(el: dict[str, Any]) -> tuple[float, float, float]:
    """Return effective (width_m, depth_m, height_m) for an mep_equipment element."""
    default_size = _GEOM_DEFAULTS["mep_equipment_size_mm"]
    w_mm = _positive_mm(el.get("width_mm"), float(default_size[0]))
    d_mm = _positive_mm(el.get("depth_mm"), float(default_size[1]))
    h_mm = _positive_mm(el.get("height_mm"), float(default_size[2]))
    return (w_mm * 0.001, d_mm * 0.001, h_mm * 0.001)


def _parse_mep_connectors_m(
    el: dict[str, Any], scale: float
) -> list[tuple[tuple[float, float, float], str | None]]:
    raw_conns = el.get("connectors")
    if not isinstance(raw_conns, list):
        return []
    out: list[tuple[tuple[float, float, float], str | None]] = []
    for c in raw_conns:
        if not isinstance(c, dict):
            continue
        pt = _pt3_m(c.get("point"), scale)
        if pt is None:
            continue
        cto_raw = c.get("connected_to")
        cto = str(cto_raw).strip() if cto_raw else None
        out.append((pt, cto))
    return out


def _dist2(a: tuple[float, float], b: tuple[float, float]) -> float:
    return math.hypot(a[0] - b[0], a[1] - b[1])


def _dist3(a: tuple[float, float, float], b: tuple[float, float, float]) -> float:
    return math.sqrt((a[0] - b[0]) ** 2 + (a[1] - b[1]) ** 2 + (a[2] - b[2]) ** 2)


def _pt3_m(p: Any, scale: float) -> tuple[float, float, float] | None:
    if not isinstance(p, (list, tuple)) or len(p) < 2:
        return None
    try:
        x = float(p[0]) * scale
        y = float(p[1]) * scale
        z = float(p[2]) * scale if len(p) >= 3 else 0.0
    except (TypeError, ValueError):
        return None
    if not (math.isfinite(x) and math.isfinite(y) and math.isfinite(z)):
        return None
    return (x, y, z)


def _curve_endpoints_m(
    curve: Any, scale: float
) -> tuple[tuple[float, float, float], tuple[float, float, float]] | None:
    if not isinstance(curve, dict):
        return None
    ct = str(curve.get("type") or "").lower()
    if ct in ("line", "arc"):
        s = _pt3_m(curve.get("start"), scale)
        e = _pt3_m(curve.get("end"), scale)
        return (s, e) if (s is not None and e is not None) else None
    if ct == "nurbs":
        cps = curve.get("control_points") or []
        if len(cps) >= 2:
            s = _pt3_m(cps[0], scale)
            e = _pt3_m(cps[-1], scale)
            return (s, e) if (s is not None and e is not None) else None
    return None


def _curve_sample_pts_m(curve: Any, scale: float) -> list[tuple[float, float, float]]:
    if not isinstance(curve, dict):
        return []
    ct = str(curve.get("type") or "").lower()
    if ct == "line":
        s = _pt3_m(curve.get("start"), scale)
        e = _pt3_m(curve.get("end"), scale)
        return [s, e] if (s is not None and e is not None) else []
    if ct == "arc":
        s = _pt3_m(curve.get("start"), scale)
        m = _pt3_m(curve.get("mid"), scale)
        e = _pt3_m(curve.get("end"), scale)
        if s is not None and m is not None and e is not None:
            return [s, m, e]
        return [p for p in (s, e) if p is not None]
    if ct == "nurbs":
        out: list[tuple[float, float, float]] = []
        for cp in curve.get("control_points") or []:
            p = _pt3_m(cp, scale)
            if p is not None:
                out.append(p)
        return out
    return []


def _curve_min_len_m(curve: Any, scale: float) -> float | None:
    if not isinstance(curve, dict):
        return None
    ct = str(curve.get("type") or "").lower()
    if ct == "line":
        eps = _curve_endpoints_m(curve, scale)
        return _dist3(eps[0], eps[1]) if eps else None
    if ct == "arc":
        pts = _curve_sample_pts_m(curve, scale)
        if len(pts) == 3:
            return min(_dist3(pts[0], pts[1]), _dist3(pts[1], pts[2]), _dist3(pts[0], pts[2]))
        if len(pts) == 2:
            return _dist3(pts[0], pts[1])
        return None
    if ct == "nurbs":
        pts = _curve_sample_pts_m(curve, scale)
        if len(pts) >= 2:
            total = sum(_dist3(pts[i], pts[i + 1]) for i in range(len(pts) - 1))
            return total
    return None


def _poly_area_3d(pts: Sequence[tuple[float, float, float]]) -> float:
    n = len(pts)
    if n < 3:
        return 0.0
    p0x, p0y, p0z = pts[0]
    cx = cy = cz = 0.0
    for i in range(1, n - 1):
        ax, ay, az = pts[i][0] - p0x, pts[i][1] - p0y, pts[i][2] - p0z
        bx, by, bz = pts[i + 1][0] - p0x, pts[i + 1][1] - p0y, pts[i + 1][2] - p0z
        cx += ay * bz - az * by
        cy += az * bx - ax * bz
        cz += ax * by - ay * bx
    return 0.5 * math.sqrt(cx * cx + cy * cy + cz * cz)


def _obb_from_segment(
    p0: tuple[float, float], p1: tuple[float, float], width: float
) -> tuple[tuple[float, float], tuple[float, float], tuple[float, float], tuple[float, float]]:
    dx = p1[0] - p0[0]
    dy = p1[1] - p0[1]
    length = math.hypot(dx, dy)
    hw = width * 0.5
    if length < 1e-9:
        return (
            (p0[0] - hw, p0[1] - hw),
            (p0[0] + hw, p0[1] - hw),
            (p0[0] + hw, p0[1] + hw),
            (p0[0] - hw, p0[1] + hw),
        )
    nx = -dy / length * hw
    ny = dx / length * hw
    return (
        (p0[0] - nx, p0[1] - ny),
        (p1[0] - nx, p1[1] - ny),
        (p1[0] + nx, p1[1] + ny),
        (p0[0] + nx, p0[1] + ny),
    )


def _obb_from_center(
    cx: float, cy: float, width: float, depth: float, rot_deg: float = 0.0
) -> tuple[tuple[float, float], tuple[float, float], tuple[float, float], tuple[float, float]]:
    hw = width * 0.5
    hd = depth * 0.5
    if abs(rot_deg) < 1e-6:
        return (
            (cx - hw, cy - hd),
            (cx + hw, cy - hd),
            (cx + hw, cy + hd),
            (cx - hw, cy + hd),
        )
    rad = math.radians(rot_deg)
    cr = math.cos(rad)
    sr = math.sin(rad)
    return (
        (cx + (-hw) * cr - (-hd) * sr, cy + (-hw) * sr + (-hd) * cr),
        (cx + hw * cr - (-hd) * sr, cy + hw * sr + (-hd) * cr),
        (cx + hw * cr - hd * sr, cy + hw * sr + hd * cr),
        (cx + (-hw) * cr - hd * sr, cy + (-hw) * sr + hd * cr),
    )


def _obb_from_aabb_xy(
    x0: float, y0: float, x1: float, y1: float
) -> tuple[tuple[float, float], tuple[float, float], tuple[float, float], tuple[float, float]]:
    return ((x0, y0), (x1, y0), (x1, y1), (x0, y1))


def _sat_obb_penetration(
    obb_a: Sequence[tuple[float, float]], obb_b: Sequence[tuple[float, float]]
) -> float:
    min_ov = float("inf")
    axes = (
        (obb_a[1][0] - obb_a[0][0], obb_a[1][1] - obb_a[0][1]),
        (obb_a[3][0] - obb_a[0][0], obb_a[3][1] - obb_a[0][1]),
        (obb_b[1][0] - obb_b[0][0], obb_b[1][1] - obb_b[0][1]),
        (obb_b[3][0] - obb_b[0][0], obb_b[3][1] - obb_b[0][1]),
    )
    for ax, ay in axes:
        length = math.hypot(ax, ay)
        if length < 1e-12:
            continue
        ux = ax / length
        uy = ay / length
        pa0 = obb_a[0][0] * ux + obb_a[0][1] * uy
        pa1 = obb_a[1][0] * ux + obb_a[1][1] * uy
        pa2 = obb_a[2][0] * ux + obb_a[2][1] * uy
        pa3 = obb_a[3][0] * ux + obb_a[3][1] * uy
        min_a = min(pa0, pa1, pa2, pa3)
        max_a = max(pa0, pa1, pa2, pa3)

        pb0 = obb_b[0][0] * ux + obb_b[0][1] * uy
        pb1 = obb_b[1][0] * ux + obb_b[1][1] * uy
        pb2 = obb_b[2][0] * ux + obb_b[2][1] * uy
        pb3 = obb_b[3][0] * ux + obb_b[3][1] * uy
        min_b = min(pb0, pb1, pb2, pb3)
        max_b = max(pb0, pb1, pb2, pb3)

        ov = min(max_a, max_b) - max(min_a, min_b)
        if ov <= 1e-6:
            return 0.0
        if ov < min_ov:
            min_ov = ov
    return 0.0 if min_ov == float("inf") else min_ov


def _poly_area_2d(pts: Sequence[tuple[float, float]]) -> float:
    n = len(pts)
    if n < 3:
        return 0.0
    acc = 0.0
    for i in range(n):
        x0, y0 = pts[i]
        x1, y1 = pts[(i + 1) % n]
        acc += x0 * y1 - x1 * y0
    return abs(acc) * 0.5


def _clip_convex_poly_2d(
    subject: Sequence[tuple[float, float]], clip: Sequence[tuple[float, float]]
) -> list[tuple[float, float]]:
    output = list(subject)
    n_clip = len(clip)
    for i in range(n_clip):
        if not output:
            return []
        ax, ay = clip[i]
        bx, by = clip[(i + 1) % n_clip]
        ex, ey = bx - ax, by - ay
        inp = output
        output = []
        sx, sy = inp[-1]
        s_side = ex * (sy - ay) - ey * (sx - ax)
        s_in = s_side >= -1e-12
        for px, py in inp:
            p_side = ex * (py - ay) - ey * (px - ax)
            p_in = p_side >= -1e-12
            if p_in:
                if not s_in:
                    dx, dy = px - sx, py - sy
                    denom = ex * dy - ey * dx
                    if abs(denom) > 1e-12:
                        t = max(0.0, min(1.0, -s_side / denom))
                        output.append((sx + t * dx, sy + t * dy))
                output.append((px, py))
            elif s_in:
                dx, dy = px - sx, py - sy
                denom = ex * dy - ey * dx
                if abs(denom) > 1e-12:
                    t = max(0.0, min(1.0, -s_side / denom))
                    output.append((sx + t * dx, sy + t * dy))
            sx, sy, s_side, s_in = px, py, p_side, p_in
    return output


def _point_in_poly_2d(px: float, py: float, poly: Sequence[tuple[float, float]]) -> bool:
    n = len(poly)
    if n < 3:
        return False
    inside = False
    x1, y1 = poly[-1]
    for x2, y2 in poly:
        if (y1 > py) != (y2 > py):
            x_int = x1 + (py - y1) * (x2 - x1) / (y2 - y1)
            if px < x_int:
                inside = not inside
        x1, y1 = x2, y2
    return inside


def _segments_intersect_2d(
    a0: tuple[float, float],
    a1: tuple[float, float],
    b0: tuple[float, float],
    b1: tuple[float, float],
) -> tuple[bool, float, float]:
    rx, ry = a1[0] - a0[0], a1[1] - a0[1]
    sx, sy = b1[0] - b0[0], b1[1] - b0[1]
    denom = rx * sy - ry * sx
    if abs(denom) < 1e-12:
        return (False, 0.0, 0.0)
    qx, qy = b0[0] - a0[0], b0[1] - a0[1]
    t = (qx * sy - qy * sx) / denom
    u = (qx * ry - qy * rx) / denom
    if -1e-9 <= t <= 1.0 + 1e-9 and -1e-9 <= u <= 1.0 + 1e-9:
        return (True, max(0.0, min(1.0, t)), max(0.0, min(1.0, u)))
    return (False, t, u)


def _point_to_segment_2d(
    p: tuple[float, float], a: tuple[float, float], b: tuple[float, float]
) -> tuple[float, float]:
    abx, aby = b[0] - a[0], b[1] - a[1]
    l2 = abx * abx + aby * aby
    if l2 < 1e-12:
        return (_dist2(p, a), 0.0)
    t = max(0.0, min(1.0, ((p[0] - a[0]) * abx + (p[1] - a[1]) * aby) / l2))
    proj_x = a[0] + t * abx
    proj_y = a[1] + t * aby
    return (math.hypot(p[0] - proj_x, p[1] - proj_y), t)


def _point_to_segment_3d(
    p: tuple[float, float, float],
    a: tuple[float, float, float],
    b: tuple[float, float, float],
) -> tuple[float, float, tuple[float, float, float]]:
    abx, aby, abz = b[0] - a[0], b[1] - a[1], b[2] - a[2]
    l2 = abx * abx + aby * aby + abz * abz
    if l2 < 1e-12:
        return (_dist3(p, a), 0.0, a)
    t = max(
        0.0,
        min(
            1.0,
            ((p[0] - a[0]) * abx + (p[1] - a[1]) * aby + (p[2] - a[2]) * abz) / l2,
        ),
    )
    proj = (a[0] + t * abx, a[1] + t * aby, a[2] + t * abz)
    return (_dist3(p, proj), t, proj)


def _unit_vec3(
    a: tuple[float, float, float], b: tuple[float, float, float]
) -> tuple[float, float, float] | None:
    dx, dy, dz = b[0] - a[0], b[1] - a[1], b[2] - a[2]
    length = math.sqrt(dx * dx + dy * dy + dz * dz)
    if length < 1e-12:
        return None
    return (dx / length, dy / length, dz / length)


def _dist_point_to_obb_3d(
    p: tuple[float, float, float],
    obb_xy: Sequence[tuple[float, float]],
    z0: float,
    z1: float,
) -> float:
    px, py, pz = p
    if _point_in_poly_2d(px, py, obb_xy):
        d_xy = 0.0
    else:
        n_verts = len(obb_xy)
        d_xy = min(
            _point_to_segment_2d((px, py), obb_xy[i], obb_xy[(i + 1) % n_verts])[0]
            for i in range(n_verts)
        )
    if z0 <= pz <= z1:
        d_z = 0.0
    else:
        d_z = min(abs(pz - z0), abs(pz - z1))
    return math.hypot(d_xy, d_z)


def _signed_dist_to_line_2d(
    p: tuple[float, float], a: tuple[float, float], b: tuple[float, float]
) -> float:
    dx, dy = b[0] - a[0], b[1] - a[1]
    length = math.hypot(dx, dy)
    if length < 1e-12:
        return 0.0
    # Left normal (-dy, dx) / length
    return ((p[0] - a[0]) * (-dy) + (p[1] - a[1]) * dx) / length


def _angle_between_segments_deg(
    a0: tuple[float, float],
    a1: tuple[float, float],
    b0: tuple[float, float],
    b1: tuple[float, float],
) -> float:
    dax, day = a1[0] - a0[0], a1[1] - a0[1]
    dbx, dby = b1[0] - b0[0], b1[1] - b0[1]
    la = math.hypot(dax, day)
    lb = math.hypot(dbx, dby)
    if la < 1e-12 or lb < 1e-12:
        return 0.0
    cos_ang = abs(dax * dbx + day * dby) / (la * lb)
    cos_ang = min(1.0, max(0.0, cos_ang))
    return math.degrees(math.acos(cos_ang))


class _IndexedElem:
    """Lightweight meter-space solid proxy stored in the 2D spatial hash grid."""

    __slots__ = (
        "sync_key",
        "kind",
        "host_sync_key",
        "aabb",
        "z0",
        "z1",
        "thickness",
        "seg",
        "seg3d",
        "obb",
        "poly",
        "holes",
        "center_xy",
        "connectors",
        "cells",
        "is_large",
    )

    def __init__(
        self,
        sync_key: str,
        kind: str,
        host_sync_key: str | None,
        aabb: tuple[float, float, float, float, float, float],
        thickness: float,
        seg: tuple[tuple[float, float], tuple[float, float]] | None = None,
        seg3d: tuple[tuple[float, float, float], tuple[float, float, float]] | None = None,
        obb: tuple[tuple[float, float], tuple[float, float], tuple[float, float], tuple[float, float]] | None = None,
        poly: list[tuple[float, float]] | None = None,
        holes: list[list[tuple[float, float]]] | None = None,
        center_xy: tuple[float, float] | None = None,
        connectors: list[tuple[tuple[float, float, float], str | None]] | None = None,
    ) -> None:
        self.sync_key = sync_key
        self.kind = kind
        self.host_sync_key = host_sync_key
        self.aabb = aabb
        self.z0 = aabb[2]
        self.z1 = aabb[5]
        self.thickness = thickness
        self.seg = seg
        self.seg3d = seg3d
        self.obb = obb
        self.poly = poly
        self.holes = holes if holes is not None else []
        self.center_xy = (
            center_xy
            if center_xy is not None
            else ((aabb[0] + aabb[3]) * 0.5, (aabb[1] + aabb[4]) * 0.5)
        )
        self.connectors: list[tuple[tuple[float, float, float], str | None]] = (
            connectors if connectors is not None else []
        )
        self.cells: list[tuple[int, int]] = []
        self.is_large: bool = False


def _point_in_slab_2d(
    px: float,
    py: float,
    outer: Sequence[tuple[float, float]],
    holes: Sequence[Sequence[tuple[float, float]]],
) -> bool:
    if not _point_in_poly_2d(px, py, outer):
        return False
    for h in holes:
        if _point_in_poly_2d(px, py, h):
            return False
    return True


def _poly_edges_intersect(
    poly_a: Sequence[tuple[float, float]], poly_b: Sequence[tuple[float, float]]
) -> bool:
    na = len(poly_a)
    nb = len(poly_b)
    for i in range(na):
        a0 = poly_a[i]
        a1 = poly_a[(i + 1) % na]
        for j in range(nb):
            b0 = poly_b[j]
            b1 = poly_b[(j + 1) % nb]
            hit, _, _ = _segments_intersect_2d(a0, a1, b0, b1)
            if hit:
                return True
    return False


def _slab_vs_convex_overlap_m(slab: _IndexedElem, other: _IndexedElem) -> float:
    ax0, ay0, _, ax1, ay1, _ = slab.aabb
    bx0, by0, _, bx1, by1, _ = other.aabb
    ix = min(ax1, bx1) - max(ax0, bx0)
    iy = min(ay1, by1) - max(ay0, by0)
    if ix <= 1e-6 or iy <= 1e-6:
        return 0.0
    outer = slab.poly
    if not outer or len(outer) < 3:
        return min(ix, iy)
    quad = other.obb if other.obb is not None else _obb_from_aabb_xy(bx0, by0, bx1, by1)

    # Reject if completely inside one slab opening/hole
    for hole in slab.holes:
        if len(hole) >= 3 and all(_point_in_poly_2d(vx, vy, hole) for vx, vy in quad):
            if not _poly_edges_intersect(quad, hole):
                return 0.0

    # Check if any quad vertex or centroid lies in solid slab material
    cx = sum(v[0] for v in quad) * 0.25
    cy = sum(v[1] for v in quad) * 0.25
    if _point_in_slab_2d(cx, cy, outer, slab.holes):
        return min(ix, iy)
    for vx, vy in quad:
        if _point_in_slab_2d(vx, vy, outer, slab.holes):
            return min(ix, iy)

    # Check if any outer slab vertex lies inside quad (or edges intersect)
    for vx, vy in outer:
        if _point_in_poly_2d(vx, vy, quad):
            return min(ix, iy)
    if _poly_edges_intersect(quad, outer):
        return min(ix, iy)
    for hole in slab.holes:
        if len(hole) >= 3 and _poly_edges_intersect(quad, hole):
            return min(ix, iy)
    return 0.0


def _xy_penetration_m(a: _IndexedElem, b: _IndexedElem) -> float:
    if a.obb is not None and b.obb is not None:
        return _sat_obb_penetration(a.obb, b.obb)
    if a.poly is not None and b.poly is None:
        return _slab_vs_convex_overlap_m(a, b)
    if b.poly is not None and a.poly is None:
        return _slab_vs_convex_overlap_m(b, a)
    ix = min(a.aabb[3], b.aabb[3]) - max(a.aabb[0], b.aabb[0])
    iy = min(a.aabb[4], b.aabb[4]) - max(a.aabb[1], b.aabb[1])
    if ix <= 1e-6 or iy <= 1e-6:
        return 0.0
    if a.poly is not None and b.poly is not None:
        # Both are slabs: verify polygons actually overlap (not concave notches)
        if any(_point_in_slab_2d(vx, vy, b.poly, b.holes) for vx, vy in a.poly):
            return min(ix, iy)
        if any(_point_in_slab_2d(vx, vy, a.poly, a.holes) for vx, vy in b.poly):
            return min(ix, iy)
        if _poly_edges_intersect(a.poly, b.poly):
            return min(ix, iy)
        return 0.0
    return min(ix, iy)


def _compute_3d_iou(a: _IndexedElem, b: _IndexedElem, z_ov: float) -> float:
    if z_ov <= 0.0:
        return 0.0
    za = max(0.0, a.z1 - a.z0)
    zb = max(0.0, b.z1 - b.z0)
    if a.obb is not None and b.obb is not None:
        inter_poly = _clip_convex_poly_2d(a.obb, b.obb)
        inter_area = _poly_area_2d(inter_poly)
        if inter_area <= 1e-9:
            return 0.0
        vol_a = _poly_area_2d(a.obb) * za
        vol_b = _poly_area_2d(b.obb) * zb
        inter_vol = inter_area * z_ov
        union_vol = vol_a + vol_b - inter_vol
        return inter_vol / union_vol if union_vol > 1e-9 else 0.0
    ix = max(0.0, min(a.aabb[3], b.aabb[3]) - max(a.aabb[0], b.aabb[0]))
    iy = max(0.0, min(a.aabb[4], b.aabb[4]) - max(a.aabb[1], b.aabb[1]))
    inter_vol = ix * iy * z_ov
    vol_a = max(0.0, a.aabb[3] - a.aabb[0]) * max(0.0, a.aabb[4] - a.aabb[1]) * za
    vol_b = max(0.0, b.aabb[3] - b.aabb[0]) * max(0.0, b.aabb[4] - b.aabb[1]) * zb
    union_vol = vol_a + vol_b - inter_vol
    return inter_vol / union_vol if union_vol > 1e-9 else 0.0


def _is_wall_t_junction(stem: _IndexedElem, main: _IndexedElem) -> bool:
    assert stem.seg is not None and main.seg is not None
    s0, s1 = stem.seg
    m0, m1 = main.seg
    tol = main.thickness * 0.65 + 0.025
    far_limit = main.thickness * 0.5 + 0.025
    for p, q in ((s0, s1), (s1, s0)):
        d_perp, _ = _point_to_segment_2d(p, m0, m1)
        if d_perp <= tol:
            sd_p = _signed_dist_to_line_2d(p, m0, m1)
            sd_q = _signed_dist_to_line_2d(q, m0, m1)
            if abs(sd_q) <= main.thickness * 0.5:
                continue
            if sd_p * sd_q < 0.0 and abs(sd_p) > far_limit:
                continue
            return True
    return False


def _is_structural_joint_exclusion(a: _IndexedElem, b: _IndexedElem) -> bool:
    # 3 & 4. Wall-Wall L-Corner and T-Junction
    if a.kind == "wall" and b.kind == "wall" and a.seg is not None and b.seg is not None:
        a0, a1 = a.seg
        b0, b1 = b.seg
        ang = _angle_between_segments_deg(a0, a1, b0, b1)
        if ang > 10.0:
            # 3. Wall-Wall L-Corner
            l_tol = max(a.thickness, b.thickness) * 0.75 + 0.05
            min_ep = min(_dist2(a0, b0), _dist2(a0, b1), _dist2(a1, b0), _dist2(a1, b1))
            if min_ep <= l_tol:
                hit, ta, tb = _segments_intersect_2d(a0, a1, b0, b1)
                if not (hit and 0.25 <= ta <= 0.75 and 0.25 <= tb <= 0.75):
                    return True
            # 4. Wall-Wall T-Junction
            if _is_wall_t_junction(a, b) or _is_wall_t_junction(b, a):
                return True
        return False

    # 5. Beam-Column / Beam-Wall End Bearing
    if a.kind == "beam" and b.kind in ("column", "wall"):
        beam, support = a, b
    elif b.kind == "beam" and a.kind in ("column", "wall"):
        beam, support = b, a
    else:
        return False

    if beam.seg is None:
        return False
    b0, b1 = beam.seg
    tol = max(beam.thickness, support.thickness) * 0.65 + 0.05

    if support.kind == "column":
        _, t_col = _point_to_segment_2d(support.center_xy, b0, b1)
        if 0.25 <= t_col <= 0.75:
            return False
        return _dist2(b0, support.center_xy) <= tol or _dist2(b1, support.center_xy) <= tol

    if support.kind == "wall" and support.seg is not None:
        w0, w1 = support.seg
        b_mid = ((b0[0] + b1[0]) * 0.5, (b0[1] + b1[1]) * 0.5)
        d_mid, _ = _point_to_segment_2d(b_mid, w0, w1)
        if d_mid <= (beam.thickness + support.thickness) * 0.5:
            return False
        hit, t_beam, _ = _segments_intersect_2d(b0, b1, w0, w1)
        if hit and 0.25 <= t_beam <= 0.75:
            return False
        far_limit = support.thickness * 0.5 + 0.05
        for p, q in ((b0, b1), (b1, b0)):
            d_p, _ = _point_to_segment_2d(p, w0, w1)
            if d_p <= tol:
                sd_p = _signed_dist_to_line_2d(p, w0, w1)
                sd_q = _signed_dist_to_line_2d(q, w0, w1)
                if sd_p * sd_q < 0.0 and abs(sd_p) > far_limit:
                    continue
                return True
    return False


def _is_mep_joint_exclusion(a: _IndexedElem, b: _IndexedElem) -> bool:
    """Smart MEP topological joint exclusions (only between two MEP primitives)."""
    if a.kind not in _MEP_KINDS or b.kind not in _MEP_KINDS:
        return False

    # 1. Explicit connectors[*].connected_to match
    if any(cto == b.sync_key for _, cto in a.connectors) or any(
        cto == a.sync_key for _, cto in b.connectors
    ):
        return True

    # 2. Linear MEP-to-MEP node connection (elbow / continuation / tee branch)
    if (
        a.kind in _LINEAR_MEP_KINDS
        and b.kind in _LINEAR_MEP_KINDS
        and a.seg3d is not None
        and b.seg3d is not None
    ):
        a0, a1 = a.seg3d
        b0, b1 = b.seg3d
        tol = max(a.thickness, b.thickness) * 0.65 + _MEP_NODE_CONNECT_TOL_M

        # 2a. End-to-end elbow or continuation (reject collinear fold-back overlap)
        for pa, qa in ((a0, a1), (a1, a0)):
            for pb, qb in ((b0, b1), (b1, b0)):
                if _dist3(pa, pb) <= tol:
                    va = _unit_vec3(pa, qa)
                    vb = _unit_vec3(pb, qb)
                    if va is None or vb is None:
                        return True
                    dot_out = va[0] * vb[0] + va[1] * vb[1] + va[2] * vb[2]
                    if dot_out <= 0.85:
                        return True

        # 2b. End-to-midspan tee / wye branch (reject mid-span crossing and collinear overlap)
        for stem, main in ((a, b), (b, a)):
            assert stem.seg3d is not None and main.seg3d is not None
            s0, s1 = stem.seg3d
            m0, m1 = main.seg3d
            far_limit = main.thickness * 0.5 + 0.025
            for p, q in ((s0, s1), (s1, s0)):
                d_p, _, proj_p = _point_to_segment_3d(p, m0, m1)
                if d_p <= tol:
                    d_q, _, proj_q = _point_to_segment_3d(q, m0, m1)
                    if d_q <= max(stem.thickness, main.thickness) * 0.5:
                        continue
                    vp = (p[0] - proj_p[0], p[1] - proj_p[1], p[2] - proj_p[2])
                    vq = (q[0] - proj_q[0], q[1] - proj_q[1], q[2] - proj_q[2])
                    dot_pq = vp[0] * vq[0] + vp[1] * vq[1] + vp[2] * vq[2]
                    if dot_pq < 0.0 and d_p > far_limit:
                        continue
                    return True
        return False

    # 3. Linear MEP endpoint terminating on/inside mep_equipment nozzle or footprint
    if a.kind in _LINEAR_MEP_KINDS and b.kind == "mep_equipment":
        lin, equip = a, b
    elif b.kind in _LINEAR_MEP_KINDS and a.kind == "mep_equipment":
        lin, equip = b, a
    else:
        return False

    if lin.seg3d is None:
        return False
    p0, p1 = lin.seg3d
    tol = lin.thickness * 0.65 + _MEP_NODE_CONNECT_TOL_M

    for cpt, _ in equip.connectors:
        if _dist3(p0, cpt) <= tol or _dist3(p1, cpt) <= tol:
            return True

    equip_obb = (
        equip.obb
        if equip.obb is not None
        else _obb_from_aabb_xy(equip.aabb[0], equip.aabb[1], equip.aabb[3], equip.aabb[4])
    )
    d0 = _dist_point_to_obb_3d(p0, equip_obb, equip.z0, equip.z1)
    d1 = _dist_point_to_obb_3d(p1, equip_obb, equip.z0, equip.z1)
    return min(d0, d1) <= tol


def _extract_loop_xy_m(
    loop_obj: Any, scale: float
) -> tuple[list[tuple[float, float]], float | None]:
    if isinstance(loop_obj, dict) and "boundary" in loop_obj:
        loop_obj = loop_obj["boundary"]
    if not isinstance(loop_obj, (list, tuple)) or not loop_obj:
        return [], None
    pts_xy: list[tuple[float, float]] = []
    first_z: float | None = None
    first_item = loop_obj[0]
    if isinstance(first_item, dict):
        for seg in loop_obj:
            ct = str(seg.get("type") or "").lower()
            if ct == "line":
                s = _pt3_m(seg.get("start"), scale)
                if s is not None:
                    if first_z is None:
                        first_z = s[2]
                    pts_xy.append((s[0], s[1]))
            elif ct == "arc":
                pts = _curve_sample_pts_m(seg, scale)
                for p in pts[:-1] if len(pts) >= 2 else pts:
                    if first_z is None:
                        first_z = p[2]
                    pts_xy.append((p[0], p[1]))
            elif ct == "nurbs":
                pts = _curve_sample_pts_m(seg, scale)
                take = pts if len(loop_obj) == 1 else pts[:-1]
                for p in take:
                    if first_z is None:
                        first_z = p[2]
                    pts_xy.append((p[0], p[1]))
            else:
                eps = _curve_endpoints_m(seg, scale)
                if eps is not None:
                    if first_z is None:
                        first_z = eps[0][2]
                    pts_xy.append((eps[0][0], eps[0][1]))
    else:
        for raw in loop_obj:
            p = _pt3_m(raw, scale)
            if p is not None:
                if first_z is None:
                    first_z = p[2]
                pts_xy.append((p[0], p[1]))
        if len(pts_xy) >= 2 and _dist2(pts_xy[0], pts_xy[-1]) <= 1e-6:
            pts_xy.pop()
    return pts_xy, first_z


def _validate_loop_geometry(
    loop_obj: Any,
    scale: float,
    label: str,
    sync_key: str,
    errors: list[GuardrailFinding],
) -> None:
    if isinstance(loop_obj, dict) and "boundary" in loop_obj:
        loop_obj = loop_obj["boundary"]
    if not isinstance(loop_obj, (list, tuple)) or not loop_obj:
        errors.append(
            {
                "code": "UNCLOSED_LOOP",
                "severity": "error",
                "sync_key": sync_key,
                "message": f"{label} is empty (requires at least 3 distinct vertices).",
                "hint": "Provide a closed loop of at least 3 non-collinear segments (e.g. via rect_loop() or poly_loop()).",
                "metrics": {"location": label, "vertex_count": 0},
            }
        )
        return

    first_item = loop_obj[0]
    if isinstance(first_item, dict):
        # Curve-segment loop (standard Scene/BIM IR v0.1 format)
        segs_ep: list[tuple[tuple[float, float, float], tuple[float, float, float]]] = []
        verts_3d: list[tuple[float, float, float]] = []
        shortest_m: float | None = None
        for seg in loop_obj:
            seg_len = _curve_min_len_m(seg, scale)
            if seg_len is not None and seg_len < _MIN_SEGMENT_M:
                if shortest_m is None or seg_len < shortest_m:
                    shortest_m = seg_len
            eps = _curve_endpoints_m(seg, scale)
            if eps is not None:
                segs_ep.append(eps)
            spts = _curve_sample_pts_m(seg, scale)
            if len(spts) >= 2:
                verts_3d.extend(spts[:-1])
            elif spts:
                verts_3d.extend(spts)

        if shortest_m is not None:
            errors.append(
                {
                    "code": "SHORT_SEGMENT",
                    "severity": "error",
                    "sync_key": sync_key,
                    "message": f"{label} contains a segment shorter than 5 mm ({shortest_m * 1000.0:.2f} mm).",
                    "hint": "Remove micro-segments or increase edge length to at least 5 mm.",
                    "metrics": {"length_mm": round(shortest_m * 1000.0, 2), "location": label},
                }
            )

        # Count unique vertices (within 1e-6 m)
        unique_verts: list[tuple[float, float, float]] = []
        for v in verts_3d:
            if not any(_dist3(v, u) <= 1e-6 for u in unique_verts):
                unique_verts.append(v)

        if len(unique_verts) < 3:
            errors.append(
                {
                    "code": "UNCLOSED_LOOP",
                    "severity": "error",
                    "sync_key": sync_key,
                    "message": f"{label} has only {len(unique_verts)} distinct vertices (minimum 3 required).",
                    "hint": "Supply at least 3 distinct non-collinear vertices forming a closed loop.",
                    "metrics": {"vertex_count": len(unique_verts), "location": label},
                }
            )
            return

        max_gap = 0.0
        n_segs = len(segs_ep)
        for i in range(n_segs):
            gap = _dist3(segs_ep[i][1], segs_ep[(i + 1) % n_segs][0])
            if gap > max_gap:
                max_gap = gap
        if max_gap > _LOOP_GAP_TOL_M:
            errors.append(
                {
                    "code": "UNCLOSED_LOOP",
                    "severity": "error",
                    "sync_key": sync_key,
                    "message": f"{label} is not closed (endpoint gap = {max_gap * 1000.0:.2f} mm > 0.5 mm).",
                    "hint": "Snap the end of each segment to the start of the next segment (or use poly_loop()/rect_loop()).",
                    "metrics": {"gap_mm": round(max_gap * 1000.0, 2), "location": label},
                }
            )
            return

        area = _poly_area_3d(unique_verts)
        if area < 1e-6:
            errors.append(
                {
                    "code": "DEGENERATE_LOOP",
                    "severity": "error",
                    "sync_key": sync_key,
                    "message": f"{label} is degenerate (collinear / zero area).",
                    "hint": "Ensure loop vertices span a non-zero area and are not collinear.",
                    "metrics": {"area_m2": round(area, 6), "location": label},
                }
            )
        return

    # Raw vertex list fallback (e.g. [[x, y, z], ...])
    raw_pts = [p for raw in loop_obj if (p := _pt3_m(raw, scale)) is not None]
    if len(raw_pts) >= 2:
        closing_gap = _dist3(raw_pts[0], raw_pts[-1])
        if closing_gap <= _LOOP_GAP_TOL_M:
            raw_pts = raw_pts[:-1]
        elif _LOOP_GAP_TOL_M < closing_gap <= _SLOPPY_LOOP_MAX_GAP_M:
            errors.append(
                {
                    "code": "UNCLOSED_LOOP",
                    "severity": "error",
                    "sync_key": sync_key,
                    "message": f"{label} has a nearly-closed endpoint gap of {closing_gap * 1000.0:.2f} mm (> 0.5 mm).",
                    "hint": "Snap the final closing vertex exactly to the first vertex or omit the repeated closing vertex.",
                    "metrics": {"gap_mm": round(closing_gap * 1000.0, 2), "location": label},
                }
            )
            return

    unique_pts: list[tuple[float, float, float]] = []
    for p in raw_pts:
        if not any(_dist3(p, u) <= 1e-6 for u in unique_pts):
            unique_pts.append(p)
    if len(unique_pts) < 3:
        errors.append(
            {
                "code": "UNCLOSED_LOOP",
                "severity": "error",
                "sync_key": sync_key,
                "message": f"{label} has only {len(unique_pts)} distinct vertices (minimum 3 required).",
                "hint": "Supply at least 3 distinct non-collinear vertices forming a closed loop.",
                "metrics": {"vertex_count": len(unique_pts), "location": label},
            }
        )
        return

    shortest_edge: float | None = None
    n_pts = len(raw_pts)
    for i in range(n_pts):
        edge_len = _dist3(raw_pts[i], raw_pts[(i + 1) % n_pts])
        if edge_len < _MIN_SEGMENT_M and (shortest_edge is None or edge_len < shortest_edge):
            shortest_edge = edge_len
    if shortest_edge is not None:
        errors.append(
            {
                "code": "SHORT_SEGMENT",
                "severity": "error",
                "sync_key": sync_key,
                "message": f"{label} contains an edge shorter than 5 mm ({shortest_edge * 1000.0:.2f} mm).",
                "hint": "Remove micro-edges or increase edge length to at least 5 mm.",
                "metrics": {"length_mm": round(shortest_edge * 1000.0, 2), "location": label},
            }
        )

    area = _poly_area_3d(unique_pts)
    if area < 1e-6:
        errors.append(
            {
                "code": "DEGENERATE_LOOP",
                "severity": "error",
                "sync_key": sync_key,
                "message": f"{label} is degenerate (collinear / zero area).",
                "hint": "Ensure loop vertices span a non-zero area and are not collinear.",
                "metrics": {"area_m2": round(area, 6), "location": label},
            }
        )


def _num(v: float) -> float:
    r = round(float(v), 4)
    return 0.0 if r == 0.0 else r


def _pt3(p: Sequence[float]) -> list[float]:
    if len(p) == 2:
        return [_num(p[0]), _num(p[1]), 0.0]
    if len(p) >= 3:
        return [_num(p[0]), _num(p[1]), _num(p[2])]
    raise ValueError(f"Expected 2D or 3D point, got {p!r}")


def sanitize_sync_key(raw: str, prefix: str = "") -> str:
    """Convert arbitrary text (including spaces/Cyrillic/slashes) into a valid IR sync_key."""
    s = raw.strip().replace("\\", "/")
    s = re.sub(r"\s+", "_", s)
    s = re.sub(r"[^A-Za-z0-9._:/-]", "_", s)
    s = re.sub(r"_+", "_", s).strip("_/")
    if not s:
        s = "item"
    full = f"{prefix}{s}" if prefix else s
    if len(full) > 200:
        full = full[:200]
    return full


def line(start: Sequence[float], end: Sequence[float]) -> dict[str, Any]:
    return {"type": "line", "start": _pt3(start), "end": _pt3(end)}


def arc(start: Sequence[float], mid: Sequence[float], end: Sequence[float]) -> dict[str, Any]:
    return {"type": "arc", "start": _pt3(start), "mid": _pt3(mid), "end": _pt3(end)}


def nurbs(
    control_points: Sequence[Sequence[float]],
    knots: Sequence[float],
    degree: int = 3,
    weights: Sequence[float] | None = None,
) -> dict[str, Any]:
    c: dict[str, Any] = {
        "type": "nurbs",
        "degree": int(degree),
        "control_points": [_pt3(p) for p in control_points],
        "knots": [_num(k) for k in knots],
    }
    if weights is not None:
        c["weights"] = [_num(w) for w in weights]
    return c


def poly_loop(points: Sequence[Sequence[float]], z: float | None = None) -> list[dict[str, Any]]:
    """Build a closed CurveLoop of line segments from ordered polygon vertices."""
    pts: list[list[float]] = []
    for p in points:
        pt = _pt3(p)
        if z is not None:
            pt[2] = _num(z)
        pts.append(pt)
    if len(pts) >= 2 and pts[0] == pts[-1]:
        pts = pts[:-1]
    if len(pts) < 3:
        raise ValueError("poly_loop requires at least 3 distinct vertices.")
    segs: list[dict[str, Any]] = []
    n = len(pts)
    for i in range(n):
        segs.append(line(pts[i], pts[(i + 1) % n]))
    return segs


def rect_loop(
    x: float,
    y: float,
    width: float,
    depth: float,
    z: float = 0.0,
    ccw: bool = True,
) -> list[dict[str, Any]]:
    """Build a closed rectangular CurveLoop (CCW for outer slab boundary, CW for openings)."""
    pts = [
        (x, y, z),
        (x + width, y, z),
        (x + width, y + depth, z),
        (x, y + depth, z),
    ]
    if not ccw:
        pts.reverse()
    return poly_loop(pts)


def curtain_door_family(
    name: str,
    width: float,
    height: float,
    depth: float = 60.0,
    frame_material: str | None = None,
    glass_material: str | None = None,
    stile: float = 70.0,
    glass_thickness: float = 24.0,
) -> dict[str, Any]:
    """Glazed door leaf (mm) for one curtain wall cell: hinges at -X, opens to +Y, with its 90 degree swing in plan."""
    leaf = min(depth, 60.0) / 2.0
    g = glass_thickness / 2.0

    def box(form_id: str, x0: str, x1: str, z0: str, z1: str, half: float, material: str | None) -> dict[str, Any]:
        form: dict[str, Any] = {
            "id": form_id, "kind": "box_extrusion", "is_void": False,
            "x0": x0, "x1": x1, "y0": f"{-half:g}", "y1": f"{half:g}", "z0": z0, "z1": z1,
        }
        if material:
            form["material"] = material
        return form

    left, right = "-Width/2", "Width/2"
    in_l, in_r = f"-Width/2 + {stile:g}", f"Width/2 - {stile:g}"
    forms = [
        box("stile_hinge", left, in_l, "0", "Height", leaf, frame_material),
        box("stile_lock", in_r, right, "0", "Height", leaf, frame_material),
        box("rail_bottom", in_l, in_r, "0", f"{stile:g}", leaf, frame_material),
        box("rail_top", in_l, in_r, f"Height - {stile:g}", "Height", leaf, frame_material),
        box("glass", in_l, in_r, f"{stile:g}", f"Height - {stile:g}", g, glass_material),
    ]
    type_name = f"{width:g}x{height:g}"
    return {
        "key": sanitize_sync_key(name),
        "name": name,
        "category": "OST_Doors",
        "hosting": "curtain_panel",
        "parameters": [
            {"key": "Width", "name": "Width", "spec": "length", "scope": "type", "default": _num(width)},
            {"key": "Height", "name": "Height", "spec": "length", "scope": "type", "default": _num(height)},
        ],
        "types": [{"key": type_name, "name": type_name, "values": {"Width": _num(width), "Height": _num(height)}}],
        "parametric": {
            "forms": forms,
            "symbols_2d": [
                {"type": "line", "x0": left, "y0": "0", "x1": left, "y1": "Width"},
                {"type": "arc", "cx": left, "cy": "0", "radius": "Width", "start_deg": 0.0, "end_deg": 90.0},
            ],
        },
    }


def mep_connector(
    point: Sequence[float],
    *,
    id: str | None = None,
    direction: Sequence[float] | None = None,
    domain: str | None = None,
    shape: str | None = None,
    diameter_mm: float | None = None,
    width_mm: float | None = None,
    height_mm: float | None = None,
    flow_direction: str | None = None,
    connected_to: str | None = None,
) -> dict[str, Any]:
    """Build a Scene/BIM IR v0.2 MEP connector dictionary (#/$defs/mep_connector)."""
    conn: dict[str, Any] = {"point": _pt3(point)}
    if id is not None:
        cid = str(id)
        if not cid:
            raise ValueError("mep_connector 'id' must be non-empty when specified.")
        conn["id"] = cid
    if direction is not None:
        conn["direction"] = _pt3(direction)
    if domain is not None:
        dom = str(domain)
        if dom not in _MEP_CONNECTOR_DOMAINS:
            raise ValueError(
                f"Unsupported MEP connector domain '{dom}'; expected one of {sorted(_MEP_CONNECTOR_DOMAINS)}."
            )
        conn["domain"] = dom
    if shape is not None:
        shp = str(shape)
        if shp not in _MEP_CONNECTOR_SHAPES:
            raise ValueError(
                f"Unsupported MEP connector shape '{shp}'; expected one of {sorted(_MEP_CONNECTOR_SHAPES)}."
            )
        conn["shape"] = shp
    if diameter_mm is not None:
        d = _num(diameter_mm)
        if d <= 0.0:
            raise ValueError("mep_connector 'diameter_mm' must be > 0.")
        conn["diameter_mm"] = d
    if width_mm is not None:
        w = _num(width_mm)
        if w <= 0.0:
            raise ValueError("mep_connector 'width_mm' must be > 0.")
        conn["width_mm"] = w
    if height_mm is not None:
        h = _num(height_mm)
        if h <= 0.0:
            raise ValueError("mep_connector 'height_mm' must be > 0.")
        conn["height_mm"] = h
    if flow_direction is not None:
        fd = str(flow_direction)
        if fd not in _MEP_FLOW_DIRECTIONS:
            raise ValueError(
                f"Unsupported MEP flow_direction '{fd}'; expected one of {sorted(_MEP_FLOW_DIRECTIONS)}."
            )
        conn["flow_direction"] = fd
    if connected_to is not None:
        cto = str(connected_to)
        if not _SYNC_KEY_RE.match(cto) or len(cto) > 200:
            raise ValueError(f"Invalid connected_to sync_key '{cto}'.")
        conn["connected_to"] = cto
    return conn


def box_mesh(
    origin: Sequence[float] = (0.0, 0.0, 0.0),
    size: Sequence[float] = (1000.0, 1000.0, 1000.0),
) -> dict[str, Any]:
    """Generate a closed triangulated 3D box mesh (12 triangles, 8 vertices) for DirectShape / ComponentFamily."""
    ox, oy, oz = _pt3(origin)
    sx, sy, sz = _pt3(size)
    verts = [
        [_num(ox), _num(oy), _num(oz)],
        [_num(ox + sx), _num(oy), _num(oz)],
        [_num(ox + sx), _num(oy + sy), _num(oz)],
        [_num(ox), _num(oy + sy), _num(oz)],
        [_num(ox), _num(oy), _num(oz + sz)],
        [_num(ox + sx), _num(oy), _num(oz + sz)],
        [_num(ox + sx), _num(oy + sy), _num(oz + sz)],
        [_num(ox), _num(oy + sy), _num(oz + sz)],
    ]
    faces = [
        [0, 2, 1], [0, 3, 2],  # bottom (-Z)
        [4, 5, 6], [4, 6, 7],  # top (+Z)
        [0, 1, 5], [0, 5, 4],  # front (-Y)
        [2, 3, 7], [2, 7, 6],  # back (+Y)
        [1, 2, 6], [1, 6, 5],  # right (+X)
        [3, 0, 4], [3, 4, 7],  # left (-X)
    ]
    return {"vertices": verts, "faces": faces}


def _vec3_to_list(v: Any, scale: float = 1.0, offset: Sequence[float] = (0.0, 0.0, 0.0)) -> list[float]:
    if hasattr(v, "X") and hasattr(v, "Y") and hasattr(v, "Z"):
        x, y, z = float(v.X), float(v.Y), float(v.Z)
    elif hasattr(v, "x") and hasattr(v, "y") and hasattr(v, "z"):
        x, y, z = float(v.x), float(v.y), float(v.z)
    else:
        x, y, z = float(v[0]), float(v[1]), float(v[2])
    return [
        _num(x * scale + offset[0]),
        _num(y * scale + offset[1]),
        _num(z * scale + offset[2]),
    ]


def extract_mesh(
    obj: Any,
    tolerance: float = 0.5,
    angular_tolerance: float = 0.2,
    scale: float = 1.0,
    offset: Sequence[float] = (0.0, 0.0, 0.0),
) -> dict[str, Any]:
    """Extract an IR inline_mesh {vertices, faces} from build123d, CadQuery, trimesh, or (verts, faces)."""
    # 1. Already an inline_mesh dict
    if isinstance(obj, dict) and "vertices" in obj and "faces" in obj:
        verts = [_vec3_to_list(v, scale, offset) for v in obj["vertices"]]
        faces = [[int(i) for i in f] for f in obj["faces"]]
        return {"vertices": verts, "faces": faces}

    # 2. Tuple (vertices, faces)
    if isinstance(obj, tuple) and len(obj) == 2:
        raw_v, raw_f = obj
        verts = [_vec3_to_list(v, scale, offset) for v in raw_v]
        faces = [[int(i) for i in f] for f in raw_f]
        return {"vertices": verts, "faces": faces}

    # 3. trimesh.Trimesh (vertices/faces are array properties, not BRep methods like build123d/CadQuery!)
    if (
        hasattr(obj, "vertices")
        and hasattr(obj, "faces")
        and not callable(obj.vertices)
        and not callable(obj.faces)
    ):
        verts = [_vec3_to_list(v, scale, offset) for v in obj.vertices]
        faces = [[int(i) for i in f] for f in obj.faces]
        return {"vertices": verts, "faces": faces}

    # 4. CadQuery Workplane (.val() -> Shape) or build123d BuildPart (.part -> Shape)
    target = obj
    if hasattr(target, "part") and callable(getattr(getattr(target, "part"), "tessellate", None)):
        target = target.part
    elif hasattr(target, "val") and callable(target.val):
        try:
            target = target.val()
        except Exception:
            pass

    # 5. OCCT-backed Shape (build123d Shape/Part/Compound or CadQuery Shape)
    if hasattr(target, "tessellate") and callable(target.tessellate):
        try:
            raw_v, raw_f = target.tessellate(tolerance, angular_tolerance)
        except TypeError:
            raw_v, raw_f = target.tessellate(tolerance)
        verts = [_vec3_to_list(v, scale, offset) for v in raw_v]
        faces = [[int(i) for i in f] for f in raw_f]
        if len(verts) < 3 or len(faces) < 1:
            raise ValueError("Tessellation returned empty mesh (< 3 vertices or 0 faces).")
        return {"vertices": verts, "faces": faces}

    raise TypeError(
        f"Unsupported 3D object type '{type(obj).__name__}'. "
        "Expected build123d Shape/Part, CadQuery Workplane/Shape, trimesh.Trimesh, (verts, faces), or inline_mesh dict."
    )


BIMMUX_VERSION = "0.8.8"


def _resolve_bimmux_version() -> str:
    root = Path(__file__).resolve().parents[3]
    ver_file = root / "VERSION"
    if ver_file.is_file():
        txt = ver_file.read_text(encoding="utf-8").strip().lstrip("vV")
        if txt:
            return txt
    return BIMMUX_VERSION


class Scene:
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

    def _load_base_scene(self, base_scene: dict[str, Any] | str | Path) -> None:
        if isinstance(base_scene, (str, Path)):
            doc = json.loads(Path(base_scene).read_text(encoding="utf-8"))
        elif isinstance(base_scene, dict):
            doc = base_scene
        else:
            raise TypeError(f"Unsupported base_scene type '{type(base_scene).__name__}'.")
        base_units = str(doc.get("units") or "mm").lower()
        base_scale = 1.0 if base_units == "m" else 0.001
        elems = doc.get("elements") or []
        # Pass 1: levels & hosted openings so dependent elements resolve elevations & slab holes
        for el in elems:
            if not isinstance(el, dict):
                continue
            kind = str(el.get("kind") or "").lower()
            if kind == "level":
                self._register_level(el, base_scale)
            elif kind == "opening":
                self._register_opening(el, base_scale)
        # Pass 2: solid elements
        for el in elems:
            if not isinstance(el, dict):
                continue
            kind = str(el.get("kind") or "").lower()
            if kind not in ("level", "opening"):
                self._index_element(el, base_scale)

    def _register_level(self, el: dict[str, Any], scale: float) -> None:
        try:
            z = float(el.get("elevation", 0.0)) * scale
        except (TypeError, ValueError):
            return
        if not math.isfinite(z):
            return
        name = el.get("name")
        if name:
            self._levels_z[str(name).strip().lower()] = z
        sk = el.get("sync_key")
        if sk:
            self._levels_z[str(sk).strip().lower()] = z
        if not any(abs(z - existing) <= 1e-6 for existing in self._level_elevations):
            self._level_elevations.append(z)

    def _register_opening(self, el: dict[str, Any], scale: float) -> None:
        host_sk = str(el.get("host_sync_key") or "").strip().lower()
        if not host_sk:
            return
        pts_xy, _ = _extract_loop_xy_m(el.get("boundary"), scale)
        if len(pts_xy) >= 3:
            self._hosted_openings.setdefault(host_sk, []).append(pts_xy)
            # Attach to already-indexed host slab if present
            for existing in self._indexed_by_key.values():
                if existing.sync_key.lower() == host_sk and existing.poly is not None:
                    existing.holes.append(pts_xy)

    def _build_indexed_elem(self, el: dict[str, Any], scale: float) -> _IndexedElem | None:
        kind = str(el.get("kind") or "").lower()
        if kind in ("level", "grid", "room", "area", "room_separator", "opening", ""):
            return None
        sk = str(el.get("sync_key") or "")
        host_sk_raw = el.get("host_sync_key")
        host_sk = str(host_sk_raw) if host_sk_raw else None
        lvl_key = str(el.get("level") or "").strip().lower()
        lvl_z = self._levels_z.get(lvl_key)
        default_wall_h_m = _WALL_DEFAULT_HEIGHT_M
        default_col_h_m = _COLUMN_DEFAULT_HEIGHT_M

        if kind == "wall":
            thick = self._dim_hints.wall_thickness(el, scale)
            curve = el.get("curve")
            if isinstance(curve, dict):
                eps = _curve_endpoints_m(curve, scale)
                if eps is None:
                    return None
                p0, p1 = eps
                base_off = float(el.get("base_offset", 0.0)) * scale
                if abs(p0[2]) < 1e-6 and abs(p1[2]) < 1e-6 and lvl_z is not None:
                    z0 = lvl_z + base_off
                elif lvl_z is not None and abs(p0[2] - (lvl_z + base_off)) < 1e-3:
                    z0 = p0[2]
                else:
                    z0 = p0[2] + base_off
                top_key = str(el.get("top_level") or "").strip().lower()
                if top_key and top_key in self._levels_z:
                    z1 = self._levels_z[top_key] + float(el.get("top_offset", 0.0)) * scale
                else:
                    h_raw = el.get("height")
                    h_m = float(h_raw) * scale if h_raw is not None else default_wall_h_m
                    z1 = z0 + h_m
                if z1 < z0:
                    z0, z1 = z1, z0
                seg = ((p0[0], p0[1]), (p1[0], p1[1]))
                obb = _obb_from_segment(seg[0], seg[1], thick)
                xs = (obb[0][0], obb[1][0], obb[2][0], obb[3][0])
                ys = (obb[0][1], obb[1][1], obb[2][1], obb[3][1])
                return _IndexedElem(
                    sync_key=sk,
                    kind="wall",
                    host_sync_key=host_sk,
                    aabb=(min(xs), min(ys), z0, max(xs), max(ys), z1),
                    thickness=thick,
                    seg=seg,
                    obb=obb,
                )
            prof = el.get("profile")
            if isinstance(prof, list) and prof:
                pts3: list[tuple[float, float, float]] = []
                for seg in prof:
                    pts3.extend(_curve_sample_pts_m(seg, scale))
                if len(pts3) < 3:
                    return None
                x0 = min(p[0] for p in pts3)
                x1 = max(p[0] for p in pts3)
                y0 = min(p[1] for p in pts3)
                y1 = max(p[1] for p in pts3)
                z0 = min(p[2] for p in pts3)
                z1 = max(p[2] for p in pts3)
                if (x1 - x0) < 0.02:
                    x0 -= thick * 0.5
                    x1 += thick * 0.5
                if (y1 - y0) < 0.02:
                    y0 -= thick * 0.5
                    y1 += thick * 0.5
                return _IndexedElem(
                    sync_key=sk,
                    kind="wall",
                    host_sync_key=host_sk,
                    aabb=(x0, y0, z0, x1, y1, z1),
                    thickness=thick,
                    obb=_obb_from_aabb_xy(x0, y0, x1, y1),
                )
            return None

        if kind in ("floor", "roof", "ceiling", "toposolid"):
            pts_xy, first_z = _extract_loop_xy_m(el.get("boundary"), scale)
            if len(pts_xy) < 3:
                return None
            holes: list[list[tuple[float, float]]] = []
            for op in el.get("openings") or []:
                h_pts, _ = _extract_loop_xy_m(op, scale)
                if len(h_pts) >= 3:
                    holes.append(h_pts)
            extra_holes = self._hosted_openings.get(sk.lower())
            if extra_holes:
                holes.extend(extra_holes)
            off = float(el.get("offset", 0.0)) * scale
            if lvl_z is not None:
                if (
                    first_z is not None
                    and abs(first_z) > 1e-6
                    and abs(first_z - lvl_z) > _FLOATING_Z_TOL_M
                    and abs(off) < 1e-6
                ):
                    z_ref = first_z
                else:
                    z_ref = lvl_z + off
            else:
                z_ref = (first_z if first_z is not None else 0.0) + off
            thick = self._dim_hints.slab_thickness(el, kind, scale)
            z0, z1 = (z_ref, z_ref + thick) if kind == "roof" else (z_ref - thick, z_ref)
            x0 = min(p[0] for p in pts_xy)
            x1 = max(p[0] for p in pts_xy)
            y0 = min(p[1] for p in pts_xy)
            y1 = max(p[1] for p in pts_xy)
            return _IndexedElem(
                sync_key=sk,
                kind=kind,
                host_sync_key=host_sk,
                aabb=(x0, y0, z0, x1, y1, z1),
                thickness=thick,
                poly=pts_xy,
                holes=holes,
            )

        if kind == "column":
            bp = _pt3_m(el.get("base_point"), scale)
            if bp is None:
                return None
            col_w, col_d = self._dim_hints.column_dims(el, scale)
            base_off = float(el.get("base_offset", 0.0)) * scale
            if abs(bp[2]) < 1e-6 and lvl_z is not None:
                z0 = lvl_z + base_off
            else:
                z0 = bp[2] + base_off
            tp = _pt3_m(el.get("top_point"), scale) if el.get("top_point") is not None else None
            top_key = str(el.get("top_level") or "").strip().lower()
            if tp is not None:
                z1 = tp[2]
            elif top_key and top_key in self._levels_z:
                z1 = self._levels_z[top_key] + float(el.get("top_offset", 0.0)) * scale
            else:
                h_raw = el.get("height")
                h_m = float(h_raw) * scale if h_raw is not None else default_col_h_m
                z1 = z0 + h_m
            if z1 < z0:
                z0, z1 = z1, z0
            rot_deg = float(el.get("rotation_deg", 0.0))
            obb = _obb_from_center(bp[0], bp[1], col_w, col_d, rot_deg)
            xs = [p[0] for p in obb]
            ys = [p[1] for p in obb]
            if tp is not None and _dist2((bp[0], bp[1]), (tp[0], tp[1])) > 1e-3:
                obb_top = _obb_from_center(tp[0], tp[1], col_w, col_d, rot_deg)
                xs.extend(p[0] for p in obb_top)
                ys.extend(p[1] for p in obb_top)
                obb = _obb_from_aabb_xy(min(xs), min(ys), max(xs), max(ys))
            return _IndexedElem(
                sync_key=sk,
                kind="column",
                host_sync_key=host_sk,
                aabb=(min(xs), min(ys), z0, max(xs), max(ys), z1),
                thickness=max(col_w, col_d),
                obb=obb,
                center_xy=(bp[0], bp[1]),
            )

        if kind == "beam":
            eps = _curve_endpoints_m(el.get("curve"), scale)
            if eps is None:
                return None
            p0, p1 = eps
            beam_w, beam_d = self._dim_hints.beam_dims(el, scale)
            seg = ((p0[0], p0[1]), (p1[0], p1[1]))
            obb = _obb_from_segment(seg[0], seg[1], beam_w)
            xs = (obb[0][0], obb[1][0], obb[2][0], obb[3][0])
            ys = (obb[0][1], obb[1][1], obb[2][1], obb[3][1])
            z_top = max(p0[2], p1[2])
            z_bot = min(p0[2], p1[2]) - beam_d
            return _IndexedElem(
                sync_key=sk,
                kind="beam",
                host_sync_key=host_sk,
                aabb=(min(xs), min(ys), z_bot, max(xs), max(ys), z_top),
                thickness=beam_w,
                seg=seg,
                obb=obb,
            )

        if kind in ("direct_shape", "component_family"):
            mesh = el.get("mesh") or (el.get("geometry_ref") or {}).get("fallback_mesh")
            if isinstance(mesh, dict) and mesh.get("vertices"):
                pts = [p for v in mesh["vertices"] if (p := _pt3_m(v, scale)) is not None]
                if pts:
                    x0 = min(p[0] for p in pts)
                    y0 = min(p[1] for p in pts)
                    z0 = min(p[2] for p in pts)
                    x1 = max(p[0] for p in pts)
                    y1 = max(p[1] for p in pts)
                    z1 = max(p[2] for p in pts)
                    return _IndexedElem(
                        sync_key=sk,
                        kind=kind,
                        host_sync_key=host_sk,
                        aabb=(x0, y0, z0, x1, y1, z1),
                        thickness=min(x1 - x0, y1 - y0),
                        obb=_obb_from_aabb_xy(x0, y0, x1, y1),
                    )
            loc = _pt3_m(el.get("location"), scale)
            if loc is not None:
                aabb = (loc[0] - 0.25, loc[1] - 0.25, loc[2], loc[0] + 0.25, loc[1] + 0.25, loc[2] + 0.50)
                return _IndexedElem(
                    sync_key=sk,
                    kind=kind,
                    host_sync_key=host_sk,
                    aabb=aabb,
                    thickness=0.50,
                    obb=_obb_from_aabb_xy(aabb[0], aabb[1], aabb[3], aabb[4]),
                    center_xy=(loc[0], loc[1]),
                )
            return None

        if kind == "family_instance":
            apts = el.get("adaptive_points")
            if isinstance(apts, list) and apts:
                pts = [p for v in apts if (p := _pt3_m(v, scale)) is not None]
                if pts:
                    x0 = min(p[0] for p in pts)
                    y0 = min(p[1] for p in pts)
                    z0 = min(p[2] for p in pts)
                    x1 = max(p[0] for p in pts)
                    y1 = max(p[1] for p in pts)
                    z1 = max(p[2] for p in pts)
                    if x1 - x0 < 0.05:
                        x0 -= 0.05
                        x1 += 0.05
                    if y1 - y0 < 0.05:
                        y0 -= 0.05
                        y1 += 0.05
                    if z1 - z0 < 0.05:
                        z1 += 0.10
                    return _IndexedElem(
                        sync_key=sk,
                        kind=kind,
                        host_sync_key=host_sk,
                        aabb=(x0, y0, z0, x1, y1, z1),
                        thickness=min(x1 - x0, y1 - y0),
                        obb=_obb_from_aabb_xy(x0, y0, x1, y1),
                    )
            loc = _pt3_m(el.get("location"), scale)
            if loc is not None:
                aabb = (loc[0] - 0.25, loc[1] - 0.25, loc[2], loc[0] + 0.25, loc[1] + 0.25, loc[2] + 0.50)
                return _IndexedElem(
                    sync_key=sk,
                    kind=kind,
                    host_sync_key=host_sk,
                    aabb=aabb,
                    thickness=0.50,
                    obb=_obb_from_aabb_xy(aabb[0], aabb[1], aabb[3], aabb[4]),
                    center_xy=(loc[0], loc[1]),
                )
            return None

        if kind in _LINEAR_MEP_KINDS:
            eps = _curve_endpoints_m(el.get("curve"), scale)
            if eps is None:
                return None
            p0, p1 = eps
            w_m, h_m = _mep_linear_dims_m(kind, el)
            len_xy = math.hypot(p1[0] - p0[0], p1[1] - p0[1])
            len_z = abs(p1[2] - p0[2])
            len_3d = math.hypot(len_xy, len_z)
            z_pad = (h_m * 0.5) * (len_xy / len_3d) if len_3d > 1e-9 else (h_m * 0.5)
            z_bot = min(p0[2], p1[2]) - z_pad
            z_top = max(p0[2], p1[2]) + z_pad
            seg = ((p0[0], p0[1]), (p1[0], p1[1]))
            if len_xy < 1e-6:
                side_xy = max(w_m, h_m)
                obb = _obb_from_center(p0[0], p0[1], side_xy, side_xy, 0.0)
            else:
                obb = _obb_from_segment(seg[0], seg[1], w_m)
            xs = (obb[0][0], obb[1][0], obb[2][0], obb[3][0])
            ys = (obb[0][1], obb[1][1], obb[2][1], obb[3][1])
            conns = _parse_mep_connectors_m(el, scale)
            return _IndexedElem(
                sync_key=sk,
                kind=kind,
                host_sync_key=host_sk,
                aabb=(min(xs), min(ys), z_bot, max(xs), max(ys), z_top),
                thickness=max(w_m, h_m),
                seg=seg,
                seg3d=(p0, p1),
                obb=obb,
                connectors=conns,
            )

        if kind == "mep_equipment":
            loc = _pt3_m(el.get("location"), scale)
            if loc is None:
                return None
            eq_w, eq_d, eq_h = _mep_equipment_dims_m(el)
            if abs(loc[2]) < 1e-6 and lvl_z is not None:
                z0 = lvl_z
            else:
                z0 = loc[2]
            z1 = z0 + eq_h
            rot_deg = float(el.get("rotation_deg", 0.0))
            obb = _obb_from_center(loc[0], loc[1], eq_w, eq_d, rot_deg)
            xs = (obb[0][0], obb[1][0], obb[2][0], obb[3][0])
            ys = (obb[0][1], obb[1][1], obb[2][1], obb[3][1])
            conns = _parse_mep_connectors_m(el, scale)
            return _IndexedElem(
                sync_key=sk,
                kind="mep_equipment",
                host_sync_key=host_sk,
                aabb=(min(xs), min(ys), z0, max(xs), max(ys), z1),
                thickness=max(eq_w, eq_d),
                obb=obb,
                center_xy=(loc[0], loc[1]),
                connectors=conns,
            )

        return None

    def _grid_cells_for_aabb(
        self, aabb: tuple[float, float, float, float, float, float]
    ) -> list[tuple[int, int]] | None:
        ix0 = math.floor((aabb[0] - 0.05) / _SPATIAL_CELL_M)
        ix1 = math.floor((aabb[3] + 0.05) / _SPATIAL_CELL_M)
        iy0 = math.floor((aabb[1] - 0.05) / _SPATIAL_CELL_M)
        iy1 = math.floor((aabb[4] + 0.05) / _SPATIAL_CELL_M)
        if (ix1 - ix0 + 1) * (iy1 - iy0 + 1) > _MAX_CELLS_PER_ELEM:
            return None
        return [(cx, cy) for cx in range(ix0, ix1 + 1) for cy in range(iy0, iy1 + 1)]

    def _remove_from_grid(self, sk: str) -> None:
        old = self._indexed_by_key.pop(sk, None)
        if old is None:
            return
        if old.is_large:
            self._large_keys.discard(sk)
        else:
            for cell in old.cells:
                bucket = self._grid.get(cell)
                if bucket is not None:
                    try:
                        bucket.remove(sk)
                    except ValueError:
                        pass
                    if not bucket:
                        del self._grid[cell]

    def _index_element(self, el: dict[str, Any], scale: float) -> None:
        kind = str(el.get("kind") or "").lower()
        if kind == "level":
            self._register_level(el, scale)
            return
        if kind == "opening":
            self._register_opening(el, scale)
            return
        idx_el = self._build_indexed_elem(el, scale)
        if idx_el is None:
            return
        sk = idx_el.sync_key
        if sk in self._indexed_by_key:
            self._remove_from_grid(sk)
        cells = self._grid_cells_for_aabb(idx_el.aabb)
        if cells is None:
            idx_el.is_large = True
            self._large_keys.add(sk)
        else:
            idx_el.cells = cells
            for cell in cells:
                self._grid.setdefault(cell, []).append(sk)
        self._indexed_by_key[sk] = idx_el

    def _ensure_index_synced(self) -> None:
        if self._indexed_elem_count < len(self.elements):
            for el in self.elements[self._indexed_elem_count :]:
                self._index_element(el, self._scale)
            self._indexed_elem_count = len(self.elements)
            self._index_initialized = True

    def _query_candidates(self, idx_el: _IndexedElem) -> set[str]:
        cells = self._grid_cells_for_aabb(idx_el.aabb)
        if cells is None:
            return set(self._indexed_by_key.keys())
        cands: set[str] = set(self._large_keys)
        for cell in cells:
            bucket = self._grid.get(cell)
            if bucket:
                cands.update(bucket)
        return cands

    def check_incremental(self, elem: dict[str, Any]) -> GuardrailReport:
        """Run fast (< 1-5 ms) pure-Python incremental geometric & clash checks on a single IR element."""
        t0 = time.perf_counter()
        self._ensure_index_synced()

        sk = str(elem.get("sync_key") or "")
        kind = str(elem.get("kind") or "").lower()
        scale = self._scale
        errors: list[GuardrailFinding] = []
        warnings: list[GuardrailFinding] = []
        excluded_joints = 0

        # 1. SHORT_SEGMENT & UNCLOSED_LOOP / DEGENERATE_LOOP geometry checks
        if "curve" in elem and isinstance(elem.get("curve"), dict):
            seg_len = _curve_min_len_m(elem["curve"], scale)
            if seg_len is not None and seg_len < _MIN_SEGMENT_M:
                errors.append(
                    {
                        "code": "SHORT_SEGMENT",
                        "severity": "error",
                        "sync_key": sk,
                        "message": f"{kind or 'element'} curve length {seg_len * 1000.0:.2f} mm is below 5 mm minimum.",
                        "hint": "Extend segment length to at least 5 mm or remove this degenerate element.",
                        "metrics": {"length_mm": round(seg_len * 1000.0, 2)},
                    }
                )

        if kind == "column":
            bp = _pt3_m(elem.get("base_point"), scale)
            tp = _pt3_m(elem.get("top_point"), scale) if elem.get("top_point") is not None else None
            col_len: float | None = None
            if bp is not None and tp is not None:
                col_len = _dist3(bp, tp)
            else:
                top_key = str(elem.get("top_level") or "").strip().lower()
                lvl_key = str(elem.get("level") or "").strip().lower()
                if top_key and top_key in self._levels_z and bp is not None:
                    z0 = self._levels_z[lvl_key] if (abs(bp[2]) < 1e-6 and lvl_key in self._levels_z) else bp[2]
                    col_len = abs(self._levels_z[top_key] - z0)
                elif elem.get("height") is not None:
                    col_len = abs(float(elem["height"]) * scale)
            if col_len is not None and col_len < _MIN_SEGMENT_M:
                errors.append(
                    {
                        "code": "SHORT_SEGMENT",
                        "severity": "error",
                        "sync_key": sk,
                        "message": f"Column axis length {col_len * 1000.0:.2f} mm is below 5 mm minimum.",
                        "hint": "Increase column height or base->top distance to at least 5 mm.",
                        "metrics": {"length_mm": round(col_len * 1000.0, 2)},
                    }
                )

        if kind in ("floor", "roof", "ceiling", "toposolid", "opening") and "boundary" in elem:
            _validate_loop_geometry(elem.get("boundary"), scale, f"{kind} boundary", sk, errors)
        if kind in ("floor", "roof", "ceiling", "toposolid") and elem.get("openings"):
            for idx_op, op in enumerate(elem.get("openings") or []):
                _validate_loop_geometry(op, scale, f"{kind} opening[{idx_op}]", sk, errors)
        if kind == "wall" and "profile" in elem and elem.get("profile") is not None:
            _validate_loop_geometry(elem.get("profile"), scale, "wall profile", sk, errors)

        # 2. FLOATING_ELEMENT (warning only — never blocks in strict mode)
        if self._levels_z and kind in ("wall", "floor", "roof", "ceiling", "column", "beam", "family_instance"):
            lvl_raw = elem.get("level")
            lvl_str = str(lvl_raw).strip() if lvl_raw is not None else ""
            lvl_low = lvl_str.lower()
            if lvl_str and lvl_low not in self._levels_z:
                warnings.append(
                    {
                        "code": "FLOATING_ELEMENT",
                        "severity": "warning",
                        "sync_key": sk,
                        "message": f"Element references undeclared level '{lvl_str}'.",
                        "hint": "Declare this level via add_level() or reference one of the existing scene/base levels.",
                        "metrics": {"level": lvl_str},
                    }
                )
            elif not (kind == "family_instance" and elem.get("host_sync_key")):
                z_geom: float | None = None
                explicit_off = 0.0
                if kind == "wall":
                    explicit_off = float(elem.get("base_offset", 0.0)) * scale
                    if isinstance(elem.get("curve"), dict):
                        eps = _curve_endpoints_m(elem["curve"], scale)
                        if eps is not None:
                            z_geom = min(eps[0][2], eps[1][2])
                    elif isinstance(elem.get("profile"), list):
                        ppts = [p for seg in elem["profile"] for p in _curve_sample_pts_m(seg, scale)]
                        if ppts:
                            z_geom = min(p[2] for p in ppts)
                elif kind in ("floor", "roof", "ceiling"):
                    explicit_off = float(elem.get("offset", 0.0)) * scale
                    _, first_z = _extract_loop_xy_m(elem.get("boundary"), scale)
                    z_geom = first_z
                elif kind == "column":
                    explicit_off = float(elem.get("base_offset", 0.0)) * scale
                    bp = _pt3_m(elem.get("base_point"), scale)
                    z_geom = bp[2] if bp is not None else None
                elif kind == "beam":
                    explicit_off = float(elem.get("z_offset", elem.get("offset", 0.0))) * scale
                    eps = _curve_endpoints_m(elem.get("curve"), scale)
                    z_geom = eps[0][2] if eps is not None else None
                elif kind == "family_instance":
                    explicit_off = float(elem.get("offset", elem.get("elevation_from_level", 0.0))) * scale
                    loc = _pt3_m(elem.get("location"), scale)
                    if loc is not None:
                        z_geom = loc[2]
                    elif elem.get("adaptive_points"):
                        apts = [p for v in elem["adaptive_points"] if (p := _pt3_m(v, scale)) is not None]
                        if apts:
                            z_geom = min(p[2] for p in apts)

                if z_geom is not None and self._level_elevations:
                    nearest_dz = min(abs(z_geom - lz) for lz in self._level_elevations)
                    if nearest_dz > _FLOATING_Z_TOL_M:
                        explained = False
                        if abs(explicit_off) > 1e-6:
                            if min(abs((z_geom - explicit_off) - lz) for lz in self._level_elevations) <= _FLOATING_Z_TOL_M:
                                explained = True
                        if not explained:
                            warnings.append(
                                {
                                    "code": "FLOATING_ELEMENT",
                                    "severity": "warning",
                                    "sync_key": sk,
                                    "message": (
                                        f"{kind} base Z={z_geom * 1000.0:.1f} mm differs from nearest declared level "
                                        f"by {nearest_dz * 1000.0:.1f} mm."
                                    ),
                                    "hint": "Align base Z to a declared level elevation or pass an explicit base_offset/offset.",
                                    "metrics": {
                                        "z_mm": round(z_geom * 1000.0, 1),
                                        "z_delta_mm": round(nearest_dz * 1000.0, 1),
                                    },
                                }
                            )

        # 3. DUPLICATE_OVERLAP & CLASH_3D against spatial grid (base_scene + already-added elements)
        cur = self._build_indexed_elem(elem, scale)
        if cur is not None and self._indexed_by_key:
            ax0, ay0, az0, ax1, ay1, az1 = cur.aabb
            for other_sk in self._query_candidates(cur):
                if other_sk == sk:
                    continue
                other = self._indexed_by_key.get(other_sk)
                if other is None:
                    continue
                bx0, by0, bz0, bx1, by1, bz1 = other.aabb
                if (
                    ax1 < bx0 - 1e-6
                    or bx1 < ax0 - 1e-6
                    or ay1 < by0 - 1e-6
                    or by1 < ay0 - 1e-6
                    or az1 < bz0 - 1e-6
                    or bz1 < az0 - 1e-6
                ):
                    continue

                # Exclusion 1: Hosted insert pair
                if self.ignore_construction_joints and (
                    (cur.host_sync_key is not None and cur.host_sync_key == other.sync_key)
                    or (other.host_sync_key is not None and other.host_sync_key == cur.sync_key)
                ):
                    excluded_joints += 1
                    continue

                z_ov = min(cur.z1, other.z1) - max(cur.z0, other.z0)
                if z_ov < -1e-6:
                    continue

                xy_pen = _xy_penetration_m(cur, other)
                if xy_pen <= 1e-6:
                    if self.ignore_construction_joints and _is_mep_joint_exclusion(cur, other):
                        excluded_joints += 1
                    continue

                # Exclusion 2: Flush Z contact (<= 2 mm)
                if self.ignore_construction_joints and z_ov <= _FLUSH_Z_TOL_M:
                    excluded_joints += 1
                    continue

                if z_ov <= 1e-6:
                    continue

                # DUPLICATE_OVERLAP: 3D IoU >= 0.90
                iou = _compute_3d_iou(cur, other, z_ov)
                if iou >= _DUPLICATE_IOU_THRESHOLD:
                    errors.append(
                        {
                            "code": "DUPLICATE_OVERLAP",
                            "severity": "error",
                            "sync_key": sk,
                            "other_sync_key": other.sync_key,
                            "message": (
                                f"Element '{sk}' duplicates '{other.sync_key}' "
                                f"(3D IoU = {iou:.2f} >= 0.90)."
                            ),
                            "hint": f"Remove duplicate '{sk}', reuse sync_key '{other.sync_key}' to update in-place, or move it clear.",
                            "metrics": {"iou": round(iou, 3), "other_kind": other.kind},
                        }
                    )
                    continue

                # Exclusions 3-5 & MEP: Wall L/T, Beam End-Bearing, MEP elbows/tees/nozzles
                if self.ignore_construction_joints and (
                    _is_structural_joint_exclusion(cur, other)
                    or _is_mep_joint_exclusion(cur, other)
                ):
                    excluded_joints += 1
                    continue

                pen_m = min(xy_pen, z_ov)
                if pen_m <= 1e-6:
                    continue
                pen_mm = round(pen_m * 1000.0, 1)
                if pen_m > _CLASH_ERROR_PEN_M:
                    errors.append(
                        {
                            "code": "CLASH_3D",
                            "severity": "error",
                            "sync_key": sk,
                            "other_sync_key": other.sync_key,
                            "message": (
                                f"{cur.kind} '{sk}' clashes with {other.kind} '{other.sync_key}' "
                                f"(penetration {pen_mm:.1f} mm > 15 mm)."
                            ),
                            "hint": (
                                f"Reposition '{sk}', trim to a clean joint/end-bearing, "
                                f"or cut an opening in '{other.sync_key}'."
                            ),
                            "metrics": {"penetration_mm": pen_mm, "other_kind": other.kind},
                        }
                    )
                else:
                    warnings.append(
                        {
                            "code": "CLASH_3D",
                            "severity": "warning",
                            "sync_key": sk,
                            "other_sync_key": other.sync_key,
                            "message": (
                                f"{cur.kind} '{sk}' has minor overlap with {other.kind} '{other.sync_key}' "
                                f"(penetration {pen_mm:.1f} mm <= 15 mm)."
                            ),
                            "hint": f"Adjust '{sk}' clearance relative to '{other.sync_key}'.",
                            "metrics": {"penetration_mm": pen_mm, "other_kind": other.kind},
                        }
                    )

        elapsed_ms = round((time.perf_counter() - t0) * 1000.0, 3)
        ok = len(errors) == 0
        status = "error" if errors else ("warn" if warnings else "ok")
        return {
            "ok": ok,
            "status": status,
            "sync_key": sk,
            "errors": errors,
            "warnings": warnings,
            "excluded_joints": excluded_joints,
            "elapsed_ms": elapsed_ms,
        }

    def check_with_rust_clash(
        self,
        base_path: str | Path,
        *,
        matrix: str | Path | None = None,
        catalog: str | Path | None = None,
        no_joint_exclusions: bool = False,
        bimmux_bin: str = "bimmux",
    ) -> dict[str, Any]:
        """Pipe this Scene IR to `bimmux clash --base <base> --incremental - --json` for exact Rust 3D verification."""
        cmd: list[str] = [
            str(bimmux_bin),
            "clash",
            "--base",
            str(base_path),
            "--incremental",
            "-",
        ]
        if matrix is not None:
            cmd.extend(["--matrix", str(matrix)])
        if catalog is not None:
            cmd.extend(["--catalog", str(catalog)])
        if no_joint_exclusions:
            cmd.append("--no-joint-exclusions")
        cmd.append("--json")

        proc = subprocess.run(
            cmd,
            input=self.to_json(),
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
        )
        out = proc.stdout.strip()
        if out:
            try:
                payload = json.loads(out)
                if isinstance(payload, dict):
                    return payload
            except json.JSONDecodeError:
                pass
        return {
            "ok": False,
            "exit_code": proc.returncode,
            "stderr": proc.stderr.strip(),
            "stdout": out,
        }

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

    @staticmethod
    def _normalize_stair_runs(runs: Sequence[dict[str, Any]], method: str) -> list[dict[str, Any]]:
        if not runs:
            raise ValueError(f"{method} 'runs' must be non-empty when provided.")
        out: list[dict[str, Any]] = []
        for idx, raw_run in enumerate(runs):
            if not isinstance(raw_run, dict):
                raise ValueError(f"{method} runs[{idx}] must be a dict.")
            run = dict(raw_run)
            if "start" in run and run["start"] is not None:
                run["start"] = _pt3(run["start"])
            if "end" in run and run["end"] is not None:
                run["end"] = _pt3(run["end"])
            if "width" in run and run["width"] is not None:
                w = _num(run["width"])
                if w <= 0.0:
                    raise ValueError(f"{method} runs[{idx}]['width'] must be > 0.")
                run["width"] = w
            if "tread_depth" in run and run["tread_depth"] is not None:
                td = _num(run["tread_depth"])
                if td <= 0.0:
                    raise ValueError(f"{method} runs[{idx}]['tread_depth'] must be > 0.")
                run["tread_depth"] = td
            if "riser_count" in run and run["riser_count"] is not None:
                rc = run["riser_count"]
                if isinstance(rc, bool) or not isinstance(rc, int) or rc < 1:
                    raise ValueError(f"{method} runs[{idx}]['riser_count'] must be an integer >= 1.")
            if "base_elevation" in run and run["base_elevation"] is not None:
                run["base_elevation"] = _num(run["base_elevation"])
            has_endpoints = "start" in run and "end" in run and run["start"] is not None and run["end"] is not None
            has_boundary = bool(run.get("boundary"))
            if not (has_endpoints or has_boundary):
                raise ValueError(f"{method} runs[{idx}] requires either ('start' and 'end') or 'boundary'.")
            out.append(run)
        return out

    @staticmethod
    def _normalize_stair_landings(landings: Sequence[dict[str, Any]], method: str) -> list[dict[str, Any]]:
        out: list[dict[str, Any]] = []
        for idx, raw_landing in enumerate(landings):
            if not isinstance(raw_landing, dict):
                raise ValueError(f"{method} landings[{idx}] must be a dict.")
            landing = dict(raw_landing)
            if not landing.get("boundary"):
                raise ValueError(f"{method} landings[{idx}] requires non-empty 'boundary'.")
            if "elevation" in landing and landing["elevation"] is not None:
                landing["elevation"] = _num(landing["elevation"])
            if "thickness" in landing and landing["thickness"] is not None:
                th = _num(landing["thickness"])
                if th <= 0.0:
                    raise ValueError(f"{method} landings[{idx}]['thickness'] must be > 0.")
                landing["thickness"] = th
            out.append(landing)
        return out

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

    # ---- Datum elements ----

    def add_level(
        self,
        sync_key: str,
        elevation: float,
        name: str | None = None,
        create_view: bool = False,
        **common: Any,
    ) -> Scene:
        el: dict[str, Any] = {
            "sync_key": sync_key,
            "kind": "level",
            "elevation": _num(elevation),
            "create_view": bool(create_view),
        }
        self._attach_common(el, name=name, **common)
        return self

    def add_grid(
        self,
        sync_key: str,
        start: Sequence[float],
        end: Sequence[float],
        name: str | None = None,
        curve: dict[str, Any] | None = None,
        **common: Any,
    ) -> Scene:
        el: dict[str, Any] = {
            "sync_key": sync_key,
            "kind": "grid",
            "curve": curve if curve is not None else line(start, end),
        }
        self._attach_common(el, name=name, **common)
        return self

    # ---- Native BIM elements ----

    def add_wall(
        self,
        sync_key: str,
        start: Sequence[float],
        end: Sequence[float],
        level: str,
        height: float = 3000.0,
        type_name: str | None = None,
        top_level: str | None = None,
        base_offset: float = 0.0,
        top_offset: float = 0.0,
        structural: bool = False,
        flipped: bool = False,
        location_line: str = "wall_centerline",
        curve: dict[str, Any] | None = None,
        curtain_u_offsets: Sequence[float] | None = None,
        curtain_v_offsets: Sequence[float] | None = None,
        curtain: dict[str, Any] | None = None,
        mullion_parameters: dict[str, Any] | None = None,
        panel_parameters: dict[str, Any] | None = None,
        panel_parameters_by_type: dict[str, dict[str, Any]] | None = None,
        **common: Any,
    ) -> Scene:
        el: dict[str, Any] = {
            "sync_key": sync_key,
            "kind": "wall",
            "curve": curve if curve is not None else line(start, end),
            "level": level,
            "height": _num(height),
            "base_offset": _num(base_offset),
            "top_offset": _num(top_offset),
            "structural": bool(structural),
            "flipped": bool(flipped),
            "location_line": location_line,
        }
        if type_name:
            el["type_name"] = type_name
        if top_level is not None:
            el["top_level"] = top_level
        if curtain_u_offsets is not None:
            el["curtain_u_offsets"] = [_num(u) for u in curtain_u_offsets]
        if curtain_v_offsets is not None:
            el["curtain_v_offsets"] = [_num(v) for v in curtain_v_offsets]
        if curtain is not None or mullion_parameters or panel_parameters or panel_parameters_by_type:
            cw = dict(curtain) if curtain is not None else {}
            if mullion_parameters:
                cw["mullion_parameters"] = dict(mullion_parameters)
            if panel_parameters:
                cw["panel_parameters"] = dict(panel_parameters)
            if panel_parameters_by_type:
                cw["panel_parameters_by_type"] = {str(k): dict(v) for k, v in panel_parameters_by_type.items()}
            el["curtain"] = cw
        self._attach_common(el, **common)
        return self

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

    def add_storefront(
        self,
        sync_key: str,
        start: Sequence[float],
        end: Sequence[float],
        level: str,
        columns: Sequence[float],
        rows: Sequence[float],
        doors: Sequence[dict[str, Any]] = (),
        type_name: str = "Storefront",
        profile: Sequence[float] = (50.0, 100.0),
        glass_thickness: float = 24.0,
        frame_material: str | None = None,
        glass_material: str | None = None,
        base_offset: float = 0.0,
        mullion_parameters: dict[str, Any] | None = None,
        panel_parameters: dict[str, Any] | None = None,
        panel_parameters_by_type: dict[str, dict[str, Any]] | None = None,
        **common: Any,
    ) -> Scene:
        """Storefront as a curtain wall with separate doors in its cells.

        ``columns`` (from ``start``) and ``rows`` (from the bottom) are cell sizes measured between mullion axes and the
        outer edges of the storefront; they must add up to its length and height.
        Each door is ``{"column", "row", "hinge": "start"|"end", "swing": "left"|"right", "sill": bool}``:
        ``hinge`` is the end of the storefront the leaf hangs on, ``swing`` the side it opens to when looking from
        ``start`` to ``end``, and ``sill=True`` keeps the mullion under the door. The door family gets the clear size of its cell.
        """
        s, e = _pt3(start), _pt3(end)
        length = math.hypot(e[0] - s[0], e[1] - s[1])
        tol = 1.0 if self.units == "mm" else 0.001
        if abs(sum(columns) - length) > tol:
            raise ValueError(f"Storefront '{sync_key}': columns add up to {sum(columns)}, but its length is {length:.3f}.")
        to_mm = self._scale * 1000.0
        bar_w, bar_d = float(profile[0]), float(profile[1])

        bar = f"{type_name} {bar_w:g}x{bar_d:g}"
        glass = f"{type_name} glass {glass_thickness:g}"
        bar_def: dict[str, Any] = {"kind": "mullion", "name": bar, "width_mm": bar_w, "depth_mm": bar_d}
        glass_def: dict[str, Any] = {"kind": "curtain_panel", "name": glass, "thickness_mm": float(glass_thickness)}
        if frame_material:
            bar_def["material"] = frame_material
        if glass_material:
            glass_def["material"] = glass_material
        self.define("system_types", bar_def)
        self.define("system_types", glass_def)
        sides = ("left", "right", "bottom", "top", "vertical", "horizontal")
        self.define(
            "system_types",
            {"kind": "wall", "name": type_name, "curtain": {"mullions": {k: bar for k in sides}, "panel": glass}},
        )

        curtain: dict[str, Any] = {"columns": [_num(c) for c in columns], "rows": [_num(r) for r in rows]}
        no_sill = [
            {"column": int(d["column"]), "row": int(d["row"]), "side": "bottom"} for d in doors if not d.get("sill", False)
        ]
        if no_sill:
            curtain["remove_mullions"] = no_sill
        if mullion_parameters:
            curtain["mullion_parameters"] = dict(mullion_parameters)
        if panel_parameters:
            curtain["panel_parameters"] = dict(panel_parameters)
        if panel_parameters_by_type:
            curtain["panel_parameters_by_type"] = {str(k): dict(v) for k, v in panel_parameters_by_type.items()}
        self.add_wall(
            sync_key, s, e, level, height=sum(rows), type_name=type_name, base_offset=base_offset, curtain=curtain, **common
        )

        ux, uy = (e[0] - s[0]) / length, (e[1] - s[1]) / length
        for d in doors:
            col, row = int(d["column"]), int(d["row"])
            hinge, swing = d.get("hinge", "start"), d.get("swing", "left")
            if hinge not in ("start", "end") or swing not in ("left", "right"):
                raise ValueError(f"Storefront '{sync_key}': hinge is 'start' or 'end', swing is 'left' or 'right'.")

            def edge(idx: int, count: int) -> float:
                return bar_w if idx in (0, count) else bar_w / 2.0

            width = columns[col] * to_mm - edge(col, len(columns)) - edge(col + 1, len(columns))
            bottom = edge(row, len(rows)) if d.get("sill", False) else 0.0
            height = rows[row] * to_mm - bottom - edge(row + 1, len(rows))
            family = curtain_door_family(
                f"{type_name} door {width:g}x{height:g}", width, height, bar_d, frame_material, glass_material
            )
            self.define("family_definitions", family)
            along = sum(columns[:col]) + columns[col] / 2.0
            h, f = (1.0 if hinge == "start" else -1.0), (1.0 if swing == "left" else -1.0)
            self._attach_common({
                "sync_key": d.get("sync_key") or f"{sync_key}/door-{col}-{row}",
                "kind": "family_instance",
                "family_ref": family["key"],
                "type_ref": family["types"][0]["key"],
                "family_name": family["name"],
                "type_name": family["types"][0]["name"],
                "level": level,
                "host_sync_key": sync_key,
                "cell": {"column": col, "row": row},
                "location": _pt3([s[0] + ux * along, s[1] + uy * along, s[2] + base_offset + sum(rows[:row]) + bottom / to_mm]),
                "hand": [_num(ux * h), _num(uy * h), 0.0],
                "facing": [_num(-uy * f), _num(ux * f), 0.0],
            }, parameters=d.get("parameters"))
        return self

    def add_wall_profile(
        self,
        sync_key: str,
        profile: list[dict[str, Any]],
        level: str,
        type_name: str | None = None,
        structural: bool = False,
        flipped: bool = False,
        **common: Any,
    ) -> Scene:
        el: dict[str, Any] = {
            "sync_key": sync_key,
            "kind": "wall",
            "profile": profile,
            "level": level,
            "structural": bool(structural),
            "flipped": bool(flipped),
        }
        if type_name:
            el["type_name"] = type_name
        self._attach_common(el, **common)
        return self

    def add_floor(
        self,
        sync_key: str,
        boundary: list[dict[str, Any]],
        level: str,
        openings: list[list[dict[str, Any]]] | None = None,
        type_name: str | None = None,
        offset: float = 0.0,
        structural: bool = False,
        kind: str = "floor",
        **common: Any,
    ) -> Scene:
        if kind not in ("floor", "roof", "ceiling"):
            raise ValueError(f"Unsupported slab kind '{kind}'.")
        el: dict[str, Any] = {
            "sync_key": sync_key,
            "kind": kind,
            "boundary": boundary,
            "level": level,
            "offset": _num(offset),
            "structural": bool(structural),
        }
        if openings:
            el["openings"] = openings
        if type_name:
            el["type_name"] = type_name
        self._attach_common(el, **common)
        return self

    def add_roof(self, sync_key: str, boundary: list[dict[str, Any]], level: str, **kwargs: Any) -> Scene:
        return self.add_floor(sync_key, boundary, level, kind="roof", **kwargs)

    def add_ceiling(self, sync_key: str, boundary: list[dict[str, Any]], level: str, **kwargs: Any) -> Scene:
        return self.add_floor(sync_key, boundary, level, kind="ceiling", **kwargs)

    def add_toposolid(
        self,
        sync_key: str,
        boundary: list[dict[str, Any]],
        level: str,
        points: Sequence[Sequence[float]] | None = None,
        sub_divisions: list[list[dict[str, Any]]] | None = None,
        type_name: str | None = None,
        **common: Any,
    ) -> Scene:
        el: dict[str, Any] = {
            "sync_key": sync_key,
            "kind": "toposolid",
            "boundary": boundary,
            "level": level,
        }
        if points:
            el["points"] = [_pt3(p) for p in points]
        if sub_divisions:
            el["sub_divisions"] = sub_divisions
        if type_name:
            el["type_name"] = type_name
        self._attach_common(el, **common)
        return self

    def add_property_line(
        self,
        sync_key: str,
        boundary: Sequence[Sequence[float]],
        height: float | None = None,
        name: str | None = None,
        level: str | None = None,
        **common: Any,
    ) -> Scene:
        """Site boundary: a vertical strip of zero thickness, 1000 mm high by default.

        ``boundary`` is the lower edge as ``[x, y, z]`` points. Give every point the height of the
        terrain and add points where the terrain bends.
        """
        el: dict[str, Any] = {
            "sync_key": sync_key,
            "kind": "property_line",
            "boundary": [_pt3(p) for p in boundary],
        }
        if height is not None:
            el["height"] = _num(height)
        if name:
            el["name"] = name
        if level:
            el["level"] = level
        self._attach_common(el, **common)
        return self

    def add_column(
        self,
        sync_key: str,
        base_point: Sequence[float],
        level: str,
        height: float = 3000.0,
        top_level: str | None = None,
        top_point: Sequence[float] | None = None,
        rotation_deg: float = 0.0,
        family_name: str | None = None,
        type_name: str | None = None,
        structural: bool = True,
        **common: Any,
    ) -> Scene:
        el: dict[str, Any] = {
            "sync_key": sync_key,
            "kind": "column",
            "base_point": _pt3(base_point),
            "level": level,
            "height": _num(height),
            "rotation_deg": _num(rotation_deg),
            "structural": bool(structural),
        }
        if top_level is not None:
            el["top_level"] = top_level
        if top_point is not None:
            el["top_point"] = _pt3(top_point)
        if family_name:
            el["family_name"] = family_name
        if type_name:
            el["type_name"] = type_name
        self._attach_common(el, **common)
        return self

    def add_beam(
        self,
        sync_key: str,
        start: Sequence[float],
        end: Sequence[float],
        level: str,
        family_name: str | None = None,
        type_name: str | None = None,
        curve: dict[str, Any] | None = None,
        **common: Any,
    ) -> Scene:
        el: dict[str, Any] = {
            "sync_key": sync_key,
            "kind": "beam",
            "curve": curve if curve is not None else line(start, end),
            "level": level,
        }
        if family_name:
            el["family_name"] = family_name
        if type_name:
            el["type_name"] = type_name
        self._attach_common(el, **common)
        return self

    def add_opening(
        self,
        sync_key: str,
        host_sync_key: str,
        boundary: list[dict[str, Any]],
        **common: Any,
    ) -> Scene:
        el: dict[str, Any] = {
            "sync_key": sync_key,
            "kind": "opening",
            "host_sync_key": host_sync_key,
            "boundary": boundary,
        }
        self._attach_common(el, **common)
        return self

    def add_stair(
        self,
        sync_key: str | None = None,
        level: str | None = None,
        start: Sequence[float] | None = None,
        end: Sequence[float] | None = None,
        *,
        length: float | None = None,
        runs: Sequence[dict[str, Any]] | None = None,
        landings: Sequence[dict[str, Any]] | None = None,
        top_level: str | None = None,
        base_offset: float | None = None,
        top_offset: float | None = None,
        height: float | None = None,
        width: float | None = None,
        riser_count: int | None = None,
        tread_depth: float | None = None,
        waist_thickness: float | None = None,
        auto_railings: bool | None = None,
        type_name: str | None = None,
        material: str | None = None,
        angle_deg: float | None = None,
        angle: float | None = None,
        **common: Any,
    ) -> Scene:
        """Add an IR v0.3/v0.4 stair element (runs, start+end, or start+length)."""
        if not level:
            raise ValueError("add_stair requires non-empty 'level'.")
        has_runs = runs is not None
        has_start_end = start is not None and end is not None
        has_start_len = start is not None and length is not None
        if not (has_runs or has_start_end or has_start_len):
            raise ValueError("add_stair requires 'runs', or ('start' and 'end'), or ('start' and 'length').")

        el: dict[str, Any] = {
            "sync_key": self._next_sync_key("stair", sync_key),
            "kind": "stair",
            "level": str(level),
        }
        if top_level is not None:
            el["top_level"] = top_level
        if base_offset is not None:
            el["base_offset"] = _num(base_offset)
        if top_offset is not None:
            el["top_offset"] = _num(top_offset)
        for field_name, raw_val in (
            ("height", height),
            ("width", width),
            ("tread_depth", tread_depth),
            ("waist_thickness", waist_thickness),
            ("length", length),
        ):
            if raw_val is not None:
                v = _num(raw_val)
                if v <= 0.0:
                    raise ValueError(f"add_stair '{field_name}' must be > 0.")
                el[field_name] = v
        if riser_count is not None:
            if isinstance(riser_count, bool) or not isinstance(riser_count, int) or riser_count < 1:
                raise ValueError("add_stair 'riser_count' must be an integer >= 1.")
            el["riser_count"] = riser_count
        if auto_railings is not None:
            el["auto_railings"] = bool(auto_railings)
        if type_name:
            el["type_name"] = str(type_name)
        if material:
            el["material"] = str(material)
        if runs is not None:
            el["runs"] = self._normalize_stair_runs(runs, "add_stair")
        if landings is not None:
            el["landings"] = self._normalize_stair_landings(landings, "add_stair")
        if start is not None:
            el["start"] = _pt3(start)
        if end is not None:
            el["end"] = _pt3(end)
        if angle_deg is not None:
            el["angle_deg"] = _num(angle_deg)
        if angle is not None:
            el["angle"] = _num(angle)

        self._attach_common(el, **common)
        return self

    def add_ramp(
        self,
        sync_key: str | None = None,
        level: str | None = None,
        start: Sequence[float] | None = None,
        end: Sequence[float] | None = None,
        *,
        curve: dict[str, Any] | None = None,
        boundary: Sequence[dict[str, Any]] | None = None,
        slope_arrow: dict[str, Any] | None = None,
        runs: Sequence[dict[str, Any]] | None = None,
        landings: Sequence[dict[str, Any]] | None = None,
        top_level: str | None = None,
        base_offset: float | None = None,
        top_offset: float | None = None,
        height: float | None = None,
        width: float | None = None,
        thickness: float | None = None,
        solid: bool | None = None,
        slope: float | None = None,
        representation: str | None = None,
        type_name: str | None = None,
        material: str | None = None,
        angle_deg: float | None = None,
        angle: float | None = None,
        length: float | None = None,
        **common: Any,
    ) -> Scene:
        """Add an IR v0.3/v0.4 ramp element (curve, boundary, runs, or start)."""
        if not level:
            raise ValueError("add_ramp requires non-empty 'level'.")
        if curve is None and boundary is None and runs is None and start is None:
            raise ValueError("add_ramp requires at least one of 'curve', 'boundary', 'runs', or 'start'.")

        el: dict[str, Any] = {
            "sync_key": self._next_sync_key("ramp", sync_key),
            "kind": "ramp",
            "level": str(level),
        }
        if top_level is not None:
            el["top_level"] = top_level
        if base_offset is not None:
            el["base_offset"] = _num(base_offset)
        if top_offset is not None:
            el["top_offset"] = _num(top_offset)
        for field_name, raw_val in (
            ("height", height),
            ("width", width),
            ("thickness", thickness),
            ("slope", slope),
            ("length", length),
        ):
            if raw_val is not None:
                v = _num(raw_val)
                if v <= 0.0:
                    raise ValueError(f"add_ramp '{field_name}' must be > 0.")
                el[field_name] = v
        if solid is not None:
            el["solid"] = bool(solid)
        if representation is not None:
            rep = str(representation)
            if rep not in _RAMP_REPRESENTATIONS:
                raise ValueError(
                    f"Unsupported ramp representation '{rep}'; expected one of {sorted(_RAMP_REPRESENTATIONS)}."
                )
            el["representation"] = rep
        if type_name:
            el["type_name"] = str(type_name)
        if material:
            el["material"] = str(material)
        if curve is not None:
            el["curve"] = dict(curve)
        if boundary is not None:
            if len(boundary) == 0:
                raise ValueError("add_ramp 'boundary' must be non-empty when provided.")
            el["boundary"] = [dict(seg) for seg in boundary]
        if slope_arrow is not None:
            if not isinstance(slope_arrow, dict) or slope_arrow.get("type") != "line":
                raise ValueError("add_ramp 'slope_arrow' must be a line curve dict.")
            el["slope_arrow"] = dict(slope_arrow)
        if runs is not None:
            el["runs"] = self._normalize_stair_runs(runs, "add_ramp")
        if landings is not None:
            el["landings"] = self._normalize_stair_landings(landings, "add_ramp")
        if start is not None:
            el["start"] = _pt3(start)
        if end is not None:
            el["end"] = _pt3(end)
        if angle_deg is not None:
            el["angle_deg"] = _num(angle_deg)
        if angle is not None:
            el["angle"] = _num(angle)

        self._attach_common(el, **common)
        return self

    def add_railing(
        self,
        sync_key: str | None = None,
        level: str | None = None,
        path: Sequence[dict[str, Any]] | None = None,
        *,
        host_sync_key: str | None = None,
        side: str | None = None,
        placement_position: str | None = None,
        base_offset: float | None = None,
        height: float | None = None,
        thickness_mm: float | None = None,
        type_name: str | None = None,
        material: str | None = None,
        flip: bool | None = None,
        edge_inset_mm: float | None = None,
        railing_type: dict[str, Any] | None = None,
        part_edits: Sequence[dict[str, Any]] | None = None,
        **common: Any,
    ) -> Scene:
        """Add an IR v0.3/v0.4 railing element (standalone path or hosted on a stair/ramp)."""
        if not level:
            raise ValueError("add_railing requires non-empty 'level'.")
        if path is None and not host_sync_key:
            raise ValueError("add_railing requires either 'path' or 'host_sync_key'.")

        el: dict[str, Any] = {
            "sync_key": self._next_sync_key("railing", sync_key),
            "kind": "railing",
            "level": str(level),
        }
        if base_offset is not None:
            el["base_offset"] = _num(base_offset)
        if height is not None:
            h = _num(height)
            if h <= 0.0:
                raise ValueError("add_railing 'height' must be > 0.")
            el["height"] = h
        if thickness_mm is not None:
            th = _num(thickness_mm)
            if th <= 0.0:
                raise ValueError("add_railing 'thickness_mm' must be > 0.")
            el["thickness_mm"] = th
        if type_name:
            el["type_name"] = str(type_name)
        if material:
            el["material"] = str(material)
        if host_sync_key is not None:
            hsk = str(host_sync_key)
            if not _SYNC_KEY_RE.match(hsk) or len(hsk) > 200:
                raise ValueError(f"Invalid host_sync_key '{hsk}'.")
            el["host_sync_key"] = hsk
        if side is not None:
            sd = str(side)
            if sd not in _RAILING_SIDES:
                raise ValueError(
                    f"Unsupported railing side '{sd}'; expected one of {sorted(_RAILING_SIDES)}."
                )
            el["side"] = sd
        if placement_position is not None:
            pp = str(placement_position)
            if pp not in _RAILING_PLACEMENTS:
                raise ValueError(
                    f"Unsupported railing placement_position '{pp}'; expected one of {sorted(_RAILING_PLACEMENTS)}."
                )
            el["placement_position"] = pp
        if path is not None:
            if len(path) == 0:
                raise ValueError("add_railing 'path' must be non-empty when provided.")
            el["path"] = [dict(seg) for seg in path]
        if flip is not None:
            el["flip"] = bool(flip)
        if edge_inset_mm is not None:
            ei = _num(edge_inset_mm)
            if ei < 0.0:
                raise ValueError("add_railing 'edge_inset_mm' must be >= 0.")
            el["edge_inset_mm"] = ei
        if railing_type is not None:
            el["railing_type"] = dict(railing_type)
        if part_edits is not None:
            el["part_edits"] = [dict(pe) for pe in part_edits]

        self._attach_common(el, **common)
        return self

    def _add_spatial(
        self,
        kind: str,
        sync_key: str | None = None,
        level: str | None = None,
        location: Sequence[float] | None = None,
        *,
        name: str | None = None,
        number: str | None = None,
        boundary: Sequence[dict[str, Any]] | None = None,
        area_m2: float | None = None,
        volume_m3: float | None = None,
        **common: Any,
    ) -> Scene:
        if not level:
            raise ValueError(f"add_{kind} requires non-empty 'level'.")
        el: dict[str, Any] = {
            "sync_key": self._next_sync_key(kind, sync_key),
            "kind": kind,
            "level": str(level),
        }
        if number is not None:
            el["number"] = str(number)
        if location is not None:
            el["location"] = _pt3(location)
        if boundary is not None:
            if len(boundary) == 0:
                raise ValueError(f"add_{kind} 'boundary' must be non-empty when provided.")
            el["boundary"] = [dict(seg) for seg in boundary]
        if area_m2 is not None:
            el["area_m2"] = _num(area_m2)
        if volume_m3 is not None:
            el["volume_m3"] = _num(volume_m3)
        self._attach_common(el, name=name, **common)
        return self

    def add_room(
        self,
        sync_key: str | None = None,
        level: str | None = None,
        location: Sequence[float] | None = None,
        *,
        name: str | None = None,
        number: str | None = None,
        boundary: Sequence[dict[str, Any]] | None = None,
        area_m2: float | None = None,
        volume_m3: float | None = None,
        **common: Any,
    ) -> Scene:
        """Add an IR spatial room element."""
        return self._add_spatial(
            "room",
            sync_key=sync_key,
            level=level,
            location=location,
            name=name,
            number=number,
            boundary=boundary,
            area_m2=area_m2,
            volume_m3=volume_m3,
            **common,
        )

    def add_area(
        self,
        sync_key: str | None = None,
        level: str | None = None,
        location: Sequence[float] | None = None,
        *,
        name: str | None = None,
        number: str | None = None,
        boundary: Sequence[dict[str, Any]] | None = None,
        area_m2: float | None = None,
        volume_m3: float | None = None,
        **common: Any,
    ) -> Scene:
        """Add an IR spatial area element."""
        return self._add_spatial(
            "area",
            sync_key=sync_key,
            level=level,
            location=location,
            name=name,
            number=number,
            boundary=boundary,
            area_m2=area_m2,
            volume_m3=volume_m3,
            **common,
        )

    def add_room_separator(
        self,
        sync_key: str | None = None,
        start: Sequence[float] | None = None,
        end: Sequence[float] | None = None,
        level: str | None = None,
        curve: dict[str, Any] | None = None,
        **common: Any,
    ) -> Scene:
        """Add an IR v0.3/v0.4 room separation curve (line or arc) on a level."""
        if not level:
            raise ValueError("add_room_separator requires non-empty 'level'.")
        if curve is not None:
            resolved_curve = dict(curve)
        elif start is not None and end is not None:
            resolved_curve = line(start, end)
        else:
            raise ValueError("add_room_separator requires 'curve' or both 'start' and 'end'.")
        if resolved_curve.get("type") not in ("line", "arc"):
            raise ValueError(
                f"add_room_separator 'curve' must be a 'line' or 'arc' curve (got {resolved_curve.get('type')!r})."
            )
        el: dict[str, Any] = {
            "sync_key": self._next_sync_key("room_separator", sync_key),
            "kind": "room_separator",
            "level": str(level),
            "curve": resolved_curve,
        }
        self._attach_common(el, **common)
        return self

    def add_family_instance(
        self,
        sync_key: str,
        family_name: str,
        type_name: str,
        location: Sequence[float] | None = None,
        adaptive_points: Sequence[Sequence[float]] | None = None,
        level: str | None = None,
        host_sync_key: str | None = None,
        rotation_deg: float = 0.0,
        **common: Any,
    ) -> Scene:
        if location is None and not adaptive_points:
            raise ValueError("add_family_instance requires either location or adaptive_points.")
        el: dict[str, Any] = {
            "sync_key": sync_key,
            "kind": "family_instance",
            "family_name": family_name,
            "type_name": type_name,
            "rotation_deg": _num(rotation_deg),
        }
        if location is not None:
            el["location"] = _pt3(location)
        if adaptive_points:
            el["adaptive_points"] = [_pt3(p) for p in adaptive_points]
        if level:
            el["level"] = level
        if host_sync_key:
            el["host_sync_key"] = host_sync_key
        self._attach_common(el, **common)
        return self

    def add_direct_shape(
        self,
        sync_key: str,
        category: str = "OST_GenericModel",
        mesh: dict[str, Any] | None = None,
        geometry_ref: dict[str, Any] | None = None,
        material: str | None = None,
        **common: Any,
    ) -> Scene:
        if mesh is None and geometry_ref is None:
            raise ValueError("add_direct_shape requires either mesh or geometry_ref.")
        el: dict[str, Any] = {
            "sync_key": sync_key,
            "kind": "direct_shape",
            "category": category,
        }
        if mesh is not None:
            el["mesh"] = mesh
        if geometry_ref is not None:
            el["geometry_ref"] = geometry_ref
        if material:
            el["material"] = material
        self._attach_common(el, **common)
        return self

    def add_component_family(
        self,
        sync_key: str,
        family_name: str,
        category: str = "OST_GenericModel",
        mesh: dict[str, Any] | None = None,
        geometry_ref: dict[str, Any] | None = None,
        type_name: str | None = None,
        level: str | None = None,
        location: Sequence[float] | None = None,
        rotation_deg: float = 0.0,
        material: str | None = None,
        **common: Any,
    ) -> Scene:
        if mesh is None and geometry_ref is None:
            raise ValueError("add_component_family requires either mesh or geometry_ref.")
        el: dict[str, Any] = {
            "sync_key": sync_key,
            "kind": "component_family",
            "family_name": family_name,
            "category": category,
            "rotation_deg": _num(rotation_deg),
        }
        if mesh is not None:
            el["mesh"] = mesh
        if geometry_ref is not None:
            el["geometry_ref"] = geometry_ref
        if type_name:
            el["type_name"] = type_name
        if level:
            el["level"] = level
        if location is not None:
            el["location"] = _pt3(location)
        if material:
            el["material"] = material
        self._attach_common(el, **common)
        return self

    def add_cad(
        self,
        sync_key: str,
        cad_obj: Any,
        category: str = "OST_GenericModel",
        family_name: str | None = None,
        tolerance: float = 0.5,
        angular_tolerance: float = 0.2,
        scale: float = 1.0,
        offset: Sequence[float] = (0.0, 0.0, 0.0),
        material: str | None = None,
        **common: Any,
    ) -> Scene:
        """Tessellate a build123d Shape/Part, CadQuery Workplane/Shape, or trimesh.Trimesh directly into IR."""
        mesh = extract_mesh(
            cad_obj,
            tolerance=tolerance,
            angular_tolerance=angular_tolerance,
            scale=scale,
            offset=offset,
        )
        if family_name:
            return self.add_component_family(
                sync_key,
                family_name=family_name,
                category=category,
                mesh=mesh,
                material=material,
                **common,
            )
        return self.add_direct_shape(
            sync_key,
            category=category,
            mesh=mesh,
            material=material,
            **common,
        )

    # ---- Native MEP primitives (Scene/BIM IR v0.2) ----

    @staticmethod
    def _build_mep_linear_elem(
        sync_key: str,
        kind: str,
        start: Sequence[float],
        end: Sequence[float],
        level: str,
        *,
        diameter_mm: float | None = None,
        width_mm: float | None = None,
        height_mm: float | None = None,
        shape: str = "rectangular",
        system_type: str | None = None,
        service_type: str | None = None,
        type_name: str | None = None,
        insulation_mm: float = 0.0,
        insulation_type: str | None = None,
        slope: float | None = None,
        connectors: Sequence[dict[str, Any]] | None = None,
    ) -> dict[str, Any]:
        if kind not in _LINEAR_MEP_KINDS:
            raise ValueError(
                f"Unsupported linear MEP kind '{kind}'; expected one of {sorted(_LINEAR_MEP_KINDS)}."
            )
        el: dict[str, Any] = {
            "sync_key": sync_key,
            "kind": kind,
            "curve": line(start, end),
            "level": level,
        }
        if kind == "pipe":
            d = _num(float(_GEOM_DEFAULTS["pipe_diameter_mm"]) if diameter_mm is None else diameter_mm)
            if d <= 0.0:
                raise ValueError("add_pipe 'diameter_mm' must be > 0.")
            ins = _num(insulation_mm)
            if ins < 0.0:
                raise ValueError("add_pipe 'insulation_mm' must be >= 0.")
            el["diameter_mm"] = d
            el["insulation_mm"] = ins
            if insulation_type:
                el["insulation_type"] = insulation_type
            if slope is not None:
                el["slope"] = _num(slope)
        elif kind == "duct":
            shp = str(shape or "rectangular").strip().lower()
            if shp not in _MEP_CONNECTOR_SHAPES:
                raise ValueError(
                    f"Unsupported duct shape '{shp}'; expected one of {sorted(_MEP_CONNECTOR_SHAPES)}."
                )
            el["shape"] = shp
            if shp == "round":
                d = _num(float(_GEOM_DEFAULTS["duct_diameter_mm"]) if diameter_mm is None else diameter_mm)
                if d <= 0.0:
                    raise ValueError("add_duct 'diameter_mm' must be > 0.")
                el["diameter_mm"] = d
                if width_mm is not None:
                    w = _num(width_mm)
                    if w <= 0.0:
                        raise ValueError("add_duct 'width_mm' must be > 0.")
                    el["width_mm"] = w
                if height_mm is not None:
                    h = _num(height_mm)
                    if h <= 0.0:
                        raise ValueError("add_duct 'height_mm' must be > 0.")
                    el["height_mm"] = h
            else:
                w = _num(float(_GEOM_DEFAULTS["duct_width_mm"]) if width_mm is None else width_mm)
                h = _num(float(_GEOM_DEFAULTS["duct_height_mm"]) if height_mm is None else height_mm)
                if w <= 0.0 or h <= 0.0:
                    raise ValueError("add_duct 'width_mm' and 'height_mm' must be > 0.")
                el["width_mm"] = w
                el["height_mm"] = h
                if diameter_mm is not None:
                    d = _num(diameter_mm)
                    if d <= 0.0:
                        raise ValueError("add_duct 'diameter_mm' must be > 0.")
                    el["diameter_mm"] = d
            ins = _num(insulation_mm)
            if ins < 0.0:
                raise ValueError("add_duct 'insulation_mm' must be >= 0.")
            el["insulation_mm"] = ins
            if insulation_type:
                el["insulation_type"] = insulation_type
            if slope is not None:
                el["slope"] = _num(slope)
        elif kind == "cable_tray":
            w = _num(float(_GEOM_DEFAULTS["cable_tray_width_mm"]) if width_mm is None else width_mm)
            h = _num(float(_GEOM_DEFAULTS["cable_tray_height_mm"]) if height_mm is None else height_mm)
            if w <= 0.0 or h <= 0.0:
                raise ValueError("add_cable_tray 'width_mm' and 'height_mm' must be > 0.")
            el["width_mm"] = w
            el["height_mm"] = h
            if service_type:
                el["service_type"] = service_type
        elif kind == "conduit":
            d = _num(float(_GEOM_DEFAULTS["conduit_diameter_mm"]) if diameter_mm is None else diameter_mm)
            if d <= 0.0:
                raise ValueError("add_conduit 'diameter_mm' must be > 0.")
            el["diameter_mm"] = d

        if system_type:
            el["system_type"] = system_type
        if type_name:
            el["type_name"] = type_name
        if connectors:
            el["connectors"] = [dict(c) for c in connectors]
        return el

    def add_pipe(
        self,
        sync_key: str,
        start: Sequence[float],
        end: Sequence[float],
        level: str,
        diameter_mm: float = float(_GEOM_DEFAULTS["pipe_diameter_mm"]),
        system_type: str | None = None,
        type_name: str | None = None,
        insulation_mm: float = 0.0,
        insulation_type: str | None = None,
        slope: float | None = None,
        connectors: Sequence[dict[str, Any]] | None = None,
        **common: Any,
    ) -> Scene:
        el = self._build_mep_linear_elem(
            sync_key,
            "pipe",
            start,
            end,
            level,
            diameter_mm=diameter_mm,
            system_type=system_type,
            type_name=type_name,
            insulation_mm=insulation_mm,
            insulation_type=insulation_type,
            slope=slope,
            connectors=connectors,
        )
        self._attach_common(el, **common)
        return self

    def add_duct(
        self,
        sync_key: str,
        start: Sequence[float],
        end: Sequence[float],
        level: str,
        width_mm: float | None = None,
        height_mm: float | None = None,
        diameter_mm: float | None = None,
        shape: str = "rectangular",
        system_type: str | None = None,
        type_name: str | None = None,
        insulation_mm: float = 0.0,
        insulation_type: str | None = None,
        slope: float | None = None,
        connectors: Sequence[dict[str, Any]] | None = None,
        **common: Any,
    ) -> Scene:
        el = self._build_mep_linear_elem(
            sync_key,
            "duct",
            start,
            end,
            level,
            width_mm=width_mm,
            height_mm=height_mm,
            diameter_mm=diameter_mm,
            shape=shape,
            system_type=system_type,
            type_name=type_name,
            insulation_mm=insulation_mm,
            insulation_type=insulation_type,
            slope=slope,
            connectors=connectors,
        )
        self._attach_common(el, **common)
        return self

    def add_cable_tray(
        self,
        sync_key: str,
        start: Sequence[float],
        end: Sequence[float],
        level: str,
        width_mm: float = float(_GEOM_DEFAULTS["cable_tray_width_mm"]),
        height_mm: float = float(_GEOM_DEFAULTS["cable_tray_height_mm"]),
        system_type: str | None = None,
        service_type: str | None = None,
        type_name: str | None = None,
        connectors: Sequence[dict[str, Any]] | None = None,
        **common: Any,
    ) -> Scene:
        el = self._build_mep_linear_elem(
            sync_key,
            "cable_tray",
            start,
            end,
            level,
            width_mm=width_mm,
            height_mm=height_mm,
            system_type=system_type,
            service_type=service_type,
            type_name=type_name,
            connectors=connectors,
        )
        self._attach_common(el, **common)
        return self

    def add_conduit(
        self,
        sync_key: str,
        start: Sequence[float],
        end: Sequence[float],
        level: str,
        diameter_mm: float = float(_GEOM_DEFAULTS["conduit_diameter_mm"]),
        system_type: str | None = None,
        type_name: str | None = None,
        connectors: Sequence[dict[str, Any]] | None = None,
        **common: Any,
    ) -> Scene:
        el = self._build_mep_linear_elem(
            sync_key,
            "conduit",
            start,
            end,
            level,
            diameter_mm=diameter_mm,
            system_type=system_type,
            type_name=type_name,
            connectors=connectors,
        )
        self._attach_common(el, **common)
        return self

    def add_mep_equipment(
        self,
        sync_key: str,
        location: Sequence[float],
        level: str,
        family_name: str | None = None,
        type_name: str | None = None,
        category: str = "OST_MechanicalEquipment",
        system_type: str | None = None,
        width_mm: float | None = None,
        depth_mm: float | None = None,
        height_mm: float | None = None,
        rotation_deg: float = 0.0,
        connectors: Sequence[dict[str, Any]] | None = None,
        **common: Any,
    ) -> Scene:
        el: dict[str, Any] = {
            "sync_key": sync_key,
            "kind": "mep_equipment",
            "location": _pt3(location),
            "level": level,
            "rotation_deg": _num(rotation_deg),
            "category": category,
        }
        if family_name:
            el["family_name"] = family_name
        if type_name:
            el["type_name"] = type_name
        if system_type:
            el["system_type"] = system_type
        if width_mm is not None:
            w = _num(width_mm)
            if w <= 0.0:
                raise ValueError("add_mep_equipment 'width_mm' must be > 0.")
            el["width_mm"] = w
        if depth_mm is not None:
            d = _num(depth_mm)
            if d <= 0.0:
                raise ValueError("add_mep_equipment 'depth_mm' must be > 0.")
            el["depth_mm"] = d
        if height_mm is not None:
            h = _num(height_mm)
            if h <= 0.0:
                raise ValueError("add_mep_equipment 'height_mm' must be > 0.")
            el["height_mm"] = h
        if connectors:
            el["connectors"] = [dict(c) for c in connectors]
        self._attach_common(el, **common)
        return self

    # ---- Obstacle-aware incremental MEP router ----

    @staticmethod
    def _obs_footprint_xy(obs: _IndexedElem) -> list[tuple[float, float]]:
        if obs.obb is not None:
            return list(obs.obb)
        if obs.poly is not None and len(obs.poly) >= 3:
            return list(obs.poly)
        return list(_obb_from_aabb_xy(obs.aabb[0], obs.aabb[1], obs.aabb[3], obs.aabb[4]))

    @staticmethod
    def _build_routed_connectors(
        el: dict[str, Any], prev_sk: str | None, next_sk: str | None
    ) -> list[dict[str, Any]]:
        curve = el["curve"]
        p0 = curve["start"]
        p1 = curve["end"]
        dx, dy, dz = p1[0] - p0[0], p1[1] - p0[1], p1[2] - p0[2]
        length = math.sqrt(dx * dx + dy * dy + dz * dz)
        if length > 1e-9:
            ux, uy, uz = dx / length, dy / length, dz / length
        else:
            ux, uy, uz = 1.0, 0.0, 0.0

        kind = str(el["kind"])
        domain_map = {
            "pipe": "piping",
            "duct": "hvac",
            "cable_tray": "cable_tray",
            "conduit": "conduit",
        }
        domain = domain_map.get(kind, "other")
        port_kwargs: dict[str, Any] = {"domain": domain}
        if kind in ("pipe", "conduit"):
            port_kwargs["shape"] = "round"
            if el.get("diameter_mm") is not None:
                port_kwargs["diameter_mm"] = el["diameter_mm"]
        elif kind == "duct":
            shp = str(el.get("shape") or "rectangular")
            port_kwargs["shape"] = shp
            if shp == "round" and el.get("diameter_mm") is not None:
                port_kwargs["diameter_mm"] = el["diameter_mm"]
            else:
                if el.get("width_mm") is not None:
                    port_kwargs["width_mm"] = el["width_mm"]
                if el.get("height_mm") is not None:
                    port_kwargs["height_mm"] = el["height_mm"]
        elif kind == "cable_tray":
            port_kwargs["shape"] = "rectangular"
            if el.get("width_mm") is not None:
                port_kwargs["width_mm"] = el["width_mm"]
            if el.get("height_mm") is not None:
                port_kwargs["height_mm"] = el["height_mm"]

        c_start = mep_connector(
            p0,
            id="start",
            direction=(-ux, -uy, -uz),
            connected_to=prev_sk,
            **port_kwargs,
        )
        c_end = mep_connector(
            p1,
            id="end",
            direction=(ux, uy, uz),
            connected_to=next_sk,
            **port_kwargs,
        )
        return [c_start, c_end]

    def _m_to_doc_pt(self, p_m: tuple[float, float, float]) -> tuple[float, float, float]:
        inv = 1.0 / self._scale
        return (p_m[0] * inv, p_m[1] * inv, p_m[2] * inv)

    def _make_probe_mep_elem(
        self,
        sync_key: str,
        kind: str,
        p0_m: tuple[float, float, float],
        p1_m: tuple[float, float, float],
        level: str,
        spec_kwargs: dict[str, Any],
    ) -> dict[str, Any]:
        kw = dict(spec_kwargs)
        len_xy = math.hypot(p1_m[0] - p0_m[0], p1_m[1] - p0_m[1])
        if len_xy < 1e-6 and "slope" in kw:
            kw.pop("slope", None)
        return self._build_mep_linear_elem(
            sync_key,
            kind,
            self._m_to_doc_pt(p0_m),
            self._m_to_doc_pt(p1_m),
            level,
            **kw,
        )

    def _probe_detour_candidate(
        self,
        segs_m: list[tuple[tuple[float, float, float], tuple[float, float, float]]],
        probe_prefix: str,
        kind: str,
        level: str,
        spec_kwargs: dict[str, Any],
    ) -> tuple[bool, float, list[str]]:
        """Check every sub-segment of a candidate detour without mutating Scene."""
        if not segs_m:
            return (False, float("inf"), [])
        total_len = 0.0
        extra_obs: list[str] = []
        for idx, (a, b) in enumerate(segs_m):
            seg_len = _dist3(a, b)
            if seg_len < _MIN_SEGMENT_M:
                return (False, float("inf"), extra_obs)
            total_len += seg_len
            cand = self._make_probe_mep_elem(
                f"{probe_prefix}_probe_{idx}",
                kind,
                a,
                b,
                level,
                spec_kwargs,
            )
            rep = self.check_incremental(cand)
            if not rep["ok"]:
                for err in rep["errors"]:
                    other_sk = err.get("other_sync_key")
                    if other_sk and other_sk not in extra_obs:
                        extra_obs.append(str(other_sk))
                return (False, float("inf"), extra_obs)
        return (True, total_len, [])

    def _generate_detour_polylines(
        self,
        p0_m: tuple[float, float, float],
        p1_m: tuple[float, float, float],
        obstacles: Sequence[_IndexedElem],
        *,
        half_w_m: float,
        half_h_m: float,
        clear_m: float,
        max_dz_m: float,
        max_dxy_m: float,
    ) -> list[list[tuple[tuple[float, float, float], tuple[float, float, float]]]]:
        """Build orthogonal 3-to-5-segment U-detour candidates around colliding obstacles."""
        candidates: list[list[tuple[tuple[float, float, float], tuple[float, float, float]]]] = []
        x0, y0, z0 = p0_m
        x1, y1, z1 = p1_m
        dx, dy, dz = x1 - x0, y1 - y0, z1 - z0
        len_xy = math.hypot(dx, dy)

        obs_z_min = min(obs.z0 for obs in obstacles)
        obs_z_max = max(obs.z1 for obs in obstacles)

        def _build_segs(pts: list[tuple[float, float, float]]) -> list[tuple[tuple[float, float, float], tuple[float, float, float]]]:
            out: list[tuple[tuple[float, float, float], tuple[float, float, float]]] = []
            for i in range(len(pts) - 1):
                if _dist3(pts[i], pts[i + 1]) > 1e-6:
                    out.append((pts[i], pts[i + 1]))
            return out

        if len_xy > 1e-6:
            ux, uy = dx / len_xy, dy / len_xy
            nx, ny = -uy, ux

            s_vals: list[float] = []
            t_vals: list[float] = []
            for obs in obstacles:
                for vx, vy in self._obs_footprint_xy(obs):
                    rx, ry = vx - x0, vy - y0
                    s_vals.append(rx * ux + ry * uy)
                    t_vals.append(rx * nx + ry * ny)
            if not s_vals:
                return candidates

            s_min, s_max = min(s_vals), max(s_vals)
            t_min, t_max = min(t_vals), max(t_vals)

            def _pt_stz(s: float, t: float, z: float) -> tuple[float, float, float]:
                return (x0 + s * ux + t * nx, y0 + s * uy + t * ny, z)

            def _z_along(s: float) -> float:
                frac = max(0.0, min(1.0, s / len_xy))
                return z0 + frac * dz

            # 1 & 2. Vertical U-detours (drop below soffit / rise above top)
            riser_proj_half = max(half_w_m, half_h_m) * (abs(ux) + abs(uy))
            margin_s_z = riser_proj_half + clear_m
            s_before_z = s_min - margin_s_z
            s_after_z = s_max + margin_s_z
            if s_before_z <= _MIN_SEGMENT_M:
                s_before_z = 0.0
            if s_after_z >= len_xy - _MIN_SEGMENT_M:
                s_after_z = len_xy

            if s_after_z - s_before_z >= _MIN_SEGMENT_M:
                z_enter = _z_along(s_before_z)
                z_exit = _z_along(s_after_z)

                # Candidate 1: Drop below obstacle soffit
                z_below = obs_z_min - half_h_m - clear_m
                if (
                    z_below <= min(z_enter, z_exit) - _MIN_SEGMENT_M
                    and max(abs(z_enter - z_below), abs(z_exit - z_below)) <= max_dz_m + 1e-6
                ):
                    pts = [
                        p0_m,
                        _pt_stz(s_before_z, 0.0, z_enter),
                        _pt_stz(s_before_z, 0.0, z_below),
                        _pt_stz(s_after_z, 0.0, z_below),
                        _pt_stz(s_after_z, 0.0, z_exit),
                        p1_m,
                    ]
                    segs = _build_segs(pts)
                    if segs:
                        candidates.append(segs)

                # Candidate 2: Rise above obstacle top
                z_above = obs_z_max + half_h_m + clear_m
                if (
                    z_above >= max(z_enter, z_exit) + _MIN_SEGMENT_M
                    and max(abs(z_above - z_enter), abs(z_above - z_exit)) <= max_dz_m + 1e-6
                ):
                    pts = [
                        p0_m,
                        _pt_stz(s_before_z, 0.0, z_enter),
                        _pt_stz(s_before_z, 0.0, z_above),
                        _pt_stz(s_after_z, 0.0, z_above),
                        _pt_stz(s_after_z, 0.0, z_exit),
                        p1_m,
                    ]
                    segs = _build_segs(pts)
                    if segs:
                        candidates.append(segs)

            # 3 & 4. Lateral XY jogs (+perp / -perp) around vertical obstacles (e.g. columns)
            margin_s_xy = half_w_m + clear_m
            s_before_xy = s_min - margin_s_xy
            s_after_xy = s_max + margin_s_xy
            if s_before_xy <= _MIN_SEGMENT_M:
                s_before_xy = 0.0
            if s_after_xy >= len_xy - _MIN_SEGMENT_M:
                s_after_xy = len_xy

            if s_after_xy - s_before_xy >= _MIN_SEGMENT_M:
                z_enter_xy = _z_along(s_before_xy)
                z_exit_xy = _z_along(s_after_xy)
                for t_detour in (
                    t_max + half_w_m + clear_m,
                    t_min - half_w_m - clear_m,
                ):
                    if _MIN_SEGMENT_M <= abs(t_detour) <= max_dxy_m + 1e-6:
                        pts = [
                            p0_m,
                            _pt_stz(s_before_xy, 0.0, z_enter_xy),
                            _pt_stz(s_before_xy, t_detour, z_enter_xy),
                            _pt_stz(s_after_xy, t_detour, z_exit_xy),
                            _pt_stz(s_after_xy, 0.0, z_exit_xy),
                            p1_m,
                        ]
                        segs = _build_segs(pts)
                        if segs:
                            candidates.append(segs)
            return candidates

        # Purely vertical leg: try cardinal lateral XY jogs around obstacle AABB
        if abs(dz) < _MIN_SEGMENT_M:
            return candidates
        obs_x0 = min(obs.aabb[0] for obs in obstacles)
        obs_y0 = min(obs.aabb[1] for obs in obstacles)
        obs_x1 = max(obs.aabb[3] for obs in obstacles)
        obs_y1 = max(obs.aabb[4] for obs in obstacles)
        going_up = z1 >= z0
        margin_z = half_h_m + clear_m
        if going_up:
            z_before = obs_z_min - margin_z
            z_after = obs_z_max + margin_z
            if z_before <= z0 + _MIN_SEGMENT_M:
                z_before = z0
            if z_after >= z1 - _MIN_SEGMENT_M:
                z_after = z1
            valid_span = z_after - z_before >= _MIN_SEGMENT_M
        else:
            z_before = obs_z_max + margin_z
            z_after = obs_z_min - margin_z
            if z_before >= z0 - _MIN_SEGMENT_M:
                z_before = z0
            if z_after <= z1 + _MIN_SEGMENT_M:
                z_after = z1
            valid_span = z_before - z_after >= _MIN_SEGMENT_M

        if valid_span:
            r_xy = max(half_w_m, half_h_m) + clear_m
            offsets = (
                ((obs_x1 + r_xy) - x0, 0.0),
                ((obs_x0 - r_xy) - x0, 0.0),
                (0.0, (obs_y1 + r_xy) - y0),
                (0.0, (obs_y0 - r_xy) - y0),
            )
            for ox, oy in offsets:
                dist_xy = math.hypot(ox, oy)
                if _MIN_SEGMENT_M <= dist_xy <= max_dxy_m + 1e-6:
                    pts = [
                        p0_m,
                        (x0, y0, z_before),
                        (x0 + ox, y0 + oy, z_before),
                        (x0 + ox, y0 + oy, z_after),
                        (x0, y0, z_after),
                        p1_m,
                    ]
                    segs = _build_segs(pts)
                    if segs:
                        candidates.append(segs)
        return candidates

    def _route_leg_m(
        self,
        p0_m: tuple[float, float, float],
        p1_m: tuple[float, float, float],
        probe_prefix: str,
        kind: str,
        level: str,
        spec_kwargs: dict[str, Any],
        *,
        half_w_m: float,
        half_h_m: float,
        clear_m: float,
        max_dz_m: float,
        max_dxy_m: float,
        depth: int = 0,
    ) -> list[tuple[tuple[float, float, float], tuple[float, float, float]]]:
        """Resolve one waypoint leg into 1+ collision-free meter-space segments."""
        direct_cand = self._make_probe_mep_elem(
            f"{probe_prefix}_direct", kind, p0_m, p1_m, level, spec_kwargs
        )
        rep = self.check_incremental(direct_cand)
        if rep["ok"]:
            return [(p0_m, p1_m)]

        clash_errs = [
            err
            for err in rep["errors"]
            if err.get("code") in ("CLASH_3D", "DUPLICATE_OVERLAP") and err.get("other_sync_key")
        ]
        if not clash_errs:
            raise GuardrailError(rep)

        obs_keys_seen: list[str] = []
        obstacles: list[_IndexedElem] = []
        for err in clash_errs:
            osk = str(err["other_sync_key"])
            if osk not in obs_keys_seen and osk in self._indexed_by_key:
                obs_keys_seen.append(osk)
                obstacles.append(self._indexed_by_key[osk])
        if not obstacles:
            raise GuardrailError(rep)

        def _pick_best(
            obs_subset: Sequence[_IndexedElem],
        ) -> tuple[list[tuple[tuple[float, float, float], tuple[float, float, float]]] | None, list[str]]:
            cands = self._generate_detour_polylines(
                p0_m,
                p1_m,
                obs_subset,
                half_w_m=half_w_m,
                half_h_m=half_h_m,
                clear_m=clear_m,
                max_dz_m=max_dz_m,
                max_dxy_m=max_dxy_m,
            )
            best_segs: list[tuple[tuple[float, float, float], tuple[float, float, float]]] | None = None
            best_len = float("inf")
            seen_extra: list[str] = []
            for c_idx, segs in enumerate(cands):
                ok, length, extra = self._probe_detour_candidate(
                    segs, f"{probe_prefix}_d{depth}_c{c_idx}", kind, level, spec_kwargs
                )
                if ok and length < best_len - 1e-9:
                    best_len = length
                    best_segs = segs
                else:
                    for ek in extra:
                        if ek not in seen_extra:
                            seen_extra.append(ek)
            return best_segs, seen_extra

        # Pass 1: single U-detour around all colliding obstacles together
        best, extra_keys = _pick_best(obstacles)
        if best is not None:
            return best

        # Pass 2: if detour hit secondary adjacent obstacle(s), try union once
        if depth < 2 and extra_keys:
            expanded = list(obstacles)
            added_any = False
            for ek in extra_keys:
                if ek not in obs_keys_seen and ek in self._indexed_by_key:
                    expanded.append(self._indexed_by_key[ek])
                    obs_keys_seen.append(ek)
                    added_any = True
            if added_any:
                best2, _ = _pick_best(expanded)
                if best2 is not None:
                    return best2

        # Pass 3: sequential obstacles along a long horizontal leg -> split past the nearest obstacle
        dx, dy, dz = p1_m[0] - p0_m[0], p1_m[1] - p0_m[1], p1_m[2] - p0_m[2]
        len_xy = math.hypot(dx, dy)
        if depth < 4 and len(obstacles) > 1 and len_xy > 1e-6:
            ux, uy = dx / len_xy, dy / len_xy

            def _obs_s_span(obs: _IndexedElem) -> tuple[float, float]:
                ss = [
                    (vx - p0_m[0]) * ux + (vy - p0_m[1]) * uy
                    for vx, vy in self._obs_footprint_xy(obs)
                ]
                return (min(ss), max(ss))

            ordered = sorted(obstacles, key=lambda o: _obs_s_span(o)[0])
            first_obs = ordered[0]
            _, first_s_max = _obs_s_span(first_obs)
            margin_split = max(half_w_m, half_h_m) * (abs(ux) + abs(uy)) + clear_m + 0.05
            s_split = first_s_max + margin_split
            if _MIN_SEGMENT_M < s_split < len_xy - _MIN_SEGMENT_M:
                frac = s_split / len_xy
                p_mid = (p0_m[0] + s_split * ux, p0_m[1] + s_split * uy, p0_m[2] + frac * dz)
                try:
                    head = self._route_leg_m(
                        p0_m,
                        p_mid,
                        f"{probe_prefix}_h{depth}",
                        kind,
                        level,
                        spec_kwargs,
                        half_w_m=half_w_m,
                        half_h_m=half_h_m,
                        clear_m=clear_m,
                        max_dz_m=max_dz_m,
                        max_dxy_m=max_dxy_m,
                        depth=depth + 1,
                    )
                    tail = self._route_leg_m(
                        p_mid,
                        p1_m,
                        f"{probe_prefix}_t{depth}",
                        kind,
                        level,
                        spec_kwargs,
                        half_w_m=half_w_m,
                        half_h_m=half_h_m,
                        clear_m=clear_m,
                        max_dz_m=max_dz_m,
                        max_dxy_m=max_dxy_m,
                        depth=depth + 1,
                    )
                    return head + tail
                except GuardrailError:
                    pass

        fail_errors = list(rep["errors"])
        fail_errors.append(
            {
                "code": "MEP_ROUTING_FAILED",
                "severity": "error",
                "sync_key": probe_prefix,
                "message": (
                    f"No collision-free {kind} detour found around {obs_keys_seen} within "
                    f"max_detour_z_mm={round(max_dz_m * 1000.0, 1)}, "
                    f"max_detour_xy_mm={round(max_dxy_m * 1000.0, 1)}."
                ),
                "hint": (
                    "Increase max_detour_z_mm/max_detour_xy_mm, adjust waypoint elevation, "
                    "or add an intermediate waypoint clear of obstacles."
                ),
                "metrics": {
                    "obstacles": obs_keys_seen,
                    "max_detour_z_mm": round(max_dz_m * 1000.0, 1),
                    "max_detour_xy_mm": round(max_dxy_m * 1000.0, 1),
                },
            }
        )
        fail_report: dict[str, Any] = {
            "ok": False,
            "status": "error",
            "sync_key": probe_prefix,
            "errors": fail_errors,
            "warnings": list(rep.get("warnings") or []),
            "excluded_joints": int(rep.get("excluded_joints") or 0),
            "elapsed_ms": float(rep.get("elapsed_ms") or 0.0),
        }
        raise GuardrailError(fail_report)

    def route_mep_path(
        self,
        prefix_key: str,
        waypoints: Sequence[Sequence[float]],
        kind: str,
        level: str,
        *,
        clearance_mm: float = 50.0,
        max_detour_z_mm: float = 900.0,
        max_detour_xy_mm: float = 1200.0,
        **mep_kwargs: Any,
    ) -> list[str]:
        """Obstacle-aware incremental MEP router generating clash-free IR v0.2 segments.

        Probes each waypoint leg against the spatial index (base_scene + existing elements).
        On collision with structural or MEP obstacles, evaluates orthogonal drop/rise (Z)
        and lateral (+perp/-perp XY) U-detours, commits the shortest clash-free polyline
        with deterministic ``{prefix_key}/seg_XX`` keys and wired ``connectors[]``, and
        returns the list of added ``sync_key``s. Raises ``GuardrailError`` (with full
        rollback) if no collision-free detour exists within bounds.
        """
        if kind not in _LINEAR_MEP_KINDS:
            raise ValueError(
                f"Unsupported MEP routing kind '{kind}'; expected one of {sorted(_LINEAR_MEP_KINDS)}."
            )
        if len(waypoints) < 2:
            raise ValueError("route_mep_path requires at least 2 waypoints.")

        prefix_clean = str(prefix_key).rstrip("/")
        if not prefix_clean or not _SYNC_KEY_RE.match(f"{prefix_clean}/seg_01"):
            raise ValueError(f"Invalid prefix_key '{prefix_key}' for route_mep_path.")

        common_keys = {"name", "layer", "parameters", "type_parameters", "annotations", "extensions"}
        common_kwargs: dict[str, Any] = {}
        spec_kwargs: dict[str, Any] = {}
        for k, v in mep_kwargs.items():
            if k == "connectors":
                continue
            if k in common_keys:
                common_kwargs[k] = v
            else:
                spec_kwargs[k] = v

        # Resolve effective cross-section dimensions (including 2 * insulation_mm)
        sample_el = self._build_mep_linear_elem(
            f"{prefix_clean}/seg_00",
            kind,
            (0.0, 0.0, 0.0),
            (1000.0 if self.units == "mm" else 1.0, 0.0, 0.0),
            level,
            **spec_kwargs,
        )
        w_m, h_m = _mep_linear_dims_m(kind, sample_el)
        half_w_m = w_m * 0.5
        half_h_m = h_m * 0.5
        clear_m = max(0.0, float(clearance_mm)) * 0.001
        max_dz_m = max(0.0, float(max_detour_z_mm)) * 0.001
        max_dxy_m = max(0.0, float(max_detour_xy_mm)) * 0.001

        pts_m: list[tuple[float, float, float]] = []
        for wp in waypoints:
            p_m = _pt3_m(_pt3(wp), self._scale)
            if p_m is None:
                raise ValueError(f"Invalid waypoint {wp!r}.")
            pts_m.append(p_m)

        self._ensure_index_synced()
        prev_elem_count = len(self.elements)
        prev_findings_count = len(self.guardrail_findings)
        added_elems: list[dict[str, Any]] = []
        seg_idx = 1

        try:
            for leg_i in range(len(pts_m) - 1):
                p0_m = pts_m[leg_i]
                p1_m = pts_m[leg_i + 1]
                leg_segs = self._route_leg_m(
                    p0_m,
                    p1_m,
                    f"{prefix_clean}/leg_{leg_i + 1:02d}",
                    kind,
                    level,
                    spec_kwargs,
                    half_w_m=half_w_m,
                    half_h_m=half_h_m,
                    clear_m=clear_m,
                    max_dz_m=max_dz_m,
                    max_dxy_m=max_dxy_m,
                )
                for seg_a, seg_b in leg_segs:
                    sk = f"{prefix_clean}/seg_{seg_idx:02d}"
                    seg_idx += 1
                    el = self._make_probe_mep_elem(sk, kind, seg_a, seg_b, level, spec_kwargs)
                    committed = self._attach_common(el, **common_kwargs)
                    added_elems.append(committed)
                    # Ensure index tracks newly committed sub-segment even when guardrail=False
                    self._ensure_index_synced()

            # Wire topological connectors[] across consecutive elbow/continuation nodes
            n_added = len(added_elems)
            for i, el in enumerate(added_elems):
                prev_sk = added_elems[i - 1]["sync_key"] if i > 0 else None
                next_sk = added_elems[i + 1]["sync_key"] if i + 1 < n_added else None
                el["connectors"] = self._build_routed_connectors(el, prev_sk, next_sk)
                if self.guardrail or self._index_initialized:
                    self._index_element(el, self._scale)
        except Exception:
            # Roll back all segments committed during this route_mep_path call
            for el in added_elems:
                sk = str(el["sync_key"])
                self._seen_keys.discard(sk)
                self._remove_from_grid(sk)
            del self.elements[prev_elem_count:]
            del self.guardrail_findings[prev_findings_count:]
            self._indexed_elem_count = len(self.elements)
            raise

        return [str(el["sync_key"]) for el in added_elems]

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
