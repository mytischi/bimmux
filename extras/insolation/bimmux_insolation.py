#!/usr/bin/env python3
"""bimmux-insolation: 3D solar trajectory & shadow ray-casting UNIX filter (SanPiN 1.2.3685-21).

Reads Scene/BIM IR v0.1 JSON from stdin (or file), builds a 3D trimesh occluder scene from
walls, slabs, roofs, and DirectShapes (including .3dm Brep bounding/mesh geometry), evaluates
unobstructed continuous & total sunlight hours for rooms, adaptive panels, or facade walls,
appends typed annotations[] + color_rgb + diagnostics[], and writes enriched IR to stdout.
"""

from __future__ import annotations

import argparse
import json
import math
import sys
from datetime import datetime
from pathlib import Path
from typing import Any

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from _deps import require_modules

_mods = require_modules("bimmux-insolation", "insolation/requirements.txt", [("numpy", "numpy"), ("shapely.geometry", "shapely"), ("trimesh", "trimesh")])
np = _mods["numpy"]
sg = _mods["shapely.geometry"]
trimesh = _mods["trimesh"]

STATUS_RGB = {
    "ok": [76, 183, 130],
    "warn": [245, 166, 35],
    "fail": [234, 67, 53],
}


def solar_rays_for_date(
    lat_deg: float,
    month_day: str,
    step_min: int = 5,
    min_alt_deg: float = 5.0,
    north_deg: float = 0.0,
) -> list[tuple[float, float, float, np.ndarray]]:
    """Compute (solar_hour, altitude_deg, azimuth_deg, unit_vec_xyz) across the design day.

    Coordinate convention: +Y = True North, +X = East, +Z = Up (rotated by north_deg CCW).
    """
    dt = datetime.strptime(f"2026-{month_day}", "%Y-%m-%d")
    doy = dt.timetuple().tm_yday
    lat = math.radians(lat_deg)
    # Cooper/Spencer solar declination
    decl = math.radians(23.44 * math.sin(2.0 * math.pi * (doy - 81) / 365.0))
    north_rad = math.radians(north_deg)

    rays: list[tuple[float, float, float, np.ndarray]] = []
    total_steps = int(round(24 * 60 / step_min))
    for i in range(total_steps):
        solar_hr = (i * step_min) / 60.0
        hour_angle = math.radians(15.0 * (solar_hr - 12.0))
        sin_alt = math.sin(lat) * math.sin(decl) + math.cos(lat) * math.cos(decl) * math.cos(hour_angle)
        sin_alt = max(-1.0, min(1.0, sin_alt))
        alt = math.asin(sin_alt)
        alt_deg = math.degrees(alt)
        if alt_deg < min_alt_deg:
            continue

        cos_alt = math.cos(alt)
        if abs(cos_alt) < 1e-6:
            az = math.pi
        else:
            cos_az = (math.sin(decl) - sin_alt * math.sin(lat)) / (cos_alt * math.cos(lat))
            cos_az = max(-1.0, min(1.0, cos_az))
            az = math.acos(cos_az)
            if hour_angle > 0.0:
                az = 2.0 * math.pi - az

        az_rot = az - north_rad
        vec = np.array(
            [
                math.sin(az_rot) * cos_alt,
                math.cos(az_rot) * cos_alt,
                sin_alt,
            ],
            dtype=float,
        )
        rays.append((solar_hr, alt_deg, math.degrees(az), vec))

    return rays


def curve_points_m(curve: dict[str, Any], scale: float) -> list[np.ndarray]:
    ctype = (curve.get("type") or "").lower()
    if ctype == "line":
        return [np.array(curve["start"], dtype=float) * scale, np.array(curve["end"], dtype=float) * scale]
    if ctype == "arc":
        p0 = np.array(curve["start"], dtype=float) * scale
        pm = np.array(curve["mid"], dtype=float) * scale
        p1 = np.array(curve["end"], dtype=float) * scale
        return [p0, pm, p1]
    if ctype == "nurbs":
        return [np.array(p, dtype=float) * scale for p in curve.get("control_points", [])]
    return []


