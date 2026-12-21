#!/usr/bin/env python3
"""bimmux-report: Presentation-grade PNG (300 DPI), vector SVG, split-asset, and self-contained HTML
report generator from enriched Scene/BIM IR v0.1 in the minimalist {arch++} visual system.

Supports --passthrough so it can sit anywhere inside a UNIX pipeline:
  bimmux-rhino read concept.3dm | bimmux-struct | bimmux-insolation --eval-walls \
    | bimmux-report --png slide.png --svg slide.svg --html report.html --passthrough \
    | bimmux-rhino write analysis.3dm
"""

from __future__ import annotations

import argparse
import html
import io
import json
import math
import sys
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from _deps import require_modules

_mods = require_modules("bimmux-report", "report/requirements.txt", [("numpy", "numpy"), ("matplotlib", "matplotlib")])
np = _mods["numpy"]
matplotlib = _mods["matplotlib"]
matplotlib.use("Agg")
import matplotlib.gridspec as gridspec
import matplotlib.patches as mpatches
import matplotlib.pyplot as plt
from mpl_toolkits.mplot3d.art3d import Poly3DCollection

THEMES: dict[str, dict[str, str]] = {
    "light": {
        "bg": "#FCFCFC",
        "panel": "#F5F5F5",
        "ink": "#1C1C1C",
        "muted": "#7A7A7A",
        "rule": "#E2E2E2",
        "mass_fill": "#D8D8D8",
        "mass_edge": "#8A8A8A",
        "grid": "#EAEAEA",
        "ok": "#3DA372",
        "warn": "#DF8F1C",
        "fail": "#EA4335",
        "sun": "#E5A520",
        "blocked": "#C95A52",
    },
    "dark": {
        "bg": "#000000",
        "panel": "#0B0B0B",
        "ink": "#F2F2F2",
        "muted": "#888888",
        "rule": "#242424",
        "mass_fill": "#2A2A2A",
        "mass_edge": "#666666",
        "grid": "#181818",
        "ok": "#4CB782",
        "warn": "#F5A623",
        "fail": "#EA4335",
        "sun": "#F5B82E",
        "blocked": "#C95A52",
    },
}


def hex_from_status(status: str, pal: dict[str, str]) -> str:
    return pal.get(status.lower(), pal["muted"])


def get_ann(el: dict[str, Any], domain: str) -> dict[str, Any] | None:
    for a in el.get("annotations") or []:
        if a.get("domain") == domain:
            return a
    return None


def compute_levels_z(elements: list[dict[str, Any]], scale: float) -> dict[str, float]:
    out: dict[str, float] = {}
    for el in elements:
        if el.get("kind") == "level":
            z = float(el.get("elevation", 0.0)) * scale
            if el.get("name"):
                out[str(el["name"]).lower()] = z
            if el.get("sync_key"):
                out[str(el["sync_key"]).lower()] = z
    return out


