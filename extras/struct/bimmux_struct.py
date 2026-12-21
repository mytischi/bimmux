#!/usr/bin/env python3
"""bimmux-struct: Conceptual 3D OpenSeesPy FEA UNIX filter over Scene/BIM IR v0.1.

Reads Scene/BIM IR JSON from stdin (or file), runs real 3D elasticBeamColumn finite element
analysis via OpenSeesPy with static equilibrium verification, annotates beams/columns/slabs
with deflections, utilization ratios, RGB colors, and Comments, and writes enriched IR to stdout.
"""

from __future__ import annotations

import argparse
import json
import math
import re
import sys
from pathlib import Path
from typing import Any

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from _deps import require_modules

_mods = require_modules("bimmux-struct", "struct/requirements.txt", [("numpy", "numpy"), ("openseespy.opensees", "openseespy")])
np = _mods["numpy"]
ops = _mods["openseespy.opensees"]

# Material library: E (Pa), G (Pa), rho (kg/m3), fy_allow (Pa)
MATERIALS: dict[str, dict[str, float]] = {
    "steel_s235": {"E": 210e9, "G": 81e9, "rho": 7850.0, "fy": 235e6, "gamma": 1.15},
    "steel_s355": {"E": 210e9, "G": 81e9, "rho": 7850.0, "fy": 355e6, "gamma": 1.15},
    "concrete_b25": {"E": 15e9, "G": 6.25e9, "rho": 2500.0, "fy": 14.5e6, "gamma": 1.0},  # cracked Ec screening
    "glulam_gl24h": {"E": 11.5e9, "G": 0.65e9, "rho": 420.0, "fy": 16.0e6, "gamma": 1.0},
}

# Standard European/US steel profiles: (A m2, Iz m4 strong, Iy m4 weak, J m4, Wy m3 strong, h m)
SECTIONS: dict[str, dict[str, float]] = {
    "IPE200": {"A": 28.5e-4, "Iz": 1943e-8, "Iy": 142e-8, "J": 6.98e-8, "W": 194e-6, "h": 0.200},
    "IPE240": {"A": 39.1e-4, "Iz": 3892e-8, "Iy": 284e-8, "J": 12.9e-8, "W": 324e-6, "h": 0.240},
    "IPE300": {"A": 53.8e-4, "Iz": 8356e-8, "Iy": 604e-8, "J": 20.1e-8, "W": 557e-6, "h": 0.300},
    "IPE360": {"A": 72.7e-4, "Iz": 16270e-8, "Iy": 1043e-8, "J": 37.3e-8, "W": 904e-6, "h": 0.360},
    "IPE400": {"A": 84.5e-4, "Iz": 23130e-8, "Iy": 1318e-8, "J": 51.1e-8, "W": 1156e-6, "h": 0.400},
    "IPE450": {"A": 98.8e-4, "Iz": 33740e-8, "Iy": 1676e-8, "J": 66.9e-8, "W": 1500e-6, "h": 0.450},
    "IPE500": {"A": 116.0e-4, "Iz": 48200e-8, "Iy": 2142e-8, "J": 89.3e-8, "W": 1928e-6, "h": 0.500},
    "IPE600": {"A": 156.0e-4, "Iz": 92080e-8, "Iy": 3387e-8, "J": 165.0e-8, "W": 3069e-6, "h": 0.600},
    "HEB300": {"A": 149.0e-4, "Iz": 25170e-8, "Iy": 8563e-8, "J": 185.0e-8, "W": 1678e-6, "h": 0.300},
    "W310X38.7": {"A": 49.4e-4, "Iz": 8510e-8, "Iy": 723e-8, "J": 12.7e-8, "W": 549e-6, "h": 0.310},
}

STATUS_RGB = {
    "ok": [76, 183, 130],
    "warn": [245, 166, 35],
    "fail": [234, 67, 53],
}


