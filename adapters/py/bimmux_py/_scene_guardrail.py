"""Incremental spawn guardrail and spatial grid index mixin for bimmux_py.Scene."""

from __future__ import annotations

import json
import math
import subprocess
import time
from pathlib import Path
from typing import Any

from ._scene_defaults import (
    GuardrailFinding,
    GuardrailReport,
    _CLASH_ERROR_PEN_M,
    _COLUMN_DEFAULT_HEIGHT_M,
    _DUPLICATE_IOU_THRESHOLD,
    _FLOATING_Z_TOL_M,
    _FLUSH_Z_TOL_M,
    _LINEAR_MEP_KINDS,
    _MAX_CELLS_PER_ELEM,
    _MIN_SEGMENT_M,
    _SPATIAL_CELL_M,
    _WALL_DEFAULT_HEIGHT_M,
    _mep_equipment_dims_m,
    _mep_linear_dims_m,
)
from ._scene_geometry import (
    _IndexedElem,
    _compute_3d_iou,
    _curve_endpoints_m,
    _curve_min_len_m,
    _curve_sample_pts_m,
    _dist2,
    _dist3,
    _extract_loop_xy_m,
    _is_mep_joint_exclusion,
    _is_structural_joint_exclusion,
    _obb_from_aabb_xy,
    _obb_from_center,
    _obb_from_segment,
    _parse_mep_connectors_m,
    _pt3_m,
    _validate_loop_geometry,
    _xy_penetration_m,
)


class _SceneGuardrailMixin:
    """Spatial index, base scene loading, and incremental clash guardrail for Scene."""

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
