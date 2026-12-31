//! Native watertight straight and curved ramp mesh builders.

use bimmux_ir::defaults::geometry_defaults;
use serde_json::Value;
use std::collections::HashMap;

use super::curves::{extract_curve_loop_xy, fit_arc_2d, parse_curve_endpoints, parse_pt3};
use super::dimensions::positive_f64;
use super::polygon::{extruded_polygon_prism_with_holes, merge_raw_meshes};
use super::stairs::{
    extrude_sz_profile_along_run, parse_pt2_or_pt3_xy, resolve_element_base_z_mm,
    sloped_extruded_polygon_with_base, HostFlightSegment,
};
use super::RawMesh;

/// Build a single watertight sloped ramp slab (or solid-to-base) prism along `[start_xy -> end_xy]`
/// with top walking surface sloping from `z_start` to `z_end`.
fn build_straight_ramp_run_mesh(
    start_xy: [f64; 2],
    end_xy: [f64; 2],
    z_start: f64,
    z_end: f64,
    width_mm: f64,
    thickness_mm: f64,
    solid_base_z: Option<f64>,
) -> Option<(RawMesh, HostFlightSegment)> {
    let dx = end_xy[0] - start_xy[0];
    let dy = end_xy[1] - start_xy[1];
    let len = dx.hypot(dy);
    if len < 1.0 || width_mm < 1.0 || (solid_base_z.is_none() && thickness_mm < 1.0) {
        return None;
    }
    let dir = [dx / len, dy / len];
    let rise = z_end - z_start;
    let profile: Vec<[f64; 2]> = if let Some(bz) = solid_base_z {
        let h0 = (z_start - bz).max(0.0);
        let h1 = (z_end - bz).max(0.0);
        if h0.max(h1) < 1e-3 {
            return None;
        }
        if h0 < 1e-3 {
            vec![[0.0, bz], [len, bz], [len, z_end]]
        } else if h1 < 1e-3 {
            vec![[0.0, bz], [len, bz], [0.0, z_start]]
        } else {
            vec![[0.0, bz], [len, bz], [len, z_end], [0.0, z_start]]
        }
    } else {
        let cos_pitch = len / len.hypot(rise);
        let thick_vert = (thickness_mm / cos_pitch.max(0.35)).min(thickness_mm * 2.5);
        vec![
            [0.0, z_start - thick_vert],
            [len, z_end - thick_vert],
            [len, z_end],
            [0.0, z_start],
        ]
    };
    let hw = width_mm * 0.5;
    let mesh = extrude_sz_profile_along_run(&profile, start_xy, dir, -hw, hw)?;
    let flight = HostFlightSegment {
        p0: [start_xy[0], start_xy[1], z_start],
        p1: [end_xy[0], end_xy[1], z_end],
        width_mm,
    };
    Some((mesh, flight))
}

