#!/usr/bin/env python3
"""bimmux-inspect: VLM-optimized 6-view Set-of-Mark (SoM) 3D inspection sheet + visual diff ('eyes' for AI agents).

Generates a single canonical 2x3 architectural inspection PNG + numbered SoM legend rail ([1]..[N] -> sync_key):
  [V1] Plan (Top XY)          [V2] South Elevation (XZ)     [V3] East Elevation (YZ)
  [V4] NE Isometric           [V5] SW Isometric             [V6] Focus / Diff / Defect Cut

Supports:
  --diff prev.ir.json  -> ghosted context, green=added, amber+arrow=moved, red dashed=deleted
  --manifest out.json  -> exact badge_id -> sync_key / bbox_mm / defects mapping for agents
  --passthrough        -> emit Scene/BIM IR verbatim to stdout inside UNIX pipes
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path
from typing import Any

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from _deps import require_modules

_mods = require_modules("bimmux-inspect", "inspect/requirements.txt", [("numpy", "numpy"), ("matplotlib", "matplotlib")])
np = _mods["numpy"]
matplotlib = _mods["matplotlib"]
matplotlib.use("Agg")
import matplotlib.gridspec as gridspec
import matplotlib.patches as mpatches
import matplotlib.pyplot as plt
from mpl_toolkits.mplot3d.art3d import Poly3DCollection

PAL = {
    "bg": "#FCFCFC",
    "panel": "#F6F6F6",
    "ink": "#1B1B1B",
    "muted": "#7A7A7A",
    "rule": "#E0E0E0",
    "grid": "#EBEBEB",
    "normal": "#3A3A3A",
    "ghost": "#BDBDBD",
    "added": "#2E9E66",
    "moved": "#E08E1B",
    "deleted": "#EA4335",
    "fail": "#EA4335",
    "warn": "#E08E1B",
    "slab": "#DCE4EC",
    "mass": "#D6D6D6",
}


def levels_map_m(elements: list[dict[str, Any]], scale: float) -> list[tuple[str, float]]:
    out: list[tuple[str, float]] = []
    seen: set[str] = set()
    for el in elements:
        if el.get("kind") == "level":
            name = str(el.get("name") or el.get("sync_key"))
            if name.lower() not in seen:
                seen.add(name.lower())
                out.append((name, float(el.get("elevation", 0.0)) * scale))
    out.sort(key=lambda x: x[1])
    return out


def curve_pts_m(curve: dict[str, Any], scale: float) -> list[np.ndarray]:
    ct = (curve.get("type") or "").lower()
    if ct == "line":
        return [np.array(curve["start"], dtype=float) * scale, np.array(curve["end"], dtype=float) * scale]
    if ct == "arc":
        return [
            np.array(curve["start"], dtype=float) * scale,
            np.array(curve["mid"], dtype=float) * scale,
            np.array(curve["end"], dtype=float) * scale,
        ]
    if ct == "nurbs":
        return [np.array(p, dtype=float) * scale for p in curve.get("control_points", [])]
    return []


def extract_primitives(doc: dict[str, Any]) -> tuple[list[dict[str, Any]], list[tuple[str, float]], list[dict[str, Any]]]:
    units = (doc.get("units") or "mm").lower()
    scale = 1.0 if units == "m" else 0.001
    elements = doc.get("elements") or []
    lvls = levels_map_m(elements, scale)
    lvl_lookup = {n.lower(): z for n, z in lvls}

    items: list[dict[str, Any]] = []
    defects: list[dict[str, Any]] = []

    for el in elements:
        kind = (el.get("kind") or "").lower()
        if kind in ("level", "grid"):
            continue

        sk = el.get("sync_key", "")
        el_defects: list[dict[str, Any]] = []
        for ann in el.get("annotations") or []:
            if ann.get("filter") == "bimmux-audit" or ann.get("domain") == "clash":
                vis = ann.get("visualization") or {}
                loc = vis.get("location")
                d_item = {
                    "sync_key": sk,
                    "code": ann.get("code") or vis.get("defect_code") or "DEFECT",
                    "status": ann.get("status", "warn"),
                    "location_m": np.array(loc, dtype=float) * scale if loc else None,
                    "message": ann.get("message", ""),
                }
                el_defects.append(d_item)
                defects.append(d_item)

        geom: dict[str, Any] = {"kind": kind, "sync_key": sk, "name": el.get("name") or sk, "defects": el_defects}

        if kind == "wall":
            pts = curve_pts_m(el.get("curve") or {}, scale)
            if len(pts) < 2:
                continue
            p0, p1 = pts[0], pts[-1]
            z0 = float(p0[2])
            if abs(z0) < 1e-6 and str(el.get("level", "")).lower() in lvl_lookup:
                z0 = lvl_lookup[str(el["level"]).lower()]
            z0 += float(el.get("base_offset", 0.0)) * scale
            tk = str(el.get("top_level") or "").lower()
            if tk in lvl_lookup and el.get("height") is None:
                z1 = lvl_lookup[tk] + float(el.get("top_offset", 0.0)) * scale
            else:
                z1 = z0 + float(el.get("height", 3600.0 if units == "mm" else 3.6)) * scale
            geom.update({"p0": np.array([p0[0], p0[1], z0]), "p1": np.array([p1[0], p1[1], z0]), "z0": z0, "z1": z1})
            geom["anchor"] = np.array([(p0[0] + p1[0]) * 0.5, (p0[1] + p1[1]) * 0.5, (z0 + z1) * 0.5])
            geom["bbox_m"] = (
                np.array([min(p0[0], p1[0]), min(p0[1], p1[1]), z0]),
                np.array([max(p0[0], p1[0]), max(p0[1], p1[1]), z1]),
            )

        elif kind in ("floor", "roof", "ceiling"):
            loop_pts = []
            for seg in el.get("boundary") or []:
                cpts = curve_pts_m(seg, scale)
                loop_pts.extend(cpts[:-1])
            if len(loop_pts) < 3:
                continue
            arr = np.vstack(loop_pts)
            z_lvl = lvl_lookup.get(str(el.get("level", "")).lower(), float(arr[0, 2])) + float(el.get("offset", 0.0)) * scale
            arr[:, 2] = z_lvl
            openings_arr = []
            for op in el.get("openings") or []:
                opts = []
                for seg in op:
                    cpts = curve_pts_m(seg, scale)
                    opts.extend(cpts[:-1])
                if len(opts) >= 3:
                    oa = np.vstack(opts)
                    oa[:, 2] = z_lvl
                    openings_arr.append(oa)
            geom.update({"poly": arr, "openings": openings_arr, "z0": z_lvl - 0.25, "z1": z_lvl})
            geom["anchor"] = np.array([arr[:, 0].mean(), arr[:, 1].mean(), z_lvl])
            geom["bbox_m"] = (np.array([arr[:, 0].min(), arr[:, 1].min(), z_lvl - 0.25]), np.array([arr[:, 0].max(), arr[:, 1].max(), z_lvl]))

        elif kind == "column":
            p0 = np.array(el["base_point"], dtype=float) * scale
            tk = str(el.get("top_level") or "").lower()
            z1 = lvl_lookup[tk] if tk in lvl_lookup else (p0[2] + float(el.get("height", 3600.0 if units == "mm" else 3.6)) * scale)
            p1 = np.array([p0[0], p0[1], z1], dtype=float)
            geom.update({"p0": p0, "p1": p1, "z0": p0[2], "z1": z1})
            geom["anchor"] = (p0 + p1) * 0.5
            geom["bbox_m"] = (np.array([p0[0] - 0.2, p0[1] - 0.2, p0[2]]), np.array([p0[0] + 0.2, p0[1] + 0.2, z1]))

        elif kind == "beam":
            pts = curve_pts_m(el.get("curve") or {}, scale)
            if len(pts) < 2:
                continue
            p0, p1 = pts[0], pts[-1]
            geom.update({"p0": p0, "p1": p1, "z0": min(p0[2], p1[2]) - 0.3, "z1": max(p0[2], p1[2])})
            geom["anchor"] = (p0 + p1) * 0.5
            geom["bbox_m"] = (np.minimum(p0, p1) - np.array([0.1, 0.1, 0.3]), np.maximum(p0, p1) + np.array([0.1, 0.1, 0.05]))

        elif kind == "direct_shape":
            m = el.get("mesh") or (el.get("geometry_ref") or {}).get("fallback_mesh")
            if not m or not m.get("vertices"):
                continue
            v = np.array(m["vertices"], dtype=float) * scale
            geom.update({"verts": v, "faces": m.get("faces") or [], "z0": float(v[:, 2].min()), "z1": float(v[:, 2].max())})
            geom["anchor"] = v.mean(axis=0)
            geom["bbox_m"] = (v.min(axis=0), v.max(axis=0))

        else:
            continue

        items.append(geom)

    return items, lvls, defects


def draw_badge(
    ax: Any,
    x: float,
    y: float,
    badge_id: int,
    color: str,
    z: float | None = None,
    is_3d: bool = False,
    defect_halo: str | None = None,
) -> None:
    if is_3d and z is not None:
        ax.text(
            x, y, z, str(badge_id),
            fontsize=6.5, fontweight="bold", color="#FFFFFF", ha="center", va="center",
            bbox=dict(
                boxstyle="circle,pad=0.18",
                facecolor=color,
                edgecolor=defect_halo if defect_halo else "#FFFFFF",
                linewidth=1.4 if defect_halo else 0.6,
            ),
            zorder=20,
        )
    else:
        if defect_halo:
            ax.scatter(
                [x], [y],
                facecolors="none",
                edgecolors=defect_halo,
                s=270,
                linewidths=1.5,
                linestyle="--",
                zorder=19,
            )
        ax.text(
            x, y, str(badge_id),
            fontsize=6.4, fontweight="bold", color="#FFFFFF", ha="center", va="center",
            bbox=dict(boxstyle="circle,pad=0.19", facecolor=color, edgecolor="#FFFFFF", linewidth=0.7),
            zorder=21,
        )


def resolve_badge_collisions(
    positions: list[tuple[float, float]],
    min_sep: float,
) -> list[tuple[float, float]]:
    """Deterministic 2D repulsion so numbered Set-of-Mark badges never hide each other."""
    if len(positions) <= 1:
        return list(positions)
    orig = [np.array(p, dtype=float) for p in positions]
    pts = [np.array(p, dtype=float) for p in positions]
    n = len(pts)
    for _ in range(45):
        disp = [np.zeros(2) for _ in range(n)]
        for i in range(n):
            for j in range(i + 1, n):
                diff = pts[i] - pts[j]
                d = float(np.linalg.norm(diff))
                if d < min_sep:
                    if d < 1e-4:
                        ang = (i * 1.7 + j * 0.9) % (2.0 * np.pi)
                        u = np.array([np.cos(ang), np.sin(ang)])
                    else:
                        u = diff / d
                    push = 0.52 * (min_sep - d)
                    disp[i] += u * push
                    disp[j] -= u * push
        for i in range(n):
            # Mild tether back to original anchor
            pts[i] = pts[i] + disp[i] + 0.06 * (orig[i] - pts[i])
    return [(float(p[0]), float(p[1])) for p in pts]


def draw_ortho(
    ax: Any,
    items: list[dict[str, Any]],
    deleted_items: list[dict[str, Any]],
    lvls: list[tuple[str, float]],
    defects: list[dict[str, Any]],
    mode: str,  # "xy", "xz", "yz"
    title: str,
    origin: np.ndarray,
    bounds_override: tuple[tuple[float, float], tuple[float, float]] | None = None,
) -> None:
    ax.set_facecolor(PAL["panel"])
    ax.set_title(title, loc="left", fontsize=8.5, fontweight="bold", color=PAL["ink"], pad=6)

    def proj(pt: np.ndarray) -> tuple[float, float]:
        p = pt - origin
        if mode == "xy":
            return float(p[0]), float(p[1])
        if mode == "xz":
            return float(p[0]), float(p[2])
        return float(p[1]), float(p[2])

    # Horizontal level datum lines on elevations
    if mode in ("xz", "yz"):
        for lname, lz in lvls:
            ax.axhline(lz, color="#9AA5B1", linestyle="--", linewidth=0.8, alpha=0.8, zorder=1)
            ax.text(
                0.015,
                lz + 0.09,
                f"{lname} ({lz:.1f}m)",
                transform=ax.get_yaxis_transform(),
                fontsize=6.3,
                color=PAL["muted"],
                va="bottom",
                bbox=dict(boxstyle="square,pad=0.10", facecolor=PAL["panel"], edgecolor="none", alpha=0.82),
                zorder=12,
            )

    # Deleted items (red dashed ghost)
    for it in deleted_items:
        bmin, bmax = it["bbox_m"]
        x0, y0 = proj(bmin)
        x1, y1 = proj(bmax)
        rect = mpatches.Rectangle((min(x0, x1), min(y0, y1)), max(abs(x1 - x0), 0.28), max(abs(y1 - y0), 0.28), fill=False, edgecolor=PAL["deleted"], linestyle="--", linewidth=1.3, zorder=4)
        ax.add_patch(rect)

    # Current items (geometry pass first, badges collected for collision-free placement)
    badge_specs: list[dict[str, Any]] = []
    all_xy: list[tuple[float, float]] = []

    for it in items:
        col = it["color"]
        alpha = 0.35 if it["diff_state"] == "unchanged" and it.get("has_diff_context") else 0.88
        kind = it["kind"]
        bmin, bmax = it["bbox_m"]
        all_xy.append(proj(bmin))
        all_xy.append(proj(bmax))

        # Ghost previous position + displacement arrow if moved
        if it.get("prev_anchor") is not None:
            px, py = proj(it["prev_anchor"])
            cx, cy = proj(it["anchor"])
            if np.hypot(cx - px, cy - py) > 0.08:
                ax.scatter([px], [py], color=PAL["ghost"], s=18, zorder=3)
                ax.annotate("", xy=(cx, cy), xytext=(px, py), arrowprops=dict(arrowstyle="->", color=PAL["moved"], lw=1.4), zorder=14)

        if kind == "wall":
            if mode == "xy":
                x0, y0 = proj(it["p0"])
                x1, y1 = proj(it["p1"])
                ax.plot([x0, x1], [y0, y1], color=col, linewidth=2.8, alpha=alpha, zorder=6)
            else:
                x0, y0 = proj(np.array([it["p0"][0], it["p0"][1], it["z0"]]))
                x1, y1 = proj(np.array([it["p1"][0], it["p1"][1], it["z1"]]))
                rect = mpatches.Rectangle((min(x0, x1), min(y0, y1)), max(abs(x1 - x0), 0.16), max(abs(y1 - y0), 0.16), facecolor=col, edgecolor=col, alpha=0.22 * alpha + 0.08, linewidth=1.2, zorder=5)
                ax.add_patch(rect)

        elif kind in ("floor", "roof", "ceiling"):
            if mode == "xy":
                poly_xy = np.array([proj(p) for p in it["poly"]])
                patch = mpatches.Polygon(poly_xy, closed=True, facecolor=PAL["slab"], edgecolor=col, alpha=0.42, linewidth=1.2, zorder=2)
                ax.add_patch(patch)
                for op in it.get("openings") or []:
                    op_xy = np.array([proj(p) for p in op])
                    op_patch = mpatches.Polygon(op_xy, closed=True, facecolor=PAL["panel"], edgecolor=col, linestyle="--", linewidth=1.0, zorder=3)
                    ax.add_patch(op_patch)
            else:
                x0, y0 = proj(bmin)
                x1, y1 = proj(bmax)
                rect = mpatches.Rectangle((min(x0, x1), min(y0, y1)), max(abs(x1 - x0), 0.2), max(abs(y1 - y0), 0.22), facecolor=PAL["slab"], edgecolor=col, alpha=0.78, linewidth=1.1, zorder=4)
                ax.add_patch(rect)

        elif kind == "column":
            if mode == "xy":
                x, y = proj(it["p0"])
                ax.scatter([x], [y], color=col, marker="s", s=44, edgecolor="#FFFFFF", linewidth=0.6, alpha=alpha, zorder=9)
            else:
                x0, y0 = proj(it["p0"])
                x1, y1 = proj(it["p1"])
                ax.plot([x0, x1], [y0, y1], color=col, linewidth=3.0, alpha=alpha, zorder=8)

        elif kind == "beam":
            x0, y0 = proj(it["p0"])
            x1, y1 = proj(it["p1"])
            ax.plot([x0, x1], [y0, y1], color=col, linewidth=2.6, alpha=alpha, zorder=9)

        elif kind == "direct_shape":
            x0, y0 = proj(bmin)
            x1, y1 = proj(bmax)
            rect = mpatches.Rectangle((min(x0, x1), min(y0, y1)), max(abs(x1 - x0), 0.2), max(abs(y1 - y0), 0.2), facecolor=PAL["mass"], edgecolor=col, hatch="///", alpha=0.4, linewidth=1.0, zorder=3)
            ax.add_patch(rect)

        # Anchor placement: keep slab badges in upper-left corner on XY plans so center stays uncluttered
        if kind in ("floor", "roof", "ceiling") and mode == "xy":
            anchor_pt = np.array([bmin[0] + 1.1, bmax[1] - 0.9, it["anchor"][2]])
        else:
            anchor_pt = it["anchor"]
        bx, by = proj(anchor_pt)

        # Skip badges outside explicit zoom window (V6)
        if bounds_override is not None:
            (xl0, xl1), (yl0, yl1) = bounds_override
            if not (xl0 <= bx <= xl1 and yl0 <= by <= yl1):
                continue

        has_fail = any(d["status"] == "fail" for d in it["defects"])
        has_warn = any(d["status"] == "warn" for d in it["defects"])
        halo = PAL["fail"] if has_fail else (PAL["warn"] if has_warn else None)
        badge_specs.append({"orig": (bx, by), "id": it["badge_id"], "color": col, "halo": halo})

    # Compute visual span and de-overlap badges
    if bounds_override:
        span = max(bounds_override[0][1] - bounds_override[0][0], bounds_override[1][1] - bounds_override[1][0])
    elif all_xy:
        arr2 = np.array(all_xy)
        span = max(float(arr2[:, 0].max() - arr2[:, 0].min()), float(arr2[:, 1].max() - arr2[:, 1].min()), 4.0)
    else:
        span = 10.0

    min_sep = max(span * 0.085, 0.72)
    resolved = resolve_badge_collisions([b["orig"] for b in badge_specs], min_sep=min_sep)

    # Draw defect target crosshairs ONLY when offset from a badge center (otherwise halo ring wraps badge cleanly!)
    for d in defects:
        if d.get("location_m") is not None:
            dx, dy = proj(d["location_m"])
            if bounds_override is not None:
                (xl0, xl1), (yl0, yl1) = bounds_override
                if not (xl0 <= dx <= xl1 and yl0 <= dy <= yl1):
                    continue
            near_badge = any(np.hypot(dx - rx, dy - ry) < min_sep * 0.55 for (rx, ry) in resolved)
            if not near_badge:
                dc = PAL["fail"] if d["status"] == "fail" else PAL["warn"]
                ax.scatter([dx], [dy], facecolors="none", edgecolors=dc, s=165, linewidths=1.6, linestyle="--", zorder=18)
                ax.scatter([dx], [dy], color=dc, marker="x", s=34, linewidths=1.5, zorder=19)

    for spec, (rx, ry) in zip(badge_specs, resolved):
        ox, oy = spec["orig"]
        if np.hypot(rx - ox, ry - oy) > 0.18:
            ax.plot([ox, rx], [oy, ry], color=spec["color"], linewidth=0.75, alpha=0.65, zorder=17)
            ax.scatter([ox], [oy], color=spec["color"], s=10, zorder=18)
        draw_badge(ax, rx, ry, spec["id"], spec["color"], defect_halo=spec["halo"])

    if bounds_override:
        ax.set_xlim(*bounds_override[0])
        ax.set_ylim(*bounds_override[1])
    else:
        ax.margins(x=0.22 if mode in ("xz", "yz") else 0.18, y=0.20)
    ax.set_aspect("equal", adjustable="datalim")
    ax.grid(True, color=PAL["grid"], linewidth=0.5)
    labels = {"xy": ("X East (m)", "Y North (m)"), "xz": ("X East (m)", "Z Elev (m)"), "yz": ("Y North (m)", "Z Elev (m)")}[mode]
    ax.set_xlabel(labels[0], fontsize=6.8, color=PAL["muted"])
    ax.set_ylabel(labels[1], fontsize=6.8, color=PAL["muted"])
    ax.tick_params(labelsize=6.5, colors=PAL["muted"])
    for sp in ax.spines.values():
        sp.set_edgecolor(PAL["rule"])


def draw_iso(
    ax: Any,
    items: list[dict[str, Any]],
    defects: list[dict[str, Any]],
    origin: np.ndarray,
    azim: float,
    elev: float,
    title: str,
) -> None:
    ax.set_facecolor(PAL["panel"])
    ax.set_title(title, loc="left", fontsize=8.5, fontweight="bold", color=PAL["ink"], pad=6)

    all_pts: list[np.ndarray] = []
    for it in items:
        col = it["color"]
        kind = it["kind"]
        bmin, bmax = it["bbox_m"]
        all_pts.extend([bmin - origin, bmax - origin])

        if kind == "wall":
            p0, p1 = it["p0"] - origin, it["p1"] - origin
            z0, z1 = it["z0"], it["z1"]
            quad = [[p0[0], p0[1], z0], [p1[0], p1[1], z0], [p1[0], p1[1], z1], [p0[0], p0[1], z1]]
            ax.add_collection3d(Poly3DCollection([quad], facecolor=col, edgecolor=PAL["ink"], alpha=0.18, linewidth=0.8))
        elif kind in ("floor", "roof", "ceiling"):
            pts = it["poly"] - origin
            ax.add_collection3d(Poly3DCollection([pts.tolist()], facecolor=PAL["slab"], edgecolor=col, alpha=0.30, linewidth=0.8))
        elif kind in ("column", "beam"):
            p0, p1 = it["p0"] - origin, it["p1"] - origin
            ax.plot([p0[0], p1[0]], [p0[1], p1[1]], [p0[2], p1[2]], color=col, linewidth=2.8)
        elif kind == "direct_shape":
            v = it["verts"] - origin
            polys = [[v[int(i)] for i in f] for f in it["faces"]]
            if polys:
                ax.add_collection3d(Poly3DCollection(polys, facecolor=PAL["mass"], edgecolor=col, alpha=0.30, linewidth=0.7))

        ap = it["anchor"] - origin
        has_fail = any(d["status"] == "fail" for d in it["defects"])
        has_warn = any(d["status"] == "warn" for d in it["defects"])
        halo = PAL["fail"] if has_fail else (PAL["warn"] if has_warn else None)
        draw_badge(ax, ap[0], ap[1], it["badge_id"], col, z=ap[2], is_3d=True, defect_halo=halo)

    for d in defects:
        if d.get("location_m") is not None:
            dp = d["location_m"] - origin
            dc = PAL["fail"] if d["status"] == "fail" else PAL["warn"]
            ax.scatter([dp[0]], [dp[1]], [dp[2]], color=dc, marker="x", s=45, linewidths=1.6, zorder=25)

    if all_pts:
        arr = np.vstack(all_pts)
        mins, maxs = arr.min(axis=0), arr.max(axis=0)
        ctr = (mins + maxs) * 0.5
        span = max(float((maxs - mins).max()) * 0.65, 4.0)
        ax.set_xlim(ctr[0] - span, ctr[0] + span)
        ax.set_ylim(ctr[1] - span, ctr[1] + span)
        ax.set_zlim(min(0.0, mins[2] - 0.5), max(maxs[2] * 1.15, span * 0.9))

    ax.view_init(elev=elev, azim=azim)
    ax.tick_params(labelsize=6.0, colors=PAL["muted"])
    for axis in (ax.xaxis, ax.yaxis, ax.zaxis):
        axis.pane.fill = False
        axis.pane.set_edgecolor(PAL["rule"])
        axis._axinfo["grid"]["color"] = PAL["grid"]
        axis._axinfo["grid"]["linewidth"] = 0.4


def draw_som_legend(ax: Any, items: list[dict[str, Any]], deleted_items: list[dict[str, Any]], defects: list[dict[str, Any]]) -> None:
    ax.set_facecolor(PAL["panel"])
    ax.axis("off")
    ax.set_title("SET-OF-MARK INDEX ([N] → sync_key)", loc="left", fontsize=8.5, fontweight="bold", color=PAL["ink"], pad=6)

    y = 0.955
    step = min(0.056, 0.86 / max(1, len(items) + len(deleted_items) + 2))
    for it in items:
        bid = it["badge_id"]
        col = it["color"]
        z0, z1 = it.get("z0", 0.0), it.get("z1", 0.0)
        tags: list[str] = []
        if it["diff_state"] != "unchanged":
            tags.append(it["diff_state"].upper())
        for d in it["defects"]:
            tags.append(d["code"])
        tag_str = " · ".join(tags) if tags else "OK"

        ax.text(0.035, y, f"{bid}", fontsize=6.5, fontweight="bold", color="#FFFFFF", ha="center", va="center", bbox=dict(boxstyle="circle,pad=0.18", facecolor=col, edgecolor="none"), transform=ax.transAxes)
        ax.text(0.10, y, f"{it['sync_key'][:25]}", fontsize=6.8, fontweight="bold", color=PAL["ink"], va="center", family="monospace", transform=ax.transAxes)
        ax.text(0.10, y - step * 0.40, f"{it['kind']}  z={z0:.1f}..{z1:.1f}m  [{tag_str[:25]}]", fontsize=5.9, color=col if tags else PAL["muted"], va="center", family="monospace", transform=ax.transAxes)
        y -= step * 1.02
        if y < 0.09:
            break

    for dit in deleted_items:
        if y < 0.07:
            break
        ax.text(0.035, y, "-", fontsize=7, fontweight="bold", color="#FFFFFF", ha="center", va="center", bbox=dict(boxstyle="circle,pad=0.18", facecolor=PAL["deleted"], edgecolor="none"), transform=ax.transAxes)
        ax.text(0.10, y, f"{dit['sync_key'][:25]} [DELETED]", fontsize=6.6, color=PAL["deleted"], va="center", family="monospace", transform=ax.transAxes)
        y -= step * 0.85

    # Color-coded compact legend key at bottom of rail
    ax.plot([0.02, 0.98], [0.062, 0.062], color=PAL["rule"], linewidth=0.8, transform=ax.transAxes)
    keys = [
        (0.02, "●", PAL["normal"], "OK"),
        (0.18, "●", PAL["added"], "NEW"),
        (0.36, "●", PAL["moved"], "MOVED/WARN"),
        (0.66, "●", PAL["fail"], "FAIL/DEL"),
        (0.88, "X", PAL["fail"], "Defect"),
    ]
    for kx, sym, kcol, lbl in keys:
        ax.text(kx, 0.030, sym, fontsize=7.0, color=kcol, fontweight="bold", va="center", transform=ax.transAxes)
        ax.text(kx + 0.032, 0.030, lbl, fontsize=5.8, color=PAL["muted"], family="monospace", va="center", transform=ax.transAxes)


def main() -> int:
    parser = argparse.ArgumentParser(
        prog="bimmux-inspect",
        description="Generate VLM-optimized 6-view Set-of-Mark 3D inspection PNG & manifest from Scene/BIM IR v0.1.",
    )
    parser.add_argument("input", nargs="?", default="-", help="Input Scene/BIM IR JSON file or '-' for stdin")
    parser.add_argument("--out", "-o", required=True, help="Output 6-view Set-of-Mark inspection PNG path")
    parser.add_argument("--diff", help="Optional previous IR JSON file for visual Before/After diff overlay")
    parser.add_argument("--manifest", help="Optional JSON manifest mapping [1]..[N] -> sync_key, bbox_mm, defects")
    parser.add_argument("--dpi", type=int, default=180, help="Output PNG DPI (default: 180)")
    parser.add_argument("--title", help="Custom sheet header title")
    parser.add_argument("--passthrough", action="store_true", help="Emit input Scene/BIM IR verbatim to stdout")
    args = parser.parse_args()

    if args.input and args.input != "-":
        raw = Path(args.input).read_text(encoding="utf-8")
    else:
        sys.stdin.reconfigure(encoding="utf-8")
        raw = sys.stdin.read()

    doc = json.loads(raw)
    items, lvls, defects = extract_primitives(doc)

    # Optional visual diff against --diff prev.ir.json
    deleted_items: list[dict[str, Any]] = []
    has_diff = args.diff is not None
    prev_by_key: dict[str, dict[str, Any]] = {}
    if args.diff:
        prev_doc = json.loads(Path(args.diff).read_text(encoding="utf-8"))
        prev_items, _, _ = extract_primitives(prev_doc)
        prev_by_key = {p["sync_key"]: p for p in prev_items}
        cur_keys = {it["sync_key"] for it in items}
        deleted_items = [p for k, p in prev_by_key.items() if k not in cur_keys]

    # Assign deterministic [1]..[N] Set-of-Mark IDs & status colors
    for idx, it in enumerate(items, start=1):
        it["badge_id"] = idx
        it["has_diff_context"] = has_diff
        sk = it["sync_key"]
        if has_diff:
            if sk not in prev_by_key:
                it["diff_state"] = "new"
            else:
                p = prev_by_key[sk]
                shift = float(np.linalg.norm(it["anchor"] - p["anchor"]))
                size_shift = float(np.linalg.norm((it["bbox_m"][1] - it["bbox_m"][0]) - (p["bbox_m"][1] - p["bbox_m"][0])))
                if shift > 0.005 or size_shift > 0.005:
                    it["diff_state"] = "moved"
                    it["prev_anchor"] = p["anchor"]
                else:
                    it["diff_state"] = "unchanged"
        else:
            it["diff_state"] = "unchanged"

        has_fail = any(d["status"] == "fail" for d in it["defects"])
        has_warn = any(d["status"] == "warn" for d in it["defects"])
        if has_fail:
            it["color"] = PAL["fail"]
        elif has_warn:
            it["color"] = PAL["warn"]
        elif it["diff_state"] == "new":
            it["color"] = PAL["added"]
        elif it["diff_state"] == "moved":
            it["color"] = PAL["moved"]
        else:
            it["color"] = PAL["normal"]

    # Local origin for crisp meter axes
    all_b = [it["bbox_m"][0] for it in items] + [it["bbox_m"][1] for it in items]
    if all_b:
        arr = np.vstack(all_b)
        origin = np.array([arr[:, 0].min(), arr[:, 1].min(), 0.0])
    else:
        origin = np.zeros(3)

    # Render 18x10.5 sheet: 2x3 views on left (76%) + SoM Index Rail on right (24%)
    plt.rcParams["font.sans-serif"] = ["Segoe UI", "DejaVu Sans", "Arial"]
    plt.rcParams["font.monospace"] = ["Cascadia Mono", "Consolas", "DejaVu Sans Mono"]
    fig = plt.figure(figsize=(18, 10.5), facecolor=PAL["bg"])
    gs = gridspec.GridSpec(2, 4, figure=fig, width_ratios=[1.0, 1.0, 1.0, 0.92], left=0.04, right=0.985, top=0.89, bottom=0.06, wspace=0.22, hspace=0.30)

    src_label = args.title or (doc.get("source") or {}).get("id") or "bimmux scene"
    fail_cnt = sum(1 for d in defects if d["status"] == "fail")
    warn_cnt = sum(1 for d in defects if d["status"] == "warn")
    fig.text(0.04, 0.952, f"{{arch++}}  /  bimmux-inspect (6-view Set-of-Mark)", fontsize=11.5, fontweight="bold", color=PAL["ink"])
    fig.text(0.04, 0.926, f"Source: {src_label}   ·   Elements: {len(items)}   ·   Diff mode: {'ON' if has_diff else 'OFF'}", fontsize=8.0, color=PAL["muted"])
    fig.text(0.985, 0.940, f"AUDIT: {fail_cnt} FAIL / {warn_cnt} WARN   |   DELETED: {len(deleted_items)}", fontsize=8.5, fontweight="bold", color=PAL["fail"] if fail_cnt else (PAL["warn"] if warn_cnt else PAL["added"]), ha="right", family="monospace")
    fig.add_artist(plt.Line2D([0.04, 0.985], [0.912, 0.912], color=PAL["rule"], linewidth=0.9))

    ax_v1 = fig.add_subplot(gs[0, 0])
    ax_v2 = fig.add_subplot(gs[0, 1])
    ax_v3 = fig.add_subplot(gs[0, 2])
    ax_v4 = fig.add_subplot(gs[1, 0], projection="3d")
    ax_v5 = fig.add_subplot(gs[1, 1], projection="3d")
    ax_v6 = fig.add_subplot(gs[1, 2])
    ax_leg = fig.add_subplot(gs[:, 3])

    draw_ortho(ax_v1, items, deleted_items, lvls, defects, "xy", "V1 · PLAN (TOP · XY)", origin)
    draw_ortho(ax_v2, items, deleted_items, lvls, defects, "xz", "V2 · SOUTH ELEVATION (XZ)", origin)
    draw_ortho(ax_v3, items, deleted_items, lvls, defects, "yz", "V3 · EAST ELEVATION (YZ)", origin)
    draw_iso(ax_v4, items, defects, origin, azim=-50, elev=26, title="V4 · SE ISOMETRIC")
    draw_iso(ax_v5, items, defects, origin, azim=130, elev=26, title="V5 · NW ISOMETRIC (BACK)")

    # V6: Focus view zoomed tightly onto defects / diff targets (or plan close-up)
    focus_pts = [d["location_m"] - origin for d in defects if d.get("location_m") is not None]
    if not focus_pts and has_diff:
        focus_pts = [it["anchor"] - origin for it in items if it["diff_state"] != "unchanged"]
    if focus_pts:
        fp = np.vstack(focus_pts)
        pad = 2.8
        bounds = (
            (float(fp[:, 0].min()) - pad, float(fp[:, 0].max()) + pad),
            (float(fp[:, 1].min()) - pad, float(fp[:, 1].max()) + pad),
        )
        v6_title = "V6 · DEFECT / DIFF FOCUS (XY ZOOM)"
        draw_ortho(ax_v6, items, deleted_items, lvls, defects, "xy", v6_title, origin, bounds_override=bounds)
        seen_labels: list[tuple[float, float]] = []
        for d in defects:
            if d.get("location_m") is not None:
                p = d["location_m"] - origin
                # Avoid stacking duplicate labels at the same corner (e.g. both walls reporting same corner gap)
                if any(np.hypot(p[0] - sx, p[1] - sy) < 0.75 for sx, sy in seen_labels):
                    continue
                seen_labels.append((float(p[0]), float(p[1])))
                dc = PAL["fail"] if d["status"] == "fail" else PAL["warn"]
                y_off = 1.05 if p[1] < (bounds[1][1] - 1.6) else -1.05
                ax_v6.text(
                    p[0], p[1] + y_off, d["code"],
                    fontsize=6.0, fontweight="bold", color=dc, ha="center",
                    bbox=dict(boxstyle="square,pad=0.16", facecolor=PAL["bg"], edgecolor=dc, linewidth=0.7),
                    zorder=25, clip_on=True,
                )
    else:
        draw_ortho(ax_v6, items, deleted_items, lvls, defects, "xy", "V6 · SECTION / PLAN DETAIL", origin)

    draw_som_legend(ax_leg, items, deleted_items, defects)

    out_path = Path(args.out)
    out_path.parent.mkdir(parents=True, exist_ok=True)
    fig.savefig(out_path, dpi=args.dpi, facecolor=PAL["bg"])
    plt.close(fig)

    if args.manifest:
        manifest = {
            "image": str(out_path.resolve()),
            "elements": [
                {
                    "badge_id": it["badge_id"],
                    "sync_key": it["sync_key"],
                    "kind": it["kind"],
                    "diff_state": it["diff_state"],
                    "bbox_mm": {
                        "min": [round(float(v) * 1000, 1) for v in it["bbox_m"][0]],
                        "max": [round(float(v) * 1000, 1) for v in it["bbox_m"][1]],
                    },
                    "defects": [{"code": d["code"], "status": d["status"], "message": d["message"]} for d in it["defects"]],
                }
                for it in items
            ],
            "deleted": [d["sync_key"] for d in deleted_items],
        }
        mp = Path(args.manifest)
        mp.parent.mkdir(parents=True, exist_ok=True)
        mp.write_text(json.dumps(manifest, ensure_ascii=False, indent=2), encoding="utf-8")

    print(f"[bimmux-inspect] wrote 6-view SoM sheet ({len(items)} marks, {len(defects)} defects) -> {out_path}", file=sys.stderr)

    if args.passthrough:
        sys.stdout.reconfigure(encoding="utf-8")
        print(raw.strip())
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