def build_wall_mesh(p0: np.ndarray, p1: np.ndarray, z_bot: float, z_top: float, thickness: float = 0.2) -> trimesh.Trimesh | None:
    d = p1[:2] - p0[:2]
    L = float(np.linalg.norm(d))
    if L < 0.05 or z_top <= z_bot + 0.05:
        return None
    n = np.array([-d[1] / L, d[0] / L]) * (thickness * 0.5)
    c0, c1, c2, c3 = p0[:2] - n, p1[:2] - n, p1[:2] + n, p0[:2] + n
    poly = sg.Polygon([c0, c1, c2, c3])
    if not poly.is_valid or poly.area < 1e-4:
        return None
    mesh = trimesh.creation.extrude_polygon(poly, height=z_top - z_bot)
    mesh.apply_translation([0.0, 0.0, z_bot])
    return mesh


def build_slab_mesh(boundary: list[dict[str, Any]], openings: list[list[dict[str, Any]]], z: float, scale: float, thickness: float = 0.25) -> trimesh.Trimesh | None:
    def loop_xy(loop: list[dict[str, Any]]) -> list[tuple[float, float]]:
        pts: list[tuple[float, float]] = []
        for seg in loop:
            cpts = curve_points_m(seg, scale)
            for p in cpts[:-1]:
                pts.append((float(p[0]), float(p[1])))
        return pts

    outer = loop_xy(boundary)
    if len(outer) < 3:
        return None
    holes = [loop_xy(op) for op in openings if len(loop_xy(op)) >= 3]
    poly = sg.Polygon(outer, holes=holes)
    if not poly.is_valid:
        poly = poly.buffer(0)
    if poly.is_empty or poly.area < 1e-4:
        return None
    if isinstance(poly, sg.MultiPolygon):
        poly = max(poly.geoms, key=lambda g: g.area)
    mesh = trimesh.creation.extrude_polygon(poly, height=thickness)
    mesh.apply_translation([0.0, 0.0, z - thickness])
    return mesh


def build_direct_shape_mesh(el: dict[str, Any], scale: float) -> trimesh.Trimesh | None:
    mesh_dict = el.get("mesh") or (el.get("geometry_ref") or {}).get("fallback_mesh")
    if mesh_dict and mesh_dict.get("vertices") and mesh_dict.get("faces"):
        verts = np.array(mesh_dict["vertices"], dtype=float) * scale
        tris: list[list[int]] = []
        for f in mesh_dict["faces"]:
            if len(f) == 3:
                tris.append([int(f[0]), int(f[1]), int(f[2])])
            elif len(f) >= 4:
                tris.append([int(f[0]), int(f[1]), int(f[2])])
                tris.append([int(f[0]), int(f[2]), int(f[3])])
        if tris:
            return trimesh.Trimesh(vertices=verts, faces=np.array(tris, dtype=int), process=False)

    gref = el.get("geometry_ref") or {}
    if gref.get("format") == "3dm" and gref.get("path") and Path(gref["path"]).exists():
        try:
            import rhino3dm as r

            sub = r.File3dm.Read(str(gref["path"]))
            if sub is not None:
                parts: list[trimesh.Trimesh] = []
                for obj in sub.Objects:
                    bb = obj.Geometry.GetBoundingBox(True)
                    ext = np.array([bb.Max.X - bb.Min.X, bb.Max.Y - bb.Min.Y, bb.Max.Z - bb.Min.Z], dtype=float) * scale
                    if np.all(ext > 0.01):
                        ctr = np.array([bb.Min.X + bb.Max.X, bb.Min.Y + bb.Max.Y, bb.Min.Z + bb.Max.Z], dtype=float) * 0.5 * scale
                        box = trimesh.creation.box(extents=ext)
                        box.apply_translation(ctr)
                        parts.append(box)
                if parts:
                    return trimesh.util.concatenate(parts)
        except Exception:
            return None
    return None