/// Build a watertight curved ramp slab (or solid-to-base) swept along a 3-point circular arc.
#[allow(clippy::too_many_arguments)]
fn build_curved_ramp_run_mesh(
    start_xy: [f64; 2],
    mid_xy: [f64; 2],
    end_xy: [f64; 2],
    z_start: f64,
    z_end: f64,
    width_mm: f64,
    thickness_mm: f64,
    solid_base_z: Option<f64>,
) -> Option<(RawMesh, Vec<HostFlightSegment>)> {
    let Some(arc) = fit_arc_2d(start_xy, mid_xy, end_xy) else {
        return build_straight_ramp_run_mesh(
            start_xy,
            end_xy,
            z_start,
            z_end,
            width_mm,
            thickness_mm,
            solid_base_z,
        )
        .map(|(m, f)| (m, vec![f]));
    };
    if width_mm < 1.0 || (solid_base_z.is_none() && thickness_mm < 1.0) {
        return None;
    }
    let hw = width_mm * 0.5;
    let sgn = arc.sweep.signum();
    let steps = (((arc.sweep.to_degrees().abs() / 5.0) - 1e-6).ceil() as usize).clamp(2, 72);
    let mut mid_pts = Vec::with_capacity(steps + 1);
    let mut left_pts = Vec::with_capacity(steps + 1);
    let mut right_pts = Vec::with_capacity(steps + 1);
    for k in 0..=steps {
        let t = k as f64 / steps as f64;
        let ang = arc.start_ang + arc.sweep * t;
        let (sa, ca) = ang.sin_cos();
        let r_left = (arc.radius - sgn * hw).max(1.0);
        let r_right = (arc.radius + sgn * hw).max(1.0);
        mid_pts.push([arc.center[0] + arc.radius * ca, arc.center[1] + arc.radius * sa]);
        left_pts.push([arc.center[0] + r_left * ca, arc.center[1] + r_left * sa]);
        right_pts.push([arc.center[0] + r_right * ca, arc.center[1] + r_right * sa]);
    }
    let arc_len: f64 = mid_pts
        .windows(2)
        .map(|w| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1]))
        .sum();
    if arc_len < 1.0 {
        return None;
    }
    let rise = z_end - z_start;
    let cos_pitch = arc_len / arc_len.hypot(rise);
    let thick_vert = (thickness_mm / cos_pitch.max(0.35)).min(thickness_mm * 2.5);

    let mut verts: Vec<[f64; 3]> = Vec::with_capacity((steps + 1) * 4);
    let mut bl = Vec::with_capacity(steps + 1);
    let mut br = Vec::with_capacity(steps + 1);
    let mut tl = Vec::with_capacity(steps + 1);
    let mut tr = Vec::with_capacity(steps + 1);
    let mut zs = Vec::with_capacity(steps + 1);
    let mut max_h = 0.0_f64;
    for k in 0..=steps {
        let t = k as f64 / steps as f64;
        let zt = z_start + rise * t;
        zs.push(zt);
        let zb = match solid_base_z {
            Some(bz) => bz.min(zt),
            None => zt - thick_vert,
        };
        let h = zt - zb;
        max_h = max_h.max(h);
        let bli = verts.len() as u32;
        verts.push([left_pts[k][0], left_pts[k][1], zb]);
        let bri = verts.len() as u32;
        verts.push([right_pts[k][0], right_pts[k][1], zb]);
        bl.push(bli);
        br.push(bri);
        if h < 1e-4 {
            tl.push(bli);
            tr.push(bri);
        } else {
            let tli = verts.len() as u32;
            verts.push([left_pts[k][0], left_pts[k][1], zt]);
            let tri = verts.len() as u32;
            verts.push([right_pts[k][0], right_pts[k][1], zt]);
            tl.push(tli);
            tr.push(tri);
        }
    }
    if max_h < 1e-3 {
        return None;
    }

    let mut tris: Vec<[u32; 3]> = Vec::with_capacity(steps * 8 + 4);
    for k in 0..steps {
        // Top (+Z)
        tris.push([tl[k], tr[k], tr[k + 1]]);
        tris.push([tl[k], tr[k + 1], tl[k + 1]]);
        // Bottom (-Z)
        tris.push([br[k], bl[k], bl[k + 1]]);
        tris.push([br[k], bl[k + 1], br[k + 1]]);
        // Left side
        if bl[k] != tl[k] && bl[k + 1] != tl[k + 1] {
            tris.push([bl[k], tl[k], tl[k + 1]]);
            tris.push([bl[k], tl[k + 1], bl[k + 1]]);
        } else if bl[k] == tl[k] && bl[k + 1] != tl[k + 1] {
            tris.push([bl[k], tl[k + 1], bl[k + 1]]);
        } else if bl[k] != tl[k] && bl[k + 1] == tl[k + 1] {
            tris.push([bl[k], tl[k], bl[k + 1]]);
        }
        // Right side
        if br[k] != tr[k] && br[k + 1] != tr[k + 1] {
            tris.push([tr[k], br[k], br[k + 1]]);
            tris.push([tr[k], br[k + 1], tr[k + 1]]);
        } else if br[k] == tr[k] && br[k + 1] != tr[k + 1] {
            tris.push([br[k], br[k + 1], tr[k + 1]]);
        } else if br[k] != tr[k] && br[k + 1] == tr[k + 1] {
            tris.push([tr[k], br[k], br[k + 1]]);
        }
    }
    // Start cap (outward normal -dir)
    if bl[0] != tl[0] {
        tris.push([bl[0], br[0], tr[0]]);
        tris.push([bl[0], tr[0], tl[0]]);
    }
    // End cap (outward normal +dir)
    if bl[steps] != tl[steps] {
        tris.push([br[steps], bl[steps], tl[steps]]);
        tris.push([br[steps], tl[steps], tr[steps]]);
    }

    let mut flights = Vec::with_capacity(steps);
    for k in 0..steps {
        flights.push(HostFlightSegment {
            p0: [mid_pts[k][0], mid_pts[k][1], zs[k]],
            p1: [mid_pts[k + 1][0], mid_pts[k + 1][1], zs[k + 1]],
            width_mm,
        });
    }
    Some(((verts, tris), flights))
}

