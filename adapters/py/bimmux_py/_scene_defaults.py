"""Shared geometry defaults, constants, guardrail types, and dimension hints for bimmux_py."""

from __future__ import annotations

import json
import math
import re
from pathlib import Path
from typing import Any, Sequence, TypedDict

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