def rays_blocked_moller_trumbore(
    origins: np.ndarray,
    directions: np.ndarray,
    triangles: np.ndarray,
    t_min: float = 1e-2,
) -> np.ndarray:
    """Exact vectorized NumPy Moller-Trumbore ray-triangle occlusion test (zero rtree/embree dependency)."""
    n_rays = len(origins)
    blocked = np.zeros(n_rays, dtype=bool)
    if triangles is None or len(triangles) == 0 or n_rays == 0:
        return blocked

    v0 = triangles[:, 0, :]
    e1 = triangles[:, 1, :] - v0
    e2 = triangles[:, 2, :] - v0

    for i in range(n_rays):
        orig = origins[i]
        d = directions[i]
        h = np.cross(d, e2)
        a = np.einsum("ij,ij->i", e1, h)
        valid = np.abs(a) > 1e-8
        if not np.any(valid):
            continue

        f = np.zeros_like(a)
        f[valid] = 1.0 / a[valid]
        s = orig - v0
        u = f * np.einsum("ij,ij->i", s, h)
        valid &= (u >= 0.0) & (u <= 1.0)
        if not np.any(valid):
            continue

        q = np.cross(s[valid], e1[valid])
        v = f[valid] * (q @ d)
        ok_v = (v >= 0.0) & ((u[valid] + v) <= 1.0)
        if not np.any(ok_v):
            continue

        t = f[valid][ok_v] * np.einsum("ij,ij->i", e2[valid][ok_v], q[ok_v])
        if np.any(t > t_min):
            blocked[i] = True

    return blocked


def compute_sun_intervals(lit_hours: list[float], step_hr: float) -> tuple[float, float, float, str]:
    """Return (total_hours, max_continuous_hours, intermittent_hours, window_str)."""
    if not lit_hours:
        return 0.0, 0.0, 0.0, "none"

    intervals: list[tuple[float, float]] = []
    start = lit_hours[0]
    prev = lit_hours[0]
    for h in lit_hours[1:]:
        if h - prev <= step_hr * 1.5:
            prev = h
        else:
            intervals.append((start, prev + step_hr))
            start = h
            prev = h
    intervals.append((start, prev + step_hr))

    durations = [b - a for a, b in intervals]
    total = sum(durations)
    max_cont = max(durations)
    # SanPiN intermittent rule: sum of intervals, at least one >= 1.0h
    intermittent = total if any(d >= 1.0 for d in durations) else max_cont

    def fmt(h: float) -> str:
        hh = int(h)
        mm = int(round((h - hh) * 60))
        if mm == 60:
            hh += 1
            mm = 0
        return f"{hh:02d}:{mm:02d}"

    win = ", ".join(f"{fmt(a)}-{fmt(b)}" for a, b in intervals)
    return round(total, 2), round(max_cont, 2), round(intermittent, 2), win