pub(super) fn resolve_ramp_parts(
    el: &Value,
    scale: f64,
    level_z: &HashMap<String, f64>,
) -> (Vec<RawMesh>, Vec<HostFlightSegment>) {
    let defs = geometry_defaults();
    let width_mm = positive_f64(el.get("width"))
        .map(|v| v * scale)
        .unwrap_or(defs.ramp_width_mm);
    let thick_mm = positive_f64(el.get("thickness"))
        .map(|v| v * scale)
        .unwrap_or(defs.ramp_thickness_mm);
    let solid = el.get("solid").and_then(Value::as_bool).unwrap_or(false);
    let slope = positive_f64(el.get("slope")).unwrap_or(defs.ramp_default_slope);

    let fallback_z = el
        .get("curve")
        .and_then(|c| parse_curve_endpoints(c, scale))
        .map(|(p0, _)| p0[2])
        .or_else(|| el.get("start").and_then(|p| parse_pt2_or_pt3_xy(p, scale)).and_then(|(_, z)| z));
    let base_z = if el.get("base_offset").is_none() {
        fallback_z.unwrap_or_else(|| resolve_element_base_z_mm(el, scale, level_z, None))
    } else {
        resolve_element_base_z_mm(el, scale, level_z, fallback_z)
    };
    let solid_base_z = solid.then_some(base_z);

    let explicit_height = || -> Option<f64> {
        if let Some(top_lvl) = el.get("top_level").and_then(Value::as_str) {
            if let Some(&tz) = level_z.get(&top_lvl.trim().to_lowercase()) {
                let top_off = el
                    .get("top_offset")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0)
                    * scale;
                let dh = (tz + top_off) - base_z;
                if dh > 10.0 {
                    return Some(dh);
                }
            }
        }
        positive_f64(el.get("height")).map(|h| h * scale)
    };

    let parse_arc_curve = |curve_val: &Value| -> Option<([f64; 3], [f64; 3], [f64; 3])> {
        let ct = curve_val
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("line");
        if !ct.eq_ignore_ascii_case("arc") {
            return None;
        }
        let p0 = parse_pt3(curve_val.get("start")?, scale)?;
        let pm = parse_pt3(curve_val.get("mid")?, scale)?;
        let p1 = parse_pt3(curve_val.get("end")?, scale)?;
        Some((p0, pm, p1))
    };

    let mut meshes = Vec::new();
    let mut flights = Vec::new();

    if let Some(runs) = el.get("runs").and_then(Value::as_array).filter(|a| !a.is_empty()) {
        let mut total_len = 0.0;
        let mut run_lens = Vec::with_capacity(runs.len());
        for run in runs {
            let l = run
                .get("curve")
                .and_then(parse_arc_curve)
                .and_then(|(p0, pm, p1)| {
                    fit_arc_2d([p0[0], p0[1]], [pm[0], pm[1]], [p1[0], p1[1]])
                        .map(|a| a.radius * a.sweep.abs())
                })
                .or_else(|| {
                    run.get("curve")
                        .and_then(|c| parse_curve_endpoints(c, scale))
                        .map(|(p0, p1)| (p1[0] - p0[0]).hypot(p1[1] - p0[1]))
                })
                .or_else(|| {
                    let (s, _) = parse_pt2_or_pt3_xy(run.get("start")?, scale)?;
                    let (e, _) = parse_pt2_or_pt3_xy(run.get("end")?, scale)?;
                    Some((e[0] - s[0]).hypot(e[1] - s[1]))
                })
                .unwrap_or(1000.0);
            run_lens.push(l);
            total_len += l;
        }
        let total_h = explicit_height().unwrap_or(total_len * slope);
        let mut cur_z = base_z;
        let mut run_top_zs = Vec::with_capacity(runs.len());

        for (ri, run) in runs.iter().enumerate() {
            let default_dh = if total_len > 1.0 {
                total_h * (run_lens[ri] / total_len)
            } else {
                total_h / runs.len() as f64
            };
            let run_start_pt = run
                .get("curve")
                .and_then(|c| parse_curve_endpoints(c, scale))
                .map(|(p0, _)| p0)
                .or_else(|| {
                    let (s, sz) = parse_pt2_or_pt3_xy(run.get("start")?, scale)?;
                    Some([s[0], s[1], sz.unwrap_or(cur_z)])
                });
            let run_end_pt = run
                .get("curve")
                .and_then(|c| parse_curve_endpoints(c, scale))
                .map(|(_, p1)| p1)
                .or_else(|| {
                    let (e, ez) = parse_pt2_or_pt3_xy(run.get("end")?, scale)?;
                    Some([e[0], e[1], ez.unwrap_or(cur_z)])
                });
            let z0 = run
                .get("base_elevation")
                .and_then(Value::as_f64)
                .map(|v| v * scale)
                .or_else(|| {
                    run.get("start")
                        .and_then(|v| parse_pt2_or_pt3_xy(v, scale))
                        .and_then(|(_, sz)| sz)
                })
                .unwrap_or(cur_z);
            let explicit_run_dh = run
                .get("height")
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite() && v.abs() > 1e-6)
                .map(|v| v * scale)
                .or_else(|| {
                    positive_f64(run.get("slope")).map(|rs| run_lens[ri] * rs)
                })
                .or_else(|| {
                    let (p0, p1) = (run_start_pt?, run_end_pt?);
                    let dz = p1[2] - p0[2];
                    (dz.abs() > 1e-3).then_some(dz)
                });
            let z1 = z0 + explicit_run_dh.unwrap_or(default_dh);
            cur_z = z1;
            run_top_zs.push(z1);

            let rw = positive_f64(run.get("width"))
                .map(|v| v * scale)
                .unwrap_or(width_mm);
            let rtype = run
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("straight");

            if rtype.eq_ignore_ascii_case("sketched")
                || run.get("boundary").and_then(Value::as_array).is_some()
            {
                if let Some(bnd) = run.get("boundary").and_then(Value::as_array) {
                    let (pts_xy, _) = extract_curve_loop_xy(bnd, scale);
                    if pts_xy.len() >= 3 {
                        let (a0, a1) = match (run_start_pt, run_end_pt) {
                            (Some(s), Some(e)) => ([s[0], s[1]], [e[0], e[1]]),
                            _ => {
                                let mut mn = [f64::INFINITY; 2];
                                let mut mx = [f64::NEG_INFINITY; 2];
                                for p in &pts_xy {
                                    mn[0] = mn[0].min(p[0]);
                                    mn[1] = mn[1].min(p[1]);
                                    mx[0] = mx[0].max(p[0]);
                                    mx[1] = mx[1].max(p[1]);
                                }
                                if (mx[0] - mn[0]) >= (mx[1] - mn[1]) {
                                    ([mn[0], 0.5 * (mn[1] + mx[1])], [mx[0], 0.5 * (mn[1] + mx[1])])
                                } else {
                                    ([0.5 * (mn[0] + mx[0]), mn[1]], [0.5 * (mn[0] + mx[0]), mx[1]])
                                }
                            }
                        };
                        let dx = a1[0] - a0[0];
                        let dy = a1[1] - a0[1];
                        let len = dx.hypot(dy).max(1.0);
                        let len2 = (dx * dx + dy * dy).max(1.0);
                        let rise = z1 - z0;
                        let cos_pitch = len / len.hypot(rise);
                        let thick_vert =
                            (thick_mm / cos_pitch.max(0.35)).min(thick_mm * 2.5);
                        if let Some(m) = sloped_extruded_polygon_with_base(
                            &pts_xy,
                            |p| {
                                let t = (((p[0] - a0[0]) * dx + (p[1] - a0[1]) * dy) / len2)
                                    .clamp(0.0, 1.0);
                                z0 + t * rise
                            },
                            thick_vert,
                            solid_base_z,
                        ) {
                            meshes.push(m);
                            flights.push(HostFlightSegment {
                                p0: [a0[0], a0[1], z0],
                                p1: [a1[0], a1[1], z1],
                                width_mm: rw,
                            });
                        }
                    }
                }
            } else if let Some((p0, pm, p1)) = run.get("curve").and_then(parse_arc_curve) {
                if let Some((m, segs)) = build_curved_ramp_run_mesh(
                    [p0[0], p0[1]],
                    [pm[0], pm[1]],
                    [p1[0], p1[1]],
                    z0,
                    z1,
                    rw,
                    thick_mm,
                    solid_base_z,
                ) {
                    meshes.push(m);
                    flights.extend(segs);
                }
            } else if let (Some(p0), Some(p1)) = (run_start_pt, run_end_pt) {
                if let Some((m, f)) = build_straight_ramp_run_mesh(
                    [p0[0], p0[1]],
                    [p1[0], p1[1]],
                    z0,
                    z1,
                    rw,
                    thick_mm,
                    solid_base_z,
                ) {
                    meshes.push(m);
                    flights.push(f);
                }
            }
        }

        if let Some(landings) = el.get("landings").and_then(Value::as_array) {
            for (li, landing) in landings.iter().enumerate() {
                if let Some(bnd) = landing.get("boundary").and_then(Value::as_array) {
                    let (pts_xy, bnd_z) = extract_curve_loop_xy(bnd, scale);
                    if pts_xy.len() >= 3 {
                        let elev = landing
                            .get("elevation")
                            .and_then(Value::as_f64)
                            .map(|v| v * scale)
                            .or_else(|| run_top_zs.get(li).copied())
                            .or(bnd_z)
                            .unwrap_or(base_z + total_h * 0.5);
                        let lt = positive_f64(landing.get("thickness"))
                            .map(|v| v * scale)
                            .unwrap_or(thick_mm);
                        let z_bot = if solid {
                            base_z
                        } else {
                            elev - lt
                        };
                        if elev - z_bot > 1e-3 {
                            if let Some(m) =
                                extruded_polygon_prism_with_holes(&pts_xy, &[], z_bot, elev)
                            {
                                meshes.push(m);
                            }
                        }
                    }
                }
            }
        }
    } else if let Some(bnd) = el.get("boundary").and_then(Value::as_array) {
        let (pts_xy, bnd_z) = extract_curve_loop_xy(bnd, scale);
        if pts_xy.len() >= 3 {
            let z0 = resolve_element_base_z_mm(el, scale, level_z, bnd_z);
            let arrow = el
                .get("slope_arrow")
                .and_then(|c| parse_curve_endpoints(c, scale));
            let (a0, a1, rise) = if let Some((p0, p1)) = arrow {
                let len = (p1[0] - p0[0]).hypot(p1[1] - p0[1]).max(1.0);
                let dz = if (p1[2] - p0[2]).abs() > 1.0 {
                    p1[2] - p0[2]
                } else {
                    explicit_height().unwrap_or(len * slope)
                };
                ([p0[0], p0[1]], [p1[0], p1[1]], dz)
            } else {
                let mut mn = [f64::INFINITY; 2];
                let mut mx = [f64::NEG_INFINITY; 2];
                for p in &pts_xy {
                    mn[0] = mn[0].min(p[0]);
                    mn[1] = mn[1].min(p[1]);
                    mx[0] = mx[0].max(p[0]);
                    mx[1] = mx[1].max(p[1]);
                }
                let (s, e) = if (mx[0] - mn[0]) >= (mx[1] - mn[1]) {
                    ([mn[0], 0.5 * (mn[1] + mx[1])], [mx[0], 0.5 * (mn[1] + mx[1])])
                } else {
                    ([0.5 * (mn[0] + mx[0]), mn[1]], [0.5 * (mn[0] + mx[0]), mx[1]])
                };
                let len = (e[0] - s[0]).hypot(e[1] - s[1]).max(1.0);
                let dz = explicit_height().unwrap_or(len * slope);
                (s, e, dz)
            };
            let dx = a1[0] - a0[0];
            let dy = a1[1] - a0[1];
            let len = dx.hypot(dy).max(1.0);
            let len2 = (dx * dx + dy * dy).max(1.0);
            let cos_pitch = len / len.hypot(rise);
            let thick_vert = (thick_mm / cos_pitch.max(0.35)).min(thick_mm * 2.5);
            if let Some(m) = sloped_extruded_polygon_with_base(
                &pts_xy,
                |p| {
                    let t = (((p[0] - a0[0]) * dx + (p[1] - a0[1]) * dy) / len2).clamp(0.0, 1.0);
                    z0 + t * rise
                },
                thick_vert,
                solid_base_z,
            ) {
                meshes.push(m);
                flights.push(HostFlightSegment {
                    p0: [a0[0], a0[1], z0],
                    p1: [a1[0], a1[1], z0 + rise],
                    width_mm,
                });
            }
        }
    } else if let Some((p0, pm, p1)) = el.get("curve").and_then(parse_arc_curve) {
        let arc_len = fit_arc_2d([p0[0], p0[1]], [pm[0], pm[1]], [p1[0], p1[1]])
            .map(|a| a.radius * a.sweep.abs())
            .unwrap_or_else(|| (p1[0] - p0[0]).hypot(p1[1] - p0[1]).max(1.0));
        let z0 = base_z;
        let rise = if (p1[2] - p0[2]).abs() > 1.0 {
            p1[2] - p0[2]
        } else {
            explicit_height().unwrap_or(arc_len * slope)
        };
        if let Some((m, segs)) = build_curved_ramp_run_mesh(
            [p0[0], p0[1]],
            [pm[0], pm[1]],
            [p1[0], p1[1]],
            z0,
            z0 + rise,
            width_mm,
            thick_mm,
            solid_base_z,
        ) {
            meshes.push(m);
            flights.extend(segs);
        }
    } else if let Some((p0, p1)) = el.get("curve").and_then(|c| parse_curve_endpoints(c, scale)) {
        let len = (p1[0] - p0[0]).hypot(p1[1] - p0[1]).max(1.0);
        let z0 = base_z;
        let rise = if (p1[2] - p0[2]).abs() > 1.0 {
            p1[2] - p0[2]
        } else {
            explicit_height().unwrap_or(len * slope)
        };
        if let Some((m, f)) = build_straight_ramp_run_mesh(
            [p0[0], p0[1]],
            [p1[0], p1[1]],
            z0,
            z0 + rise,
            width_mm,
            thick_mm,
            solid_base_z,
        ) {
            meshes.push(m);
            flights.push(f);
        }
    } else if let Some((s, _)) = el.get("start").and_then(|v| parse_pt2_or_pt3_xy(v, scale)) {
        let rise = explicit_height().unwrap_or(600.0);
        let end_xy = el
            .get("end")
            .and_then(|v| parse_pt2_or_pt3_xy(v, scale))
            .map(|(p, _)| p)
            .unwrap_or_else(|| {
                let ang_deg = el
                    .get("angle_deg")
                    .or_else(|| el.get("angle"))
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                let len = positive_f64(el.get("length"))
                    .map(|v| v * scale)
                    // Non-zero slope/length guard only; do not inflate short threshold ramps to 500 mm.
                    .unwrap_or_else(|| (rise / slope.max(1e-4)).max(1.0));
                let (sa, ca) = ang_deg.to_radians().sin_cos();
                [s[0] + len * ca, s[1] + len * sa]
            });
        if let Some((m, f)) = build_straight_ramp_run_mesh(
            s,
            end_xy,
            base_z,
            base_z + rise,
            width_mm,
            thick_mm,
            solid_base_z,
        ) {
            meshes.push(m);
            flights.push(f);
        }
    }

    (meshes, flights)
}

/// Build a watertight, outward-oriented 3D mesh for a `ramp` element (sloped runs/boundary + landings).
pub fn build_ramp_mesh(
    el: &Value,
    scale: f64,
    level_z: &HashMap<String, f64>,
) -> Option<RawMesh> {
    let (meshes, _) = resolve_ramp_parts(el, scale, level_z);
    merge_raw_meshes(meshes)
}