def extract_scene_data(doc: dict[str, Any]) -> dict[str, Any]:
    units = (doc.get("units") or "mm").lower()
    scale = 1.0 if units == "m" else 0.001
    elements = doc.get("elements") or []
    levels_z = compute_levels_z(elements, scale)

    walls: list[dict[str, Any]] = []
    masses: list[dict[str, Any]] = []
    struct_items: list[dict[str, Any]] = []
    sun_items: list[dict[str, Any]] = []
    all_pts: list[np.ndarray] = []

    for el in elements:
        kind = (el.get("kind") or "").lower()
        name = str(el.get("name") or el.get("sync_key") or kind)
        st_ann = get_ann(el, "structural")
        sun_ann = get_ann(el, "insolation")

        if kind == "wall":
            c = el.get("curve") or {}
            if c.get("type") == "line":
                p0 = np.array(c["start"], dtype=float) * scale
                p1 = np.array(c["end"], dtype=float) * scale
                z0 = levels_z.get(str(el.get("level", "")).lower(), float(p0[2]))
                tk = str(el.get("top_level") or "").lower()
                z1 = levels_z[tk] if tk in levels_z else (z0 + float(el.get("height", 3600.0 if units == "mm" else 3.6)) * scale)
                p0[2], p1[2] = z0, z0
                walls.append({"el": el, "name": name, "p0": p0, "p1": p1, "z0": z0, "z1": z1, "sun": sun_ann})
                all_pts.extend([p0, p1, np.array([p0[0], p0[1], z1]), np.array([p1[0], p1[1], z1])])

        elif kind == "direct_shape":
            m = el.get("mesh") or (el.get("geometry_ref") or {}).get("fallback_mesh")
            if m and m.get("vertices") and m.get("faces"):
                verts = np.array(m["vertices"], dtype=float) * scale
                masses.append({"name": name, "verts": verts, "faces": m["faces"]})
                all_pts.extend(list(verts))

        elif kind in ("beam", "column"):
            if kind == "beam" and (el.get("curve") or {}).get("type") == "line":
                p0 = np.array(el["curve"]["start"], dtype=float) * scale
                p1 = np.array(el["curve"]["end"], dtype=float) * scale
            elif kind == "column":
                p0 = np.array(el["base_point"], dtype=float) * scale
                tk = str(el.get("top_level") or "").lower()
                z1 = levels_z[tk] if tk in levels_z else (p0[2] + float(el.get("height", 3600.0 if units == "mm" else 3.6)) * scale)
                p1 = np.array([p0[0], p0[1], z1], dtype=float)
            else:
                continue
            all_pts.extend([p0, p1])
            def_pts = None
            if st_ann and (st_ann.get("visualization") or {}).get("deformed_points"):
                def_pts = np.array(st_ann["visualization"]["deformed_points"], dtype=float) * scale
                all_pts.extend(list(def_pts))
            struct_items.append(
                {"el": el, "name": name, "kind": kind, "p0": p0, "p1": p1, "deformed": def_pts, "ann": st_ann}
            )

        if sun_ann:
            sun_items.append({"el": el, "name": name, "ann": sun_ann})

    # Extract sun path arc from diagnostics
    sun_arc = None
    sun_markers: list[dict[str, Any]] = []
    struct_diag = None
    sun_diag = None
    for d in doc.get("diagnostics") or []:
        if d.get("filter") == "bimmux-struct":
            struct_diag = d
        elif d.get("filter") == "bimmux-insolation":
            sun_diag = d
            svis = d.get("visualization") or {}
            if svis.get("sun_arc_points"):
                sun_arc = np.array(svis["sun_arc_points"], dtype=float) * scale
            for hm in svis.get("sun_hour_markers") or []:
                sun_markers.append({"hour": hm["hour"], "pt": np.array(hm["point"], dtype=float) * scale})

    # Shift coordinates to local origin (min_x, min_y, 0) in meters for clean architectural ticks
    if all_pts:
        arr = np.vstack(all_pts)
        origin_xy = np.array([arr[:, 0].min(), arr[:, 1].min(), 0.0])
    else:
        origin_xy = np.zeros(3)

    return {
        "units": units,
        "scale": scale,
        "origin_xy": origin_xy,
        "walls": walls,
        "masses": masses,
        "struct_items": struct_items,
        "sun_items": sun_items,
        "sun_arc": sun_arc,
        "sun_markers": sun_markers,
        "struct_diag": struct_diag,
        "sun_diag": sun_diag,
        "source": doc.get("source") or {},
    }