def main() -> int:
    parser = argparse.ArgumentParser(
        prog="bimmux-insolation",
        description="3D solar trajectory & shadow ray-casting UNIX filter (SanPiN 1.2.3685-21) over Scene/BIM IR v0.1.",
    )
    parser.add_argument("input", nargs="?", default="-", help="Input Scene/BIM IR JSON file or '-' for stdin")
    parser.add_argument("-o", "--out", help="Write enriched IR JSON to file instead of stdout")
    parser.add_argument("--lat", type=float, default=55.7558, help="Site latitude degrees N (default: 55.7558 Moscow)")
    parser.add_argument("--date", default="03-22", help="Design date MM-DD (default: 03-22 equinox per SanPiN central zone)")
    parser.add_argument("--step-min", type=int, default=5, help="Solar time step in minutes (default: 5)")
    parser.add_argument("--min-alt", type=float, default=5.0, help="Minimum solar altitude degrees (default: 5.0)")
    parser.add_argument("--north-deg", type=float, default=0.0, help="True North CCW angle from +Y in degrees")
    parser.add_argument("--req-hours", type=float, default=2.0, help="Required continuous insolation hours (default: 2.0h)")
    parser.add_argument("--eval-walls", action="store_true", help="Always evaluate facade walls even if rooms/panels exist")
    parser.add_argument("--fail-on", choices=["none", "fail", "warn"], default="none", help="Exit with code 2 if threshold reached")
    args = parser.parse_args()

    if args.input and args.input != "-":
        raw = Path(args.input).read_text(encoding="utf-8")
    else:
        sys.stdin.reconfigure(encoding="utf-8")
        raw = sys.stdin.read()

    doc = json.loads(raw)
    units = (doc.get("units") or "mm").lower()
    scale = 1.0 if units == "m" else 0.001
    elements = doc.get("elements") or []

    # 1. Level elevations map
    levels_z: dict[str, float] = {}
    for el in elements:
        if el.get("kind") == "level":
            z_m = float(el.get("elevation", 0.0)) * scale
            if el.get("name"):
                levels_z[str(el["name"]).lower()] = z_m
            if el.get("sync_key"):
                levels_z[str(el["sync_key"]).lower()] = z_m

    # 2. Build 3D occluder scene (trimesh) from walls, floors/roofs, and DirectShapes
    occluder_meshes: list[trimesh.Trimesh] = []
    wall_midpoints: list[np.ndarray] = []

    for el in elements:
        kind = (el.get("kind") or "").lower()
        if kind == "wall":
            pts = curve_points_m(el.get("curve") or {}, scale)
            if len(pts) >= 2:
                z_bot = levels_z.get(str(el.get("level", "")).lower(), float(pts[0][2]))
                top_key = str(el.get("top_level") or "").lower()
                if top_key in levels_z:
                    z_top = levels_z[top_key]
                else:
                    z_top = z_bot + float(el.get("height", 3600.0 if units == "mm" else 3.6)) * scale
                wall_midpoints.append((pts[0] + pts[-1]) * 0.5)
                for i in range(len(pts) - 1):
                    wm = build_wall_mesh(pts[i], pts[i + 1], z_bot, z_top)
                    if wm is not None:
                        occluder_meshes.append(wm)

        elif kind in ("floor", "roof", "ceiling"):
            z_lvl = levels_z.get(str(el.get("level", "")).lower(), 0.0)
            sm = build_slab_mesh(el.get("boundary") or [], el.get("openings") or [], z_lvl, scale)
            if sm is not None:
                occluder_meshes.append(sm)

        elif kind == "direct_shape":
            dm = build_direct_shape_mesh(el, scale)
            if dm is not None:
                occluder_meshes.append(dm)

    scene_mesh = trimesh.util.concatenate(occluder_meshes) if occluder_meshes else None
    building_centroid = np.mean(wall_midpoints, axis=0) if wall_midpoints else np.zeros(3)

    # 3. Collect evaluation targets: rooms, adaptive/window panels, and (optionally/fallback) facade walls
    targets: list[tuple[dict[str, Any], np.ndarray, np.ndarray | None]] = []

    for el in elements:
        kind = (el.get("kind") or "").lower()
        if kind in ("room", "area") and el.get("location"):
            pt = np.array(el["location"], dtype=float) * scale
            pt[2] += 1.2  # standard window sill evaluation height
            targets.append((el, pt, None))
        elif kind == "family_instance" and el.get("adaptive_points"):
            pts = np.array(el["adaptive_points"], dtype=float) * scale
            ctr = np.mean(pts, axis=0)
            normal = None
            if len(pts) >= 3:
                v1, v2 = pts[1] - pts[0], pts[2] - pts[0]
                n = np.cross(v1, v2)
                n_len = float(np.linalg.norm(n))
                if n_len > 1e-6:
                    normal = n / n_len
                    # Orient outward from building centroid
                    if float(np.dot(normal[:2], ctr[:2] - building_centroid[:2])) < 0:
                        normal = -normal
                    ctr = ctr + normal * 0.25
            targets.append((el, ctr, normal))

    if args.eval_walls or not targets:
        for el in elements:
            if (el.get("kind") or "").lower() != "wall":
                continue
            pts = curve_points_m(el.get("curve") or {}, scale)
            if len(pts) < 2:
                continue
            p0, p1 = pts[0], pts[-1]
            z_bot = levels_z.get(str(el.get("level", "")).lower(), float(p0[2]))
            top_key = str(el.get("top_level") or "").lower()
            z_top = levels_z[top_key] if top_key in levels_z else (z_bot + float(el.get("height", 3600.0 if units == "mm" else 3.6)) * scale)
            mid = (p0 + p1) * 0.5
            mid[2] = z_bot + min(1.5, (z_top - z_bot) * 0.5)
            d = p1[:2] - p0[:2]
            L = float(np.linalg.norm(d))
            if L < 0.1:
                continue
            n2 = np.array([-d[1] / L, d[0] / L])
            # Orient normal outward away from building envelope centroid
            out_vec = mid[:2] - building_centroid[:2]
            if float(np.dot(n2, out_vec)) < 0:
                n2 = -n2
            normal = np.array([n2[0], n2[1], 0.0], dtype=float)
            test_pt = mid + normal * 0.35
            targets.append((el, test_pt, normal))

    # 4. Run vectorized 3D solar ray casting
    rays = solar_rays_for_date(args.lat, args.date, args.step_min, args.min_alt, args.north_deg)
    step_hr = args.step_min / 60.0
    inv_scale = 1.0 / scale
    ray_dirs = np.array([item[3] for item in rays], dtype=float) if rays else np.zeros((0, 3))
    ray_hours = [item[0] for item in rays]
    ray_vis_len_m = 4.0

    ok_c = warn_c = fail_c = 0
    for el, origin, normal in targets:
        rays_lit_pts: list[list[float]] = []
        rays_blocked_pts: list[list[float]] = []

        if len(ray_dirs) == 0:
            lit_hours = []
        else:
            # Self-hemisphere check: facade/panel only receives sun on its outward side (dot(normal, sun) > sin(5 deg) grazing)
            if normal is not None:
                facing_mask = (ray_dirs @ normal) > 0.08
            else:
                facing_mask = np.ones(len(ray_dirs), dtype=bool)

            active_idx = np.where(facing_mask)[0]
            lit_hours = []
            if len(active_idx) > 0:
                dirs = ray_dirs[active_idx]
                origins = np.repeat(origin.reshape(1, 3), len(dirs), axis=0)
                if scene_mesh is not None:
                    blocked = rays_blocked_moller_trumbore(origins, dirs, scene_mesh.triangles)
                else:
                    blocked = np.zeros(len(dirs), dtype=bool)
                sample_stride = max(1, int(round(30.0 / max(1, args.step_min))))
                for idx_local, is_hit in enumerate(blocked):
                    global_i = int(active_idx[idx_local])
                    hr = ray_hours[global_i]
                    if not is_hit:
                        lit_hours.append(hr)
                    # Record clean 30-min presentation ray fan for Rhino & report overlays
                    if global_i % sample_stride == 0:
                        tip = (origin + dirs[idx_local] * ray_vis_len_m) * inv_scale
                        tip_list = [round(float(tip[0]), 2), round(float(tip[1]), 2), round(float(tip[2]), 2)]
                        if is_hit:
                            rays_blocked_pts.append(tip_list)
                        else:
                            rays_lit_pts.append(tip_list)

        total_h, cont_h, inter_h, window_str = compute_sun_intervals(lit_hours, step_hr)
        if cont_h >= args.req_hours:
            status = "ok"
            ok_c += 1
        elif inter_h >= args.req_hours + 0.5 or cont_h >= args.req_hours - 0.5:
            status = "warn"
            warn_c += 1
        else:
            status = "fail"
            fail_c += 1

        az_str = f"normal=({normal[0]:.2f},{normal[1]:.2f})" if normal is not None else "omnidirectional"
        msg = (
            f"Insolation {status.upper()} ({args.date}, lat={args.lat:.2f}, {az_str}): "
            f"continuous={cont_h:.2f}h (req {args.req_hours:.1f}h), total={total_h:.2f}h, window=[{window_str}]."
        )

        orig_doc = [round(float(origin[0] * inv_scale), 2), round(float(origin[1] * inv_scale), 2), round(float(origin[2] * inv_scale), 2)]
        label_pt = [
            round(float((origin[0] + (normal[0] * 0.6 if normal is not None else 0.0)) * inv_scale), 2),
            round(float((origin[1] + (normal[1] * 0.6 if normal is not None else 0.0)) * inv_scale), 2),
            round(float((origin[2] + 0.6) * inv_scale), 2),
        ]

        el.setdefault("annotations", []).append(
            {
                "filter": "bimmux-insolation",
                "domain": "insolation",
                "status": status,
                "metrics": {
                    "date": args.date,
                    "latitude_deg": args.lat,
                    "continuous_hours": cont_h,
                    "intermittent_hours": inter_h,
                    "total_sunlit_hours": total_h,
                    "required_hours": args.req_hours,
                    "sun_window": window_str,
                    "occluder_triangles": int(len(scene_mesh.faces)) if scene_mesh is not None else 0,
                },
                "message": msg,
                "color_rgb": STATUS_RGB[status],
                "visualization": {
                    "test_point": orig_doc,
                    "normal": [round(float(v), 4) for v in normal] if normal is not None else None,
                    "label_point": label_pt,
                    "label_text": f"SUN {cont_h:.2f}h ({status.upper()})",
                    "rays_lit": rays_lit_pts,
                    "rays_blocked": rays_blocked_pts,
                },
                "write_parameters": {
                    "Comments": f"SUN {status.upper()}: cont={cont_h:.2f}h (req {args.req_hours:.1f}h), tot={total_h:.2f}h [{args.date}]"
                },
            }
        )

    # Build global 3D sun-path arc hovering around the scene for Rhino & presentation plots
    sun_vis: dict[str, Any] = {}
    if rays:
        if scene_mesh is not None:
            bounds = scene_mesh.bounds
            center_m = (bounds[0] + bounds[1]) * 0.5
            center_m[2] = bounds[0][2]
            radius_m = max(12.0, float(np.linalg.norm(bounds[1][:2] - bounds[0][:2])) * 0.72)
        else:
            center_m = building_centroid.copy()
            radius_m = 15.0

        arc_pts = []
        hour_markers = []
        seen_hrs: set[int] = set()
        for hr, _alt, _az, vec in rays:
            pt_doc = (center_m + vec * radius_m) * inv_scale
            p_list = [round(float(pt_doc[0]), 2), round(float(pt_doc[1]), 2), round(float(pt_doc[2]), 2)]
            arc_pts.append(p_list)
            whole_hr = int(round(hr))
            if abs(hr - whole_hr) < (step_hr * 0.55) and whole_hr % 2 == 0 and whole_hr not in seen_hrs:
                seen_hrs.add(whole_hr)
                hour_markers.append({"hour": f"{whole_hr:02d}:00", "point": p_list})

        sun_vis = {
            "center": [round(float(v * inv_scale), 2) for v in center_m],
            "radius": round(float(radius_m * inv_scale), 2),
            "sun_arc_points": arc_pts,
            "sun_hour_markers": hour_markers,
        }

    diag_level = "error" if fail_c > 0 else ("warn" if warn_c > 0 else "info")
    doc.setdefault("diagnostics", []).append(
        {
            "filter": "bimmux-insolation",
            "level": diag_level,
            "code": "INSOLATION_SUMMARY",
            "message": (
                f"3D ray-cast insolation ({args.date}, lat={args.lat:.2f}, {len(targets)} targets, "
                f"{int(len(scene_mesh.faces)) if scene_mesh is not None else 0} occluder tris): "
                f"{ok_c} ok, {warn_c} warn, {fail_c} fail."
            ),
            "metrics": {
                "checked": len(targets),
                "ok": ok_c,
                "warn": warn_c,
                "fail": fail_c,
                "date": args.date,
                "latitude_deg": args.lat,
            },
            "visualization": sun_vis,
        }
    )

    print(
        f"[bimmux-insolation] {len(targets)} targets ({args.date}, lat={args.lat:.2f}, "
        f"{int(len(scene_mesh.faces)) if scene_mesh is not None else 0} tris): "
        f"ok={ok_c} warn={warn_c} fail={fail_c}",
        file=sys.stderr,
    )

    out_text = json.dumps(doc, ensure_ascii=False, indent=2 if args.out else None)
    if args.out:
        Path(args.out).write_text(out_text, encoding="utf-8")
    else:
        sys.stdout.reconfigure(encoding="utf-8")
        print(out_text)

    if args.fail_on == "fail" and fail_c > 0:
        return 2
    if args.fail_on == "warn" and (fail_c > 0 or warn_c > 0):
        return 2
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
