"""Fluent Scene/BIM IR v0.1 builder & CadQuery / build123d / trimesh bridge.

Designed for AI-agent and computational design scripts:
    from bimpipe_py import Scene, rect_loop

    s = Scene("tower-concept", units="mm")
    s.add_level("level/L01", 0, name="Level 1")
    s.add_wall("core/wall/south", (0, 0, 0), (8000, 0, 0), level="Level 1", height=3600)
    s.add_floor("slab/L01", rect_loop(0, 0, 8000, 6000), level="Level 1")
    s.emit()  # -> stdout -> | bimpipe apply - --fallback-types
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

_MIN_SEGMENT_M = 0.005
_LOOP_GAP_TOL_M = 0.0005
_SLOPPY_LOOP_MAX_GAP_M = 0.25
_FLUSH_Z_TOL_M = 0.002
_CLASH_ERROR_PEN_M = 0.015
_DUPLICATE_IOU_THRESHOLD = 0.90
_FLOATING_Z_TOL_M = 0.01
_SPATIAL_CELL_M = 5.0
_MAX_CELLS_PER_ELEM = 256

_WALL_THICK_BOUNDS_MM = (30.0, 1500.0)
_SLAB_THICK_BOUNDS_MM = (40.0, 2000.0)
_SECTION_DIM_BOUNDS_MM = (100.0, 2500.0)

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
        return 0.20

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
        return 0.60 if kind == "toposolid" else 0.20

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
        return fallback if fallback is not None else (0.40, 0.40)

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
        fw, fd = fallback if fallback is not None else (0.30, 0.45)
        return (w_mm * 0.001 if w_mm is not None else fw, d_mm * 0.001 if d_mm is not None else fd)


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
        "obb",
        "poly",
        "holes",
        "center_xy",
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
        obb: tuple[tuple[float, float], tuple[float, float], tuple[float, float], tuple[float, float]] | None = None,
        poly: list[tuple[float, float]] | None = None,
        holes: list[list[tuple[float, float]]] | None = None,
        center_xy: tuple[float, float] | None = None,
    ) -> None:
        self.sync_key = sync_key
        self.kind = kind
        self.host_sync_key = host_sync_key
        self.aabb = aabb
        self.z0 = aabb[2]
        self.z1 = aabb[5]
        self.thickness = thickness
        self.seg = seg
        self.obb = obb
        self.poly = poly
        self.holes = holes if holes is not None else []
        self.center_xy = (
            center_xy
            if center_xy is not None
            else ((aabb[0] + aabb[3]) * 0.5, (aabb[1] + aabb[4]) * 0.5)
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


class Scene:
    """Fluent Scene/BIM IR v0.1 container for Python parametric BIM scripts."""

    def __init__(
        self,
        source_id: str,
        units: str = "mm",
        origin: str = "project_base",
        tool: str = "bimpipe-py",
        file: str | None = None,
        guardrail: bool = False,
        base_scene: dict[str, Any] | str | Path | None = None,
        catalog: dict[str, Any] | str | Path | None = None,
        strict_guardrail: bool = False,
        ignore_construction_joints: bool = True,
    ) -> None:
        if units not in ("mm", "m"):
            raise ValueError(f"Unsupported units '{units}'; expected 'mm' or 'm'.")
        self.units = units
        self._scale = 1.0 if units == "m" else 0.001
        self.origin = origin
        self.source: dict[str, Any] = {
            "id": source_id,
            "tool": tool,
            "generated_at": _dt.datetime.now(_dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        }
        if file:
            self.source["file"] = str(file)
        self.elements: list[dict[str, Any]] = []
        self.diagnostics: list[dict[str, Any]] = []
        self.extensions: dict[str, Any] = {}
        self._seen_keys: set[str] = set()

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
        if kind in ("level", "grid", "room", "area", "opening", ""):
            return None
        sk = str(el.get("sync_key") or "")
        host_sk_raw = el.get("host_sync_key")
        host_sk = str(host_sk_raw) if host_sk_raw else None
        lvl_key = str(el.get("level") or "").strip().lower()
        lvl_z = self._levels_z.get(lvl_key)
        default_h_m = 3.0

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
                    h_m = float(h_raw) * scale if h_raw is not None else default_h_m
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
                h_m = float(h_raw) * scale if h_raw is not None else default_h_m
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

                # Exclusions 3-5: Wall L-corner, Wall T-junction, Beam-Column/Wall End Bearing
                if self.ignore_construction_joints and _is_structural_joint_exclusion(cur, other):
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
        bimpipe_bin: str = "bimpipe",
    ) -> dict[str, Any]:
        """Pipe this Scene IR to `bimpipe clash --base <base> --incremental - --json` for exact Rust 3D verification."""
        cmd: list[str] = [
            str(bimpipe_bin),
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
        annotations: list[dict[str, Any]] | None = None,
        extensions: dict[str, Any] | None = None,
    ) -> dict[str, Any]:
        if name is not None:
            elem["name"] = name
        if layer is not None:
            elem["layer"] = layer
        if parameters:
            elem["parameters"] = dict(parameters)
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
        self._attach_common(el, **common)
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

    def add_diagnostic(
        self,
        message: str,
        level: str = "info",
        code: str | None = None,
        metrics: dict[str, Any] | None = None,
        filter_name: str = "bimpipe-py",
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
        doc: dict[str, Any] = {
            "schema_version": "0.1",
            "units": self.units,
            "coord_system": {"origin": self.origin},
            "source": dict(self.source),
            "elements": list(self.elements),
        }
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
        src = data.get("source") or {}
        cs = data.get("coord_system") or {}
        scene = cls(
            source_id=str(src.get("id") or "imported"),
            units=str(data.get("units") or "mm"),
            origin=str(cs.get("origin") or "project_base"),
            tool=str(src.get("tool") or "bimpipe-py"),
            file=src.get("file"),
        )
        scene.source.update(src)
        for el in data.get("elements") or []:
            scene._add(dict(el))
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

    def _run_bimpipe(
        self,
        subcommand: str,
        target: str | None = None,
        doc: str | None = None,
        extra_args: Iterable[str] = (),
    ) -> tuple[int, dict[str, Any]]:
        cmd = ["bimpipe", "--json"]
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
        return self._run_bimpipe("plan", target=target, doc=doc, extra_args=extra)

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
        return self._run_bimpipe("apply", target=target, doc=doc, extra_args=extra)