def draw_3d_iso(ax: Any, data: dict[str, Any], pal: dict[str, str], title: str = "01 · 3D ISOMETRIC — FEA DEFORMATION & INSOLATION") -> None:
    orig = data["origin_xy"]
    ax.set_facecolor(pal["panel"])
    ax.set_title(title, loc="left", fontsize=9.5, fontweight="bold", color=pal["ink"], pad=8)

    pts_bounds: list[np.ndarray] = []

    # Neighboring / DirectShape masses (translucent architectural blockout)
    for m in data["masses"]:
        v = m["verts"] - orig
        pts_bounds.append(v)
        polys = [[v[int(i)] for i in f] for f in m["faces"]]
        col = Poly3DCollection(polys, facecolor=pal["mass_fill"], edgecolor=pal["mass_edge"], alpha=0.42, linewidth=0.7)
        ax.add_collection3d(col)

    # Walls (colored by insolation status)
    for w in data["walls"]:
        p0, p1 = w["p0"] - orig, w["p1"] - orig
        z0, z1 = w["z0"], w["z1"]
        quad = [
            [p0[0], p0[1], z0],
            [p1[0], p1[1], z0],
            [p1[0], p1[1], z1],
            [p0[0], p0[1], z1],
        ]
        pts_bounds.append(np.array(quad))
        color = hex_from_status(w["sun"]["status"], pal) if w["sun"] else pal["muted"]
        poly = Poly3DCollection([quad], facecolor=color, edgecolor=pal["ink"], alpha=0.58, linewidth=0.9)
        ax.add_collection3d(poly)

    # Structural columns & beams (original dashed + deformed colored)
    for s in data["struct_items"]:
        p0, p1 = s["p0"] - orig, s["p1"] - orig
        pts_bounds.append(np.vstack([p0, p1]))
        status = s["ann"]["status"] if s["ann"] else "info"
        col = hex_from_status(status, pal)
        ax.plot([p0[0], p1[0]], [p0[1], p1[1]], [p0[2], p1[2]], color=pal["muted"], linestyle="--", linewidth=1.1, alpha=0.8)
        if s["deformed"] is not None:
            dp = s["deformed"] - orig
            pts_bounds.append(dp)
            ax.plot(dp[:, 0], dp[:, 1], dp[:, 2], color=col, linewidth=2.6)
            # Peak deflection marker
            if s["kind"] == "beam" and s["ann"]:
                m = s["ann"]["metrics"]
                tip = dp[-1] if m.get("is_cantilever") else dp[len(dp) // 2]
                ax.scatter([tip[0]], [tip[1]], [tip[2]], color=col, s=26, zorder=10)
        else:
            ax.plot([p0[0], p1[0]], [p0[1], p1[1]], [p0[2], p1[2]], color=col, linewidth=2.2)

    # 3D Solar Path Arc (scaled cleanly to sit gracefully above the model)
    if data["sun_arc"] is not None and len(data["sun_arc"]) >= 2:
        arc = data["sun_arc"] - orig
        ax.plot(arc[:, 0], arc[:, 1], arc[:, 2], color=pal["sun"], linewidth=1.4, linestyle="-", alpha=0.85)
        for hm in data["sun_markers"]:
            mp = hm["pt"] - orig
            ax.scatter([mp[0]], [mp[1]], [mp[2]], color=pal["sun"], s=14)
            ax.text(mp[0], mp[1], mp[2] + 1.35, hm["hour"], fontsize=6.5, color=pal["muted"], ha="center")

    # Equal aspect framing
    if pts_bounds:
        all_p = np.vstack(pts_bounds)
        mins = all_p.min(axis=0)
        maxs = all_p.max(axis=0)
        ctr = (mins + maxs) * 0.5
        span = max(float((maxs - mins).max()) * 0.62, 5.0)
        ax.set_xlim(ctr[0] - span, ctr[0] + span)
        ax.set_ylim(ctr[1] - span, ctr[1] + span)
        ax.set_zlim(0.0, max(maxs[2] * 1.15, span * 1.15))

    ax.view_init(elev=27, azim=-128)
    ax.set_xlabel("E (m)", fontsize=7, color=pal["muted"], labelpad=2)
    ax.set_ylabel("N (m)", fontsize=7, color=pal["muted"], labelpad=2)
    ax.set_zlabel("Z (m)", fontsize=7, color=pal["muted"], labelpad=2)
    ax.tick_params(labelsize=6.5, colors=pal["muted"])
    for axis in (ax.xaxis, ax.yaxis, ax.zaxis):
        axis.pane.fill = False
        axis.pane.set_edgecolor(pal["rule"])
        axis._axinfo["grid"]["color"] = pal["grid"]
        axis._axinfo["grid"]["linewidth"] = 0.4


def draw_2d_plan(ax: Any, data: dict[str, Any], pal: dict[str, str], title: str = "02 · PLAN — 3D INSOLATION RAYS & SHADOW OBSTRUCTIONS") -> None:
    orig = data["origin_xy"]
    scale = data["scale"]
    ax.set_facecolor(pal["panel"])
    ax.set_title(title, loc="left", fontsize=9.5, fontweight="bold", color=pal["ink"], pad=8)

    # Neighboring massing footprints (hatched)
    for m in data["masses"]:
        v = m["verts"] - orig
        x0, x1 = float(v[:, 0].min()), float(v[:, 0].max())
        y0, y1 = float(v[:, 1].min()), float(v[:, 1].max())
        z_max = float(v[:, 2].max())
        rect = mpatches.Rectangle(
            (x0, y0), x1 - x0, y1 - y0,
            facecolor=pal["mass_fill"], edgecolor=pal["mass_edge"], hatch="///", alpha=0.55, linewidth=1.0, zorder=2
        )
        ax.add_patch(rect)
        ax.text(
            (x0 + x1) * 0.5, y0 + (y1 - y0) * 0.82,
            f"{m['name']}\nH={z_max:.0f}m",
            ha="center", va="center", fontsize=6.4, color=pal["ink"], fontweight="bold",
            bbox=dict(boxstyle="square,pad=0.22", facecolor=pal["bg"], edgecolor=pal["rule"], alpha=0.92),
            zorder=8,
        )

    # Sun ray fans (drawn underneath walls)
    for item in data["sun_items"]:
        ann = item["ann"]
        vis = ann.get("visualization") or {}
        tp = vis.get("test_point")
        if not tp:
            continue
        tp_m = np.array(tp, dtype=float) * scale - orig
        for tip in vis.get("rays_lit") or []:
            t_m = np.array(tip, dtype=float) * scale - orig
            ax.plot([tp_m[0], t_m[0]], [tp_m[1], t_m[1]], color=pal["sun"], linewidth=0.95, alpha=0.65, zorder=3)
        for tip in vis.get("rays_blocked") or []:
            t_m = np.array(tip, dtype=float) * scale - orig
            ax.plot([tp_m[0], t_m[0]], [tp_m[1], t_m[1]], color=pal["blocked"], linewidth=0.85, linestyle=":", alpha=0.7, zorder=3)

    # Building walls + facade hour labels
    for w in data["walls"]:
        p0, p1 = w["p0"] - orig, w["p1"] - orig
        col = hex_from_status(w["sun"]["status"], pal) if w["sun"] else pal["ink"]
        ax.plot([p0[0], p1[0]], [p0[1], p1[1]], color=col, linewidth=3.4, solid_capstyle="butt", zorder=5)
        if w["sun"]:
            vis = w["sun"].get("visualization") or {}
            n = vis.get("normal") or [0.0, 0.0, 0.0]
            mid = (p0 + p1) * 0.5
            lx = mid[0] + n[0] * 1.45
            ly = mid[1] + n[1] * 1.45
            hrs = w["sun"]["metrics"]["continuous_hours"]
            ax.text(
                lx, ly, f"{hrs:.1f}h",
                ha="center", va="center", fontsize=7.5, fontweight="bold", color=col,
                bbox=dict(boxstyle="square,pad=0.18", facecolor=pal["bg"], edgecolor=col, linewidth=0.8),
                zorder=9,
            )

    # Structural frame lines in plan
    for s in data["struct_items"]:
        p0, p1 = s["p0"] - orig, s["p1"] - orig
        col = hex_from_status(s["ann"]["status"], pal) if s["ann"] else pal["muted"]
        if s["kind"] == "beam":
            ax.plot([p0[0], p1[0]], [p0[1], p1[1]], color=col, linewidth=2.2, zorder=6)
        elif s["kind"] == "column":
            ax.scatter([p0[0]], [p0[1]], color=col, marker="s", s=34, edgecolor=pal["ink"], linewidth=0.6, zorder=7)

    ax.set_aspect("equal", adjustable="datalim")
    ax.margins(0.16)
    ax.grid(True, color=pal["grid"], linewidth=0.5)
    ax.set_xlabel("East (m)", fontsize=7.5, color=pal["muted"])
    ax.set_ylabel("North (m)", fontsize=7.5, color=pal["muted"])
    ax.tick_params(labelsize=7, colors=pal["muted"])
    for sp in ax.spines.values():
        sp.set_edgecolor(pal["rule"])
    # Subtle North badge in top-right
    ax.text(0.97, 0.94, "N ↑", transform=ax.transAxes, ha="right", va="top", fontsize=8, fontweight="bold", color=pal["ink"])


def draw_struct_bars(ax: Any, data: dict[str, Any], pal: dict[str, str], title: str = "03 · STRUCTURAL FEA — UTILIZATION (OPENSEESPY)") -> None:
    ax.set_facecolor(pal["panel"])
    ax.set_title(title, loc="left", fontsize=9.5, fontweight="bold", color=pal["ink"], pad=8)

    items = [s for s in data["struct_items"] if s["ann"]]
    if not items:
        ax.text(0.5, 0.5, "No bimmux-struct annotations", ha="center", va="center", color=pal["muted"], fontsize=8.5)
        ax.set_xticks([])
        ax.set_yticks([])
        return

    items.sort(key=lambda s: s["ann"]["metrics"].get("utilization", 0.0))
    labels = [f"{s['name']} ({s['ann']['metrics'].get('section', '')})" for s in items]
    utils = [float(s["ann"]["metrics"].get("utilization", 0.0)) for s in items]
    colors = [hex_from_status(s["ann"]["status"], pal) for s in items]

    y = np.arange(len(items))
    bars = ax.barh(y, utils, color=colors, height=0.52, edgecolor="none")
    ax.axvline(1.0, color=pal["fail"], linestyle="--", linewidth=1.0, alpha=0.85)
    ax.set_ylim(-0.65, len(items) - 0.3)
    ax.text(1.05, -0.52, "limit 1.0", fontsize=6.8, color=pal["fail"], va="bottom", ha="left", fontweight="bold")

    xmax = max(max(utils) * 1.32, 1.35)
    ax.set_xlim(0, xmax)
    for bar, s, u in zip(bars, items, utils):
        m = s["ann"]["metrics"]
        ax.text(
            u + xmax * 0.02,
            bar.get_y() + bar.get_height() * 0.5,
            f"{u:.2f}  |  u={m.get('max_deflection_mm', 0):.1f}mm",
            va="center",
            ha="left",
            fontsize=7.2,
            color=pal["ink"],
            family="monospace",
        )

    ax.set_yticks(y)
    ax.set_yticklabels(labels, fontsize=7.5, color=pal["ink"])
    ax.tick_params(axis="x", labelsize=7, colors=pal["muted"])
    ax.grid(axis="x", color=pal["grid"], linewidth=0.5)
    for sp in ax.spines.values():
        sp.set_edgecolor(pal["rule"])


def draw_insolation_bars(ax: Any, data: dict[str, Any], pal: dict[str, str], title: str = "04 · INSOLATION — CONTINUOUS SUNLIGHT HOURS (SANPIN)") -> None:
    ax.set_facecolor(pal["panel"])
    ax.set_title(title, loc="left", fontsize=9.5, fontweight="bold", color=pal["ink"], pad=8)

    items = data["sun_items"]
    if not items:
        ax.text(0.5, 0.5, "No bimmux-insolation annotations", ha="center", va="center", color=pal["muted"], fontsize=8.5)
        ax.set_xticks([])
        ax.set_yticks([])
        return

    items = sorted(items, key=lambda x: x["ann"]["metrics"].get("continuous_hours", 0.0))
    labels = [x["name"] for x in items]
    hrs = [float(x["ann"]["metrics"].get("continuous_hours", 0.0)) for x in items]
    req = float(items[0]["ann"]["metrics"].get("required_hours", 2.0))
    colors = [hex_from_status(x["ann"]["status"], pal) for x in items]

    y = np.arange(len(items))
    bars = ax.barh(y, hrs, color=colors, height=0.52)
    ax.axvline(req, color=pal["sun"], linestyle="--", linewidth=1.1, alpha=0.9)
    ax.set_ylim(-0.65, len(items) - 0.3)
    ax.text(req + 0.14, -0.52, f"SanPiN {req:.1f}h", fontsize=6.8, color=pal["sun"], va="bottom", ha="left", fontweight="bold")

    xmax = max(max(hrs) * 1.28, req * 1.8)
    ax.set_xlim(0, xmax)
    for bar, x, h in zip(bars, items, hrs):
        win = x["ann"]["metrics"].get("sun_window", "")
        win_short = win.split(",")[0].strip() if win else ""
        ax.text(
            h + xmax * 0.02,
            bar.get_y() + bar.get_height() * 0.5,
            f"{h:.2f}h  [{win_short}]",
            va="center",
            ha="left",
            fontsize=7.2,
            color=pal["ink"],
            family="monospace",
        )

    ax.set_yticks(y)
    ax.set_yticklabels(labels, fontsize=7.5, color=pal["ink"])
    ax.tick_params(axis="x", labelsize=7, colors=pal["muted"])
    ax.grid(axis="x", color=pal["grid"], linewidth=0.5)
    for sp in ax.spines.values():
        sp.set_edgecolor(pal["rule"])


def draw_summary_table(ax: Any, data: dict[str, Any], pal: dict[str, str]) -> None:
    ax.set_facecolor(pal["panel"])
    ax.axis("off")
    ax.set_title("05 · ENGINEERING LEDGER", loc="left", fontsize=9.5, fontweight="bold", color=pal["ink"], pad=6)

    rows: list[tuple[str, str, str, str]] = []
    for s in data["struct_items"]:
        if s["ann"]:
            m = s["ann"]["metrics"]
            rows.append((s["name"][:22], "STRUCT", f"u={m['max_deflection_mm']:.1f}mm | K={m['utilization']:.2f}", s["ann"]["status"].upper()))
    for x in data["sun_items"]:
        m = x["ann"]["metrics"]
        rows.append((x["name"][:22], "SUN", f"cont={m['continuous_hours']:.2f}h / {m['required_hours']:.1f}h", x["ann"]["status"].upper()))

    rows = rows[:10]
    y = 0.88
    ax.text(0.01, y, f"{'ELEMENT':<22} {'DOMAIN':<8} {'METRIC'}", fontsize=7.2, fontweight="bold", color=pal["muted"], family="monospace", transform=ax.transAxes)
    ax.text(0.88, y, "STATUS", fontsize=7.2, fontweight="bold", color=pal["muted"], family="monospace", transform=ax.transAxes)
    ax.plot([0.0, 1.0], [y - 0.045, y - 0.045], color=pal["rule"], linewidth=0.8, transform=ax.transAxes)
    y -= 0.115

    for name, dom, metric, st in rows:
        col = hex_from_status(st, pal)
        ax.text(0.01, y, f"{name:<22} {dom:<8} {metric:<24}", fontsize=7.2, color=pal["ink"], family="monospace", transform=ax.transAxes)
        ax.text(0.88, y, st, fontsize=7.2, fontweight="bold", color=col, family="monospace", transform=ax.transAxes)
        y -= 0.095


def render_board(data: dict[str, Any], theme: str, title: str | None) -> plt.Figure:
    pal = THEMES[theme]
    plt.rcParams["font.sans-serif"] = ["Segoe UI", "DejaVu Sans", "Arial"]
    plt.rcParams["font.monospace"] = ["Cascadia Mono", "Consolas", "DejaVu Sans Mono"]

    fig = plt.figure(figsize=(16, 9), facecolor=pal["bg"])
    gs = gridspec.GridSpec(3, 2, figure=fig, width_ratios=[1.22, 1.0], height_ratios=[1.15, 1.0, 0.95], left=0.045, right=0.975, top=0.865, bottom=0.085, wspace=0.22, hspace=0.42)

    # Header bar
    src_id = title or data["source"].get("id") or "bimmux scene"
    fig.text(0.045, 0.956, "{arch++}  /  bimmux analysis", fontsize=11.5, fontweight="bold", color=pal["ink"])
    fig.text(0.045, 0.928, f"Source: {src_id}   ·   Generated: {datetime.now(timezone.utc).strftime('%Y-%m-%d %H:%M UTC')}", fontsize=8, color=pal["muted"])

    # KPI pills on right of header
    kpi_parts = []
    if data["struct_diag"]:
        sm = data["struct_diag"].get("metrics") or {}
        kpi_parts.append(f"FEA (OpenSeesPy): {sm.get('ok',0)} OK / {sm.get('warn',0)} WARN / {sm.get('fail',0)} FAIL · eq {sm.get('equilibrium_error_pct',0):.2f}%")
    if data["sun_diag"]:
        im = data["sun_diag"].get("metrics") or {}
        kpi_parts.append(f"INSOLATION ({im.get('date','')} · {im.get('latitude_deg',0):.2f}°N): {im.get('ok',0)} OK / {im.get('fail',0)} FAIL")
    if kpi_parts:
        fig.text(0.975, 0.942, "   |   ".join(kpi_parts), fontsize=8, fontweight="bold", color=pal["ink"], ha="right", family="monospace")

    # Hairline under header
    fig.add_artist(plt.Line2D([0.045, 0.975], [0.910, 0.910], color=pal["rule"], linewidth=0.9))

    # Panels
    ax_iso = fig.add_subplot(gs[0:2, 0], projection="3d")
    ax_plan = fig.add_subplot(gs[2, 0])
    ax_struct = fig.add_subplot(gs[0, 1])
    ax_sun = fig.add_subplot(gs[1, 1])
    ax_tbl = fig.add_subplot(gs[2, 1])

    draw_3d_iso(ax_iso, data, pal)
    draw_2d_plan(ax_plan, data, pal)
    draw_struct_bars(ax_struct, data, pal)
    draw_insolation_bars(ax_sun, data, pal)
    draw_summary_table(ax_tbl, data, pal)

    # Footer
    fig.add_artist(plt.Line2D([0.045, 0.975], [0.032, 0.032], color=pal["rule"], linewidth=0.8))
    fig.text(
        0.045, 0.014,
        "Conceptual screening (OpenSeesPy 3D FEA + Moller-Trumbore solar ray-casting) · Scene/BIM IR v0.1 · archplusplus.com",
        fontsize=7, color=pal["muted"],
    )
    return fig


def export_split_assets(data: dict[str, Any], split_dir: Path, theme: str, dpi: int, transparent: bool) -> None:
    pal = THEMES[theme]
    split_dir.mkdir(parents=True, exist_ok=True)

    specs = [
        ("01_iso_3d", (9, 6.5), True, draw_3d_iso),
        ("02_plan_insolation", (8, 6), False, draw_2d_plan),
        ("03_struct_fea", (8, 4.2), False, draw_struct_bars),
        ("04_insolation_hours", (8, 4.2), False, draw_insolation_bars),
    ]
    for stem, size, is_3d, fn in specs:
        fig = plt.figure(figsize=size, facecolor="none" if transparent else pal["bg"])
        ax = fig.add_subplot(111, projection="3d") if is_3d else fig.add_subplot(111)
        fn(ax, data, pal)
        fig.tight_layout(pad=1.2)
        fig.savefig(split_dir / f"{stem}.png", dpi=dpi, transparent=transparent)
        fig.savefig(split_dir / f"{stem}.svg", transparent=transparent)
        plt.close(fig)


def write_html_report(data: dict[str, Any], svg_markup: str, out_html: Path, theme: str, title: str | None) -> None:
    src_id = html.escape(title or data["source"].get("id") or "bimmux analysis")
    rows_html = []
    for s in data["struct_items"]:
        if s["ann"]:
            m = s["ann"]["metrics"]
            st = s["ann"]["status"]
            rows_html.append(
                f"<tr><td>{html.escape(s['name'])}</td><td>STRUCT</td>"
                f"<td>u={m['max_deflection_mm']:.2f} mm (L/{m['deflection_L_ratio']}), util={m['utilization']:.2f}, M={m['max_moment_knm']:.1f} kNm</td>"
                f"<td class='st-{st}'>{st.upper()}</td></tr>"
            )
    for x in data["sun_items"]:
        m = x["ann"]["metrics"]
        st = x["ann"]["status"]
        rows_html.append(
            f"<tr><td>{html.escape(x['name'])}</td><td>INSOLATION</td>"
            f"<td>continuous={m['continuous_hours']:.2f} h (req {m['required_hours']:.1f} h), total={m['total_sunlit_hours']:.2f} h [{html.escape(m.get('sun_window',''))}]</td>"
            f"<td class='st-{st}'>{st.upper()}</td></tr>"
        )

    doc_html = f"""<!DOCTYPE html>
<html lang="en" class="{theme}">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1" />
<title>{{arch++}} / bimmux — {src_id}</title>
<style>
  :root {{ --bg:#fcfcfc; --panel:#f3f3f3; --ink:#222; --muted:#7a7a7a; --rule:#e5e5e5; --ok:#3da372; --warn:#df8f1c; --fail:#ea4335; }}
  html.dark {{ --bg:#000; --panel:#0b0b0b; --ink:#f2f2f2; --muted:#888; --rule:#222; }}
  * {{ box-sizing:border-box; }}
  body {{ margin:0; padding:32px; background:var(--bg); color:var(--ink); font:13px/1.5 'Geist','Segoe UI',system-ui,sans-serif; }}
  .wrap {{ max-width:1440px; margin:0 auto; }}
  header {{ display:flex; justify-content:space-between; align-items:center; padding-bottom:14px; border-bottom:1px solid var(--rule); margin-bottom:24px; }}
  .brand {{ font-weight:600; letter-spacing:-0.02em; }}
  .meta {{ color:var(--muted); font:11px/1.4 'Geist Mono',Consolas,monospace; }}
  button {{ background:transparent; color:var(--ink); border:1px solid var(--rule); padding:6px 12px; cursor:pointer; font:11px 'Geist Mono',monospace; }}
  button:hover {{ border-color:#ea4335; color:#ea4335; }}
  .board svg {{ width:100%; height:auto; display:block; border:1px solid var(--rule); }}
  table {{ width:100%; border-collapse:collapse; margin-top:24px; font:12px 'Geist Mono',Consolas,monospace; }}
  th, td {{ text-align:left; padding:8px 10px; border-bottom:1px solid var(--rule); }}
  th {{ color:var(--muted); font-size:10px; text-transform:uppercase; letter-spacing:0.08em; }}
  .st-ok {{ color:var(--ok); font-weight:700; }}
  .st-warn {{ color:var(--warn); font-weight:700; }}
  .st-fail {{ color:var(--fail); font-weight:700; }}
  @media print {{ body {{ padding:0; }} .actions {{ display:none; }} }}
</style>
</head>
<body>
<div class="wrap">
  <header>
    <div>
      <div class="brand">{{arch++}} / bimmux analysis</div>
      <div class="meta">Source: {src_id}</div>
    </div>
    <div class="actions">
      <button onclick="window.print()">Print / Save PDF</button>
    </div>
  </header>
  <div class="board">{svg_markup}</div>
  <table>
    <thead><tr><th>Element</th><th>Domain</th><th>Metrics</th><th>Status</th></tr></thead>
    <tbody>{''.join(rows_html)}</tbody>
  </table>
</div>
</body>
</html>
"""
    out_html.parent.mkdir(parents=True, exist_ok=True)
    out_html.write_text(doc_html, encoding="utf-8")


def main() -> int:
    parser = argparse.ArgumentParser(
        prog="bimmux-report",
        description="Export presentation-grade PNG (300 DPI), SVG, split assets, and HTML from enriched Scene/BIM IR v0.1.",
    )
    parser.add_argument("input", nargs="?", default="-", help="Input Scene/BIM IR JSON file or '-' for stdin")
    parser.add_argument("--png", help="Output 16:9 presentation board PNG path")
    parser.add_argument("--svg", help="Output 16:9 presentation board vector SVG path")
    parser.add_argument("--html", help="Output self-contained HTML presentation report path")
    parser.add_argument("--split-dir", help="Export individual PNG+SVG diagrams into directory for Keynote/Figma/InDesign")
    parser.add_argument("--theme", choices=["light", "dark"], default="light", help="Board color theme (default: light)")
    parser.add_argument("--dpi", type=int, default=220, help="PNG resolution DPI (default: 220; use 300 for print)")
    parser.add_argument("--transparent", action="store_true", help="Transparent background for --split-dir assets")
    parser.add_argument("--title", help="Custom presentation header title")
    parser.add_argument("--passthrough", action="store_true", help="Emit input Scene/BIM IR verbatim to stdout for UNIX piping")
    args = parser.parse_args()

    if args.input and args.input != "-":
        raw = Path(args.input).read_text(encoding="utf-8")
    else:
        sys.stdin.reconfigure(encoding="utf-8")
        raw = sys.stdin.read()

    doc = json.loads(raw)
    data = extract_scene_data(doc)
    fig = render_board(data, args.theme, args.title)

    exported: list[str] = []
    if args.png:
        p = Path(args.png)
        p.parent.mkdir(parents=True, exist_ok=True)
        fig.savefig(p, dpi=args.dpi, facecolor=fig.get_facecolor())
        exported.append(f"PNG={p}")

    svg_text: str | None = None
    if args.svg or args.html:
        buf = io.StringIO()
        fig.savefig(buf, format="svg", facecolor=fig.get_facecolor())
        svg_text = buf.getvalue()
        if args.svg:
            p = Path(args.svg)
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_text(svg_text, encoding="utf-8")
            exported.append(f"SVG={p}")
        if args.html:
            p = Path(args.html)
            write_html_report(data, svg_text, p, args.theme, args.title)
            exported.append(f"HTML={p}")

    plt.close(fig)

    if args.split_dir:
        export_split_assets(data, Path(args.split_dir), args.theme, args.dpi, args.transparent)
        exported.append(f"SPLIT={args.split_dir}")

    print(f"[bimmux-report] exported {', '.join(exported) if exported else 'none'} (theme={args.theme}, dpi={args.dpi})", file=sys.stderr)

    if args.passthrough:
        sys.stdout.reconfigure(encoding="utf-8")
        print(raw.strip())
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