def parse_section(type_name: str, family_name: str, default_sec: str, default_mat: str) -> tuple[dict[str, float], str, str]:
    """Resolve section properties (m) and material from Revit type/family names or defaults."""
    combined = f"{family_name or ''} {type_name or ''}".upper()

    # Exact or substring match in standard steel catalog
    for key, props in SECTIONS.items():
        if key in combined.replace(" ", ""):
            mat = default_mat if default_mat.startswith("steel") else "steel_s235"
            return props, mat, key

    # Rectangular section like "400 x 400mm" or "300x600"
    m = re.search(r"(\d{2,4})\s*[xX×]\s*(\d{2,4})", combined)
    if m:
        b = float(m.group(1)) / 1000.0
        h = float(m.group(2)) / 1000.0
        if h < b:
            b, h = h, b
        area = b * h
        iz = b * (h**3) / 12.0
        iy = h * (b**3) / 12.0
        j = b * h * (b**2 + h**2) / 12.0 * 0.5
        w = b * (h**2) / 6.0
        mat = "concrete_b25" if ("CONC" in combined or "БЕТОН" in combined or "ЖБ" in combined) else default_mat
        return {"A": area, "Iz": iz, "Iy": iy, "J": j, "W": w, "h": h}, mat, f"{int(b*1000)}x{int(h*1000)}"

    # Fallback to configured default
    if default_sec.upper() in SECTIONS:
        return SECTIONS[default_sec.upper()], default_mat, default_sec.upper()

    m2 = re.search(r"(\d{2,4})\s*[xX×]\s*(\d{2,4})", default_sec)
    if m2:
        b = float(m2.group(1)) / 1000.0
        h = float(m2.group(2)) / 1000.0
        return {
            "A": b * h,
            "Iz": b * (h**3) / 12.0,
            "Iy": h * (b**3) / 12.0,
            "J": b * h * (b**2 + h**2) / 24.0,
            "W": b * (h**2) / 6.0,
            "h": h,
        }, default_mat, default_sec

    return SECTIONS["IPE400"], default_mat, "IPE400"


def to_meters(pt: list[float], scale: float) -> np.ndarray:
    return np.array([float(pt[0]) * scale, float(pt[1]) * scale, float(pt[2]) * scale], dtype=float)


def point_on_segment_2d(p: np.ndarray, a: np.ndarray, b: np.ndarray, tol: float = 0.15) -> bool:
    ab = b[:2] - a[:2]
    L2 = float(np.dot(ab, ab))
    if L2 < 1e-9:
        return float(np.linalg.norm(p[:2] - a[:2])) <= tol
    t = max(0.0, min(1.0, float(np.dot(p[:2] - a[:2], ab)) / L2))
    proj = a[:2] + t * ab
    return float(np.linalg.norm(p[:2] - proj)) <= tol


