"""Native MEP builders and obstacle-aware incremental MEP router mixin for bimmux_py.Scene."""

from __future__ import annotations

import math
from typing import TYPE_CHECKING, Any, Sequence

from ._scene_defaults import (
    GuardrailError,
    _GEOM_DEFAULTS,
    _LINEAR_MEP_KINDS,
    _MEP_CONNECTOR_SHAPES,
    _MIN_SEGMENT_M,
    _SYNC_KEY_RE,
    _mep_linear_dims_m,
)
from ._scene_geometry import (
    _IndexedElem,
    _dist3,
    _obb_from_aabb_xy,
    _pt3_m,
)
from ._scene_primitives import (
    _num,
    _pt3,
    line,
    mep_connector,
)

if TYPE_CHECKING:
    from .scene import Scene


class _SceneMepMixin:
    """Native MEP element builders and obstacle-aware MEP path router for Scene."""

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
