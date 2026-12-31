"""Architectural, structural, site, spatial, and CAD element builders mixin for bimmux_py.Scene."""

from __future__ import annotations

import math
from typing import TYPE_CHECKING, Any, Sequence

from ._scene_defaults import (
    _RAILING_PLACEMENTS,
    _RAILING_SIDES,
    _RAMP_REPRESENTATIONS,
    _SYNC_KEY_RE,
)
from ._scene_primitives import (
    _num,
    _pt3,
    curtain_door_family,
    extract_mesh,
    line,
)

if TYPE_CHECKING:
    from .scene import Scene


class _SceneElementsMixin:
    """Datum, architectural, structural, circulation, spatial, and CAD builders for Scene."""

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