def run_opensees_frame(
    members: list[dict[str, Any]],
    wall_lines: list[tuple[np.ndarray, np.ndarray, float, float]],
    load_kn_m2: float,
    trib_width_m: float,
    boundary_mode: str,
    deflection_limit_ratio: float,
    cantilever_limit_ratio: float,
    inv_unit_scale: float = 1000.0,
    deform_scale: float = 10.0,
    subdivisions: int = 8,
) -> tuple[dict[str, dict[str, Any]], dict[str, Any]]:
    """Assemble and solve a 3D frame in OpenSeesPy, returning per-sync_key results + global trust metrics."""
    if not members:
        return {}, {"solver": "openseespy", "members_analyzed": 0}

    ops.wipe()
    ops.model("basic", "-ndm", 3, "-ndf", 6)

    # 1. Node registry with 50mm merge tolerance
    merge_tol = 0.05
    nodes: list[np.ndarray] = []

    def get_or_add_node(coord: np.ndarray) -> int:
        for idx, existing in enumerate(nodes):
            if float(np.linalg.norm(existing - coord)) <= merge_tol:
                return idx + 1
        nodes.append(coord.copy())
        tag = len(nodes)
        ops.node(tag, float(coord[0]), float(coord[1]), float(coord[2]))
        return tag

    # Build primary endpoint nodes and track connectivity degree
    member_end_nodes: list[tuple[int, int]] = []
    node_member_count: dict[int, int] = {}
    node_has_col_below: set[int] = set()
    min_z = min(min(m["p0"][2], m["p1"][2]) for m in members)

    for m in members:
        n0 = get_or_add_node(m["p0"])
        n1 = get_or_add_node(m["p1"])
        if n0 == n1:
            member_end_nodes.append((n0, n1))
            continue
        member_end_nodes.append((n0, n1))
        node_member_count[n0] = node_member_count.get(n0, 0) + 1
        node_member_count[n1] = node_member_count.get(n1, 0) + 1
        if m["kind"] == "column":
            top_n = n1 if m["p1"][2] >= m["p0"][2] else n0
            node_has_col_below.add(top_n)

    # 2. Boundary conditions (foundations, structural walls, or standalone beam screening)
    fixed_nodes: set[int] = set()
    pinned_nodes: set[int] = set()
    has_columns = any(m["kind"] == "column" for m in members)

    # Column bases at foundation level -> fixed
    for m, (n0, n1) in zip(members, member_end_nodes):
        if m["kind"] == "column":
            base_n = n0 if m["p0"][2] <= m["p1"][2] else n1
            if nodes[base_n - 1][2] <= min_z + 0.15:
                fixed_nodes.add(base_n)

    # Nodes resting on structural walls -> pinned vertical/lateral support
    for idx, pt in enumerate(nodes):
        ntag = idx + 1
        if ntag in fixed_nodes:
            continue
        for wa, wb, z_bot, z_top in wall_lines:
            if z_bot - 0.15 <= pt[2] <= z_top + 0.25 and point_on_segment_2d(pt, wa, wb):
                pinned_nodes.add(ntag)
                break

    # Standalone beams with no columns/walls supporting them -> apply explicit screening boundary
    member_is_cantilever: dict[str, bool] = {}
    for m, (n0, n1) in zip(members, member_end_nodes):
        sk = m["sync_key"]
        if m["kind"] != "beam":
            member_is_cantilever[sk] = False
            continue

        sup0 = n0 in fixed_nodes or n0 in pinned_nodes or n0 in node_has_col_below or node_member_count.get(n0, 0) > 1
        sup1 = n1 in fixed_nodes or n1 in pinned_nodes or n1 in node_has_col_below or node_member_count.get(n1, 0) > 1

        if sup0 and not sup1:
            member_is_cantilever[sk] = True
            if n0 not in fixed_nodes:
                fixed_nodes.add(n0)
                pinned_nodes.discard(n0)
        elif sup1 and not sup0:
            member_is_cantilever[sk] = True
            if n1 not in fixed_nodes:
                fixed_nodes.add(n1)
                pinned_nodes.discard(n1)
        elif not sup0 and not sup1:
            # Isolated beam in IR (no columns/walls attached)
            hint_cantilever = (
                boundary_mode == "cantilever"
                or (boundary_mode == "auto" and ("cantilever" in sk.lower() or "консол" in sk.lower()))
            )
            if hint_cantilever:
                fixed_nodes.add(n0)
                member_is_cantilever[sk] = True
            elif boundary_mode == "fixed":
                fixed_nodes.add(n0)
                fixed_nodes.add(n1)
                member_is_cantilever[sk] = False
            else:
                # Simply supported (pin at n0 with torsion restraint, roller at n1)
                pinned_nodes.add(n0)
                pinned_nodes.add(n1)
                member_is_cantilever[sk] = False
        else:
            member_is_cantilever[sk] = False

    # Ensure at least one rotational restraint if only pinned nodes exist (prevents axial spin singularity)
    for ntag in sorted(fixed_nodes):
        ops.fix(ntag, 1, 1, 1, 1, 1, 1)
    for ntag in sorted(pinned_nodes):
        if ntag not in fixed_nodes:
            # Pin translation + torsion/z-spin stabilization for 3D beam line screening
            ops.fix(ntag, 1, 1, 1, 1, 0, 1)

    # If model had only free-floating members with no supports at all, fix lowest node
    if not fixed_nodes and not pinned_nodes and nodes:
        ops.fix(1, 1, 1, 1, 1, 1, 1)
        fixed_nodes.add(1)

    # 3. Geometric transformations (vertical columns vs non-vertical beams)
    # Transf 1: horizontal/inclined members -> vecxz = (0, 0, 1) so local z is upward!
    # Transf 2: vertical columns -> vecxz = (1, 0, 0)
    ops.geomTransf("Linear", 1, 0.0, 0.0, 1.0)
    ops.geomTransf("Linear", 2, 1.0, 0.0, 0.0)

    # 4. Create subdivided elasticBeamColumn elements & gravity loads
    ele_tag = 1
    member_sub_eles: dict[str, list[int]] = {}
    member_sub_nodes: dict[str, list[int]] = {}
    member_loads: list[tuple[int, float, float, int]] = []  # (ele_tag, w_local_z_N_m, length_m, transf)
    total_applied_fz_n = 0.0

    for m, (n0, n1) in zip(members, member_end_nodes):
        if n0 == n1:
            continue
        p0, p1 = nodes[n0 - 1], nodes[n1 - 1]
        vec = p1 - p0
        L = float(np.linalg.norm(vec))
        if L < 1e-4:
            continue

        is_vertical = abs(vec[2]) / L > 0.95
        transf = 2 if is_vertical else 1
        sec = m["section"]
        mat = MATERIALS[m["material"]]

        # Create intermediate nodes along beams so mid-span deflection & peak moment are captured accurately
        n_sub = subdivisions if m["kind"] == "beam" else 2
        chain_nodes = [n0]
        for s in range(1, n_sub):
            frac = s / float(n_sub)
            pt = p0 + frac * vec
            nodes.append(pt)
            nt = len(nodes)
            ops.node(nt, float(pt[0]), float(pt[1]), float(pt[2]))
            chain_nodes.append(nt)
        chain_nodes.append(n1)

        sub_eles: list[int] = []
        sub_L = L / float(n_sub)
        self_weight_n_m = sec["A"] * mat["rho"] * 9.81
        trib_load_n_m = (load_kn_m2 * 1000.0 * trib_width_m) if m["kind"] == "beam" else 0.0
        total_w_n_m = self_weight_n_m + trib_load_n_m

        for s in range(n_sub):
            na, nb = chain_nodes[s], chain_nodes[s + 1]
            # OpenSees elasticBeamColumn: eleTag, iNode, jNode, A, E, G, J, Iy, Iz, transfTag
            # With vecxz=(0,0,1), local z is in vertical plane -> strong bending is about local y (Iy)!
            # Assign strong inertia to Iy for beams (bending in vertical XZ plane) and weak to Iz.
            I_strong = sec["Iz"]
            I_weak = sec["Iy"]
            ops.element(
                "elasticBeamColumn",
                ele_tag,
                na,
                nb,
                sec["A"],
                mat["E"],
                mat["G"],
                sec["J"],
                I_strong,
                I_weak,
                transf,
            )
            sub_eles.append(ele_tag)
            member_loads.append((ele_tag, total_w_n_m, sub_L, transf))
            total_applied_fz_n -= total_w_n_m * sub_L
            ele_tag += 1

        member_sub_eles[m["sync_key"]] = sub_eles
        member_sub_nodes[m["sync_key"]] = chain_nodes

    # 5. Apply gravity loads & solve static linear elastic system
    ops.timeSeries("Linear", 1)
    ops.pattern("Plain", 1, 1)

    for etag, w_n_m, sub_L, transf in member_loads:
        if transf == 1:
            # Horizontal beam: local z points roughly +Z -> downward load is -w in local z (wz)
            ops.eleLoad("-ele", etag, "-type", "-beamUniform", 0.0, -w_n_m)
        else:
            # Vertical column: axial self-weight downward along local x (-wx if going upward)
            ops.eleLoad("-ele", etag, "-type", "-beamUniform", 0.0, 0.0, -w_n_m)

    ops.system("BandGeneral")
    ops.numberer("RCM")
    ops.constraints("Plain")
    ops.integrator("LoadControl", 1.0)
    ops.algorithm("Linear")
    ops.analysis("Static")
    ok = ops.analyze(1)

    if ok != 0:
        ops.wipe()
        raise RuntimeError(f"OpenSeesPy static analysis failed to converge (code={ok}). Check structural supports.")

    # Static equilibrium verification (mandatory trust check!)
    ops.reactions()
    total_rz_n = 0.0
    for ntag in sorted(fixed_nodes | pinned_nodes):
        rxn = ops.nodeReaction(ntag)
        if len(rxn) >= 3:
            total_rz_n += float(rxn[2])

    eq_err_pct = 0.0
    if abs(total_applied_fz_n) > 1.0:
        eq_err_pct = abs(total_rz_n + total_applied_fz_n) / abs(total_applied_fz_n) * 100.0

    # 6. Extract per-member deflections, internal forces, and utilization ratios
    results: dict[str, dict[str, Any]] = {}
    for m in members:
        sk = m["sync_key"]
        if sk not in member_sub_eles:
            continue
        p0, p1 = m["p0"], m["p1"]
        L = float(np.linalg.norm(p1 - p0))
        sec = m["section"]
        mat = MATERIALS[m["material"]]
        allow_stress = mat["fy"] / mat["gamma"]

        chain_nodes = member_sub_nodes[sk]
        disps = [ops.nodeDisp(nt) for nt in chain_nodes]
        # Relative transverse deflection for beams (or max global vertical displacement for cantilevers)
        uz_vals = [abs(float(d[2])) for d in disps]
        u_total_vals = [math.sqrt(d[0] ** 2 + d[1] ** 2 + d[2] ** 2) for d in disps]
        is_cant = member_is_cantilever.get(sk, False)

        if m["kind"] == "beam":
            if is_cant:
                max_defl_m = max(uz_vals)
                limit_defl_m = L / cantilever_limit_ratio
            else:
                # Relative deflection minus linear chord between end supports
                u0z, u1z = float(disps[0][2]), float(disps[-1][2])
                rel = []
                n_pts = len(disps)
                for idx_d, d in enumerate(disps):
                    chord = u0z + (u1z - u0z) * (idx_d / float(max(1, n_pts - 1)))
                    rel.append(abs(float(d[2]) - chord))
                max_defl_m = max(rel)
                limit_defl_m = L / deflection_limit_ratio
        else:
            max_defl_m = max(u_total_vals)
            limit_defl_m = L / 300.0

        # Peak internal forces across sub-elements: [Fx1, Fy1, Fz1, Mx1, My1, Mz1, Fx2, Fy2, Fz2, Mx2, My2, Mz2]
        max_axial_n = 0.0
        max_moment_nm = 0.0
        for etag in member_sub_eles[sk]:
            lf = ops.eleResponse(etag, "localForce")
            if lf and len(lf) >= 12:
                max_axial_n = max(max_axial_n, abs(float(lf[0])), abs(float(lf[6])))
                m_i = math.sqrt(float(lf[4]) ** 2 + float(lf[5]) ** 2)
                m_j = math.sqrt(float(lf[10]) ** 2 + float(lf[11]) ** 2)
                max_moment_nm = max(max_moment_nm, m_i, m_j)

        stress_axial = max_axial_n / sec["A"]
        stress_bend = max_moment_nm / sec["W"]
        peak_stress_pa = stress_axial + stress_bend
        util_strength = peak_stress_pa / allow_stress

        # Euler buckling screening for columns under compression
        util_buckling = 0.0
        if m["kind"] == "column" and max_axial_n > 1.0:
            I_min = min(sec["Iz"], sec["Iy"])
            p_cr = (math.pi**2) * mat["E"] * I_min / (L**2)
            util_buckling = max_axial_n / (p_cr * 0.5) if p_cr > 0 else 0.0

        defl_ratio_util = (max_defl_m / limit_defl_m) if limit_defl_m > 1e-9 else 0.0
        util_overall = max(util_strength, util_buckling)

        if util_overall > 1.0 or defl_ratio_util > 1.35:
            status = "fail"
        elif util_overall > 0.75 or defl_ratio_util > 1.0:
            status = "warn"
        else:
            status = "ok"

        if defl_ratio_util >= util_overall and defl_ratio_util > 0.75:
            governing = "deflection"
        elif util_buckling > util_strength:
            governing = "buckling"
        else:
            governing = "strength"

        max_defl_mm = round(max_defl_m * 1000.0, 2)
        limit_defl_mm = round(limit_defl_m * 1000.0, 2)
        l_over_f = int(round(L / max_defl_m)) if max_defl_m > 1e-6 else 99999

        if status == "ok":
            msg = (
                f"Conceptual FEA PASS ({m['section_label']}, {m['material']}): "
                f"u={max_defl_mm}mm (L/{l_over_f} <= {limit_defl_mm}mm), util={util_overall:.2f}."
            )
        else:
            hint = (
                "Increase section depth or add support/column."
                if governing == "deflection"
                else "Increase section class/area or reduce tributary load."
            )
            msg = (
                f"Conceptual FEA {status.upper()} ({governing}, {m['section_label']}): "
                f"u={max_defl_mm}mm (L/{l_over_f}, limit {limit_defl_mm}mm), "
                f"sigma={peak_stress_pa/1e6:.1f}MPa, util={util_overall:.2f}. {hint}"
            )

        # Compute deformed centerline points in original document units (mm or m) for 3D visualization
        # Cap visual displacement at 25% of span so severe failures stay legible in Rhino & slides
        vis_scale = deform_scale
        if max_defl_m > 1e-6 and (max_defl_m * vis_scale) > (0.25 * L):
            vis_scale = (0.25 * L) / max_defl_m

        deformed_pts: list[list[float]] = []
        orig_pts: list[list[float]] = []
        for nt, d in zip(chain_nodes, disps):
            base_m = nodes[nt - 1]
            disp_m = np.array([float(d[0]), float(d[1]), float(d[2])], dtype=float)
            def_m = base_m + disp_m * vis_scale
            orig_pts.append([round(float(v) * inv_unit_scale, 3) for v in base_m])
            deformed_pts.append([round(float(v) * inv_unit_scale, 3) for v in def_m])

        # Label anchor: peak deflection point (cantilever tip or mid-span)
        peak_idx = int(np.argmax(uz_vals)) if m["kind"] == "beam" else (len(deformed_pts) // 2)
        label_pt = deformed_pts[peak_idx]
        label_text = f"{m['section_label']} | u={max_defl_mm:.1f}mm (L/{l_over_f}) | util={util_overall:.2f} {status.upper()}"

        results[sk] = {
            "filter": "bimmux-struct",
            "domain": "structural",
            "status": status,
            "metrics": {
                "solver": "openseespy",
                "section": m["section_label"],
                "material": m["material"],
                "span_m": round(L, 3),
                "is_cantilever": is_cant,
                "max_deflection_mm": max_defl_mm,
                "limit_deflection_mm": limit_defl_mm,
                "deflection_L_ratio": l_over_f,
                "max_moment_knm": round(max_moment_nm / 1000.0, 2),
                "axial_force_kn": round(max_axial_n / 1000.0, 2),
                "peak_stress_mpa": round(peak_stress_pa / 1e6, 2),
                "utilization": round(util_overall, 3),
                "governing_mode": governing,
            },
            "message": msg,
            "color_rgb": STATUS_RGB[status],
            "visualization": {
                "deform_scale": round(vis_scale, 2),
                "original_points": orig_pts,
                "deformed_points": deformed_pts,
                "label_point": label_pt,
                "label_text": label_text,
            },
            "write_parameters": {
                "Comments": f"FEA {status.upper()}: u={max_defl_mm}mm (L/{l_over_f}), util={util_overall:.2f} [{m['section_label']}]"
            },
        }

    ops.wipe()

    summary = {
        "solver": "openseespy",
        "members_analyzed": len(results),
        "total_load_kn": round(abs(total_applied_fz_n) / 1000.0, 2),
        "total_reaction_kn": round(total_rz_n / 1000.0, 2),
        "equilibrium_error_pct": round(eq_err_pct, 4),
        "ok": sum(1 for r in results.values() if r["status"] == "ok"),
        "warn": sum(1 for r in results.values() if r["status"] == "warn"),
        "fail": sum(1 for r in results.values() if r["status"] == "fail"),
    }
    return results, summary


def main() -> int:
    parser = argparse.ArgumentParser(
        prog="bimmux-struct",
        description="UNIX FEA pre-check filter (OpenSeesPy) reading/writing Scene/BIM IR v0.1.",
    )
    parser.add_argument("input", nargs="?", default="-", help="Input Scene/BIM IR JSON file or '-' for stdin")
    parser.add_argument("-o", "--out", help="Write enriched IR JSON to file instead of stdout")
    parser.add_argument("--material", choices=list(MATERIALS.keys()), default="steel_s235")
    parser.add_argument("--beam-section", default="IPE400", help="Fallback beam section (e.g. IPE400, 300x500)")
    parser.add_argument("--col-section", default="400x400", help="Fallback column section (e.g. 400x400, HEB300)")
    parser.add_argument("--load-kn-m2", type=float, default=8.0, help="Total gravity load kN/m2 (dead+live+snow)")
    parser.add_argument("--trib-width-m", type=float, default=4.0, help="Tributary deck width per beam (m)")
    parser.add_argument("--boundary", choices=["auto", "simply_supported", "cantilever", "fixed"], default="auto")
    parser.add_argument("--defl-limit", type=float, default=250.0, help="Beam deflection limit L/N (default: 250)")
    parser.add_argument("--cantilever-limit", type=float, default=180.0, help="Cantilever deflection limit Lc/N (default: 180)")
    parser.add_argument("--deform-scale", type=float, default=15.0, help="Visual deflection magnification for 3D/report overlays")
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
    levels_z: dict[str, float] = {}
    for el in elements:
        if el.get("kind") == "level":
            z_m = float(el.get("elevation", 0.0)) * scale
            if el.get("name"):
                levels_z[str(el["name"]).lower()] = z_m
            if el.get("sync_key"):
                levels_z[str(el["sync_key"]).lower()] = z_m

    members: list[dict[str, Any]] = []
    wall_lines: list[tuple[np.ndarray, np.ndarray, float, float]] = []

    for el in elements:
        kind = (el.get("kind") or "").lower()
        if kind == "wall" and el.get("structural", False):
            c = el.get("curve") or {}
            if c.get("type") == "line":
                wa = to_meters(c["start"], scale)
                wb = to_meters(c["end"], scale)
                z_bot = levels_z.get(str(el.get("level", "")).lower(), wa[2])
                if el.get("top_level") and str(el["top_level"]).lower() in levels_z:
                    z_top = levels_z[str(el["top_level"]).lower()]
                else:
                    z_top = z_bot + float(el.get("height", 3600.0 if units == "mm" else 3.6)) * scale
                wall_lines.append((wa, wb, z_bot, z_top))

        elif kind == "beam":
            c = el.get("curve") or {}
            if c.get("type") == "line":
                p0 = to_meters(c["start"], scale)
                p1 = to_meters(c["end"], scale)
                sec, mat, label = parse_section(
                    el.get("type_name", ""), el.get("family_name", ""), args.beam_section, args.material
                )
                members.append(
                    {
                        "sync_key": el["sync_key"],
                        "kind": "beam",
                        "p0": p0,
                        "p1": p1,
                        "section": sec,
                        "section_label": label,
                        "material": mat,
                    }
                )

        elif kind == "column":
            p0 = to_meters(el["base_point"], scale)
            if el.get("top_point"):
                p1 = to_meters(el["top_point"], scale)
            else:
                top_key = str(el.get("top_level") or "").lower()
                if top_key in levels_z:
                    z_top = levels_z[top_key]
                else:
                    h_m = float(el.get("height", 3600.0 if units == "mm" else 3.6)) * scale
                    z_top = p0[2] + h_m
                p1 = np.array([p0[0], p0[1], z_top], dtype=float)
            sec, mat, label = parse_section(
                el.get("type_name", ""),
                el.get("family_name", ""),
                args.col_section,
                "concrete_b25" if "concrete" in str(el.get("family_name", "")).lower() else args.material,
            )
            members.append(
                {
                    "sync_key": el["sync_key"],
                    "kind": "column",
                    "p0": p0,
                    "p1": p1,
                    "section": sec,
                    "section_label": label,
                    "material": mat,
                }
            )

    ann_by_key, summary = run_opensees_frame(
        members=members,
        wall_lines=wall_lines,
        load_kn_m2=args.load_kn_m2,
        trib_width_m=args.trib_width_m,
        boundary_mode=args.boundary,
        deflection_limit_ratio=args.defl_limit,
        cantilever_limit_ratio=args.cantilever_limit,
        inv_unit_scale=1.0 / scale,
        deform_scale=args.deform_scale,
    )

    for el in elements:
        sk = el.get("sync_key")
        if sk in ann_by_key:
            el.setdefault("annotations", []).append(ann_by_key[sk])

    diag_level = "error" if summary.get("fail", 0) > 0 else ("warn" if summary.get("warn", 0) > 0 else "info")
    doc.setdefault("diagnostics", []).append(
        {
            "filter": "bimmux-struct",
            "level": diag_level,
            "code": "STRUCT_PRECHECK_SUMMARY",
            "message": (
                f"OpenSeesPy conceptual FEA ({summary['members_analyzed']} members, eq_err={summary.get('equilibrium_error_pct', 0)}%): "
                f"{summary.get('ok', 0)} ok, {summary.get('warn', 0)} warn, {summary.get('fail', 0)} fail. "
                "(Conceptual screening only; does not replace code-compliant structural engineering.)"
            ),
            "metrics": summary,
        }
    )

    # Human summary on stderr (strictly keeping stdout pure Scene/BIM IR JSON!)
    print(
        f"[bimmux-struct] OpenSeesPy solved {summary['members_analyzed']} members "
        f"(eq_err={summary.get('equilibrium_error_pct', 0):.3f}%): "
        f"ok={summary.get('ok', 0)} warn={summary.get('warn', 0)} fail={summary.get('fail', 0)}",
        file=sys.stderr,
    )

    out_text = json.dumps(doc, ensure_ascii=False, indent=2 if args.out else None)
    if args.out:
        Path(args.out).write_text(out_text, encoding="utf-8")
    else:
        sys.stdout.reconfigure(encoding="utf-8")
        print(out_text)

    if args.fail_on == "fail" and summary.get("fail", 0) > 0:
        return 2
    if args.fail_on == "warn" and (summary.get("fail", 0) > 0 or summary.get("warn", 0) > 0):
        return 2
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
