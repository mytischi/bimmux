//! Native watertight stair and railing mesh builders plus shared stair/ramp helpers.

use bimmux_ir::defaults::geometry_defaults;
use serde_json::Value;
use std::collections::HashMap;

use super::curves::{extract_curve_loop_xy, fit_arc_2d, parse_curve_endpoints, parse_pt3};
use super::dimensions::{positive_f64, resolve_constrained_height_mm};
use super::polygon::{
    extruded_polygon_prism_with_holes, merge_raw_meshes, triangulate_polygon_2d_with_holes,
};
use super::ramps::resolve_ramp_parts;
use super::RawMesh;

// ---------------------------------------------------------------------------
// Native Stair, Ramp, and Railing Watertight Mesh Builders
// ---------------------------------------------------------------------------

/// Centerline segment of a stair or ramp flight in mm, used for hosted railing derivation.
#[derive(Debug, Clone)]
pub struct HostFlightSegment {
    pub p0: [f64; 3],
    pub p1: [f64; 3],
    pub width_mm: f64,
}

/// Extrude a 2D `(s, z)` side-profile polygon across lateral offset `q in [q_min, q_max]`
/// along a horizontal run starting at `origin_xy` with unit direction `dir_xy`.
///
/// The basis `(e_s, e_z, -e_n)` has determinant `+1`, so the output inherits the exact
/// watertight, outward-oriented winding of `extruded_polygon_prism_with_holes`.
pub(super) fn extrude_sz_profile_along_run(
    profile_sz: &[[f64; 2]],
    origin_xy: [f64; 2],
    dir_xy: [f64; 2],
    q_min: f64,
    q_max: f64,
) -> Option<RawMesh> {
    let (verts_szq, tris) = extruded_polygon_prism_with_holes(profile_sz, &[], q_min, q_max)?;
    let verts = verts_szq
        .into_iter()
        .map(|[s, z, q]| {
            [
                origin_xy[0] + s * dir_xy[0] + q * dir_xy[1],
                origin_xy[1] + s * dir_xy[1] - q * dir_xy[0],
                z,
            ]
        })
        .collect();
    Some((verts, tris))
}

/// Build a watertight sloped slab prism over a 2D footprint where the top face elevation
/// is given by `z_top(xy)` and the soffit either lies `thickness_mm` below it (`solid_base_z = None`)
/// or rests flat on `base_z` (`solid_base_z = Some(base_z)`).
pub(super) fn sloped_extruded_polygon_with_base(
    outer_xy: &[[f64; 2]],
    z_top: impl Fn([f64; 2]) -> f64,
    thickness_mm: f64,
    solid_base_z: Option<f64>,
) -> Option<RawMesh> {
    if solid_base_z.is_none() && thickness_mm < 1e-3 {
        return None;
    }
    let (pts, tris_2d) = triangulate_polygon_2d_with_holes(outer_xy, &[])?;
    let n = pts.len();
    if n < 3 || tris_2d.is_empty() {
        return None;
    }
    if let Some(base_z) = solid_base_z {
        let mut verts = Vec::with_capacity(n * 2);
        let mut bot_idx = Vec::with_capacity(n);
        let mut top_idx = Vec::with_capacity(n);
        let mut max_h = 0.0_f64;
        for &p in &pts {
            let zt = z_top(p).max(base_z);
            let h = zt - base_z;
            max_h = max_h.max(h);
            let bi = verts.len() as u32;
            verts.push([p[0], p[1], base_z]);
            bot_idx.push(bi);
            if h < 1e-4 {
                top_idx.push(bi);
            } else {
                let ti = verts.len() as u32;
                verts.push([p[0], p[1], zt]);
                top_idx.push(ti);
            }
        }
        if max_h < 1e-3 {
            return None;
        }
        let mut tris = Vec::with_capacity(tris_2d.len() * 2 + n * 2);
        for &[a, b, c] in &tris_2d {
            let (ba, bb, bc) = (bot_idx[a as usize], bot_idx[b as usize], bot_idx[c as usize]);
            tris.push([ba, bc, bb]);
        }
        for &[a, b, c] in &tris_2d {
            let (ta, tb, tc) = (top_idx[a as usize], top_idx[b as usize], top_idx[c as usize]);
            tris.push([ta, tb, tc]);
        }
        for i in 0..n {
            let j = (i + 1) % n;
            let (b0, b1) = (bot_idx[i], bot_idx[j]);
            let (t0, t1) = (top_idx[i], top_idx[j]);
            if b0 != t0 && b1 != t1 {
                tris.push([b0, b1, t1]);
                tris.push([b0, t1, t0]);
            } else if b0 == t0 && b1 != t1 {
                tris.push([b0, b1, t1]);
            } else if b0 != t0 && b1 == t1 {
                tris.push([b0, b1, t0]);
            }
        }
        return Some((verts, tris));
    }
    let mut verts = Vec::with_capacity(n * 2);
    for &p in &pts {
        let zt = z_top(p);
        verts.push([p[0], p[1], zt - thickness_mm]);
    }
    for &p in &pts {
        let zt = z_top(p);
        verts.push([p[0], p[1], zt]);
    }
    let nu = n as u32;
    let mut tris = Vec::with_capacity(tris_2d.len() * 2 + n * 2);
    for &[a, b, c] in &tris_2d {
        tris.push([a, c, b]);
    }
    for &[a, b, c] in &tris_2d {
        tris.push([nu + a, nu + b, nu + c]);
    }
    for i in 0..n {
        let j = (i + 1) % n;
        let b0 = i as u32;
        let b1 = j as u32;
        let t0 = nu + b0;
        let t1 = nu + b1;
        tris.push([b0, b1, t1]);
        tris.push([b0, t1, t0]);
    }
    Some((verts, tris))
}

/// Build a watertight sloped slab prism over a 2D footprint where the top face elevation
/// is given by `z_top(xy)` and the soffit lies `thickness_mm` below it.
fn sloped_extruded_polygon(
    outer_xy: &[[f64; 2]],
    z_top: impl Fn([f64; 2]) -> f64,
    thickness_mm: f64,
) -> Option<RawMesh> {
    sloped_extruded_polygon_with_base(outer_xy, z_top, thickness_mm, None)
}

pub(super) fn parse_pt2_or_pt3_xy(v: &Value, scale: f64) -> Option<([f64; 2], Option<f64>)> {
    let arr = v.as_array()?;
    if arr.len() < 2 {
        return None;
    }
    let x = arr[0].as_f64()? * scale;
    let y = arr[1].as_f64()? * scale;
    if !x.is_finite() || !y.is_finite() {
        return None;
    }
    let z = arr
        .get(2)
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite())
        .map(|n| n * scale);
    Some(([x, y], z))
}

pub(super) fn resolve_element_base_z_mm(
    el: &Value,
    scale: f64,
    level_z: &HashMap<String, f64>,
    fallback_z: Option<f64>,
) -> f64 {
    let lvl = el.get("level").and_then(Value::as_str).unwrap_or("");
    let base_off = el
        .get("base_offset")
        .and_then(Value::as_f64)
        .unwrap_or(0.0)
        * scale;
    if !lvl.is_empty() {
        if let Some(&lz) = level_z.get(&lvl.to_lowercase()) {
            return lz + base_off;
        }
    }
    fallback_z.unwrap_or(0.0) + base_off
}

fn justification_lateral_shift_left(just: &str, width: f64) -> f64 {
    match just.trim().to_ascii_lowercase().as_str() {
        "left" => -0.5 * width,
        "right" => 0.5 * width,
        _ => 0.0,
    }
}

/// Build a single watertight stepped stair run prism with inclined waist soffit.
#[allow(clippy::too_many_arguments)]
fn build_straight_stair_run_mesh(
    start_xy: [f64; 2],
    end_xy: [f64; 2],
    z_start: f64,
    z_end: f64,
    width_mm: f64,
    riser_count: usize,
    waist_mm: f64,
    justification: &str,
) -> Option<(RawMesh, HostFlightSegment)> {
    let dx = end_xy[0] - start_xy[0];
    let dy = end_xy[1] - start_xy[1];
    let len = dx.hypot(dy);
    let rise = z_end - z_start;
    if len < 1.0 || width_mm < 1.0 || rise.abs() < 1.0 {
        return None;
    }
    let dir = [dx / len, dy / len];
    let left_n = [-dir[1], dir[0]];
    let shift = justification_lateral_shift_left(justification, width_mm);
    let c0 = [start_xy[0] + shift * left_n[0], start_xy[1] + shift * left_n[1]];
    let c1 = [end_xy[0] + shift * left_n[0], end_xy[1] + shift * left_n[1]];

    let n = riser_count.clamp(1, 200);
    let dr = rise / n as f64;
    // A flight of N risers has N-1 treads: the top (N-th) riser meets the landing or upper floor
    // with no solid tread drawn at z_end (both BIMCraft and Revit end-with-riser default).
    // For a degenerate 1-riser run, fall back to 1 tread spanning z_start..z_end.
    let n_treads = if n > 1 { n - 1 } else { 1 };
    let body_rise = dr * n_treads as f64;
    let z_body_top = z_start + body_rise;
    let dt = len / n_treads as f64;
    let cos_pitch = len / len.hypot(body_rise);
    // Numerical guard only: keep waist > 0 and bound vertical projection on steep pitches (cos >= 0.35).
    let waist_eff = waist_mm.max(1.0);
    let waist_vert = (waist_eff / cos_pitch.max(0.35)).min(waist_eff * 2.8);

    let mut profile: Vec<[f64; 2]> = Vec::with_capacity(n_treads * 2 + 4);
    if rise > 0.0 {
        profile.push([0.0, z_start]);
        for k in 0..n_treads {
            let s0 = k as f64 * dt;
            let s1 = (k + 1) as f64 * dt;
            let z_tread = z_start + (k + 1) as f64 * dr;
            profile.push([s0, z_tread]);
            profile.push([s1, z_tread]);
        }
        let s_foot = waist_vert * (len / body_rise);
        if s_foot < len - 1.0 {
            let z_top_soffit = (z_body_top - waist_vert).max(z_start + 1.0);
            profile.push([len, z_top_soffit]);
            profile.push([s_foot, z_start]);
        } else {
            profile.push([len, z_start]);
        }
    } else {
        // Descending run fallback: clean sloped slab prism
        profile.push([0.0, z_start]);
        profile.push([len, z_end]);
        profile.push([len, z_end - waist_vert]);
        profile.push([0.0, z_start - waist_vert]);
    }

    let hw = width_mm * 0.5;
    let mesh = extrude_sz_profile_along_run(&profile, c0, dir, -hw, hw)?;
    let flight = HostFlightSegment {
        p0: [c0[0], c0[1], z_start],
        p1: [c1[0], c1[1], z_end],
        width_mm,
    };
    Some((mesh, flight))
}

fn resolve_stair_parts(
    el: &Value,
    scale: f64,
    level_z: &HashMap<String, f64>,
) -> (Vec<RawMesh>, Vec<HostFlightSegment>) {
    let defs = geometry_defaults();
    let default_width = positive_f64(el.get("width"))
        .map(|v| v * scale)
        .unwrap_or(defs.stair_width_mm);
    let default_tread = positive_f64(el.get("tread_depth"))
        .map(|v| v * scale)
        .unwrap_or(defs.stair_tread_depth_mm);
    let waist_mm = positive_f64(el.get("waist_thickness"))
        .map(|v| v * scale)
        .unwrap_or(defs.stair_waist_mm);

    let first_run_z = el
        .get("runs")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(|r| {
            r.get("base_elevation")
                .and_then(Value::as_f64)
                .map(|z| z * scale)
                .or_else(|| r.get("start").and_then(|p| parse_pt2_or_pt3_xy(p, scale)).and_then(|(_, z)| z))
        })
        .or_else(|| el.get("start").and_then(|p| parse_pt2_or_pt3_xy(p, scale)).and_then(|(_, z)| z));

    let base_z = resolve_element_base_z_mm(el, scale, level_z, first_run_z);
    let total_height = resolve_constrained_height_mm(
        el,
        base_z,
        level_z,
        scale,
        defs.wall_default_height_mm,
    )
    .abs();

    let total_risers_opt = el
        .get("riser_count")
        .and_then(Value::as_u64)
        .filter(|&n| n >= 1)
        .map(|n| n as usize);

    let mut meshes = Vec::new();
    let mut flights = Vec::new();

    if let Some(runs) = el.get("runs").and_then(Value::as_array).filter(|a| !a.is_empty()) {
        // Compute proportional weights across runs when base_elevation is not specified on every run
        let mut weights: Vec<f64> = Vec::with_capacity(runs.len());
        for run in runs {
            let w = run
                .get("riser_count")
                .and_then(Value::as_f64)
                .filter(|&v| v > 0.0)
                .or_else(|| {
                    let (s, _) = parse_pt2_or_pt3_xy(run.get("start")?, scale)?;
                    let (e, _) = parse_pt2_or_pt3_xy(run.get("end")?, scale)?;
                    let l = (e[0] - s[0]).hypot(e[1] - s[1]);
                    // Non-zero denominator for proportional run weighting when riser_count is omitted.
                    (l > 1.0).then_some(l / default_tread.max(1.0))
                })
                .unwrap_or(1.0);
            weights.push(w);
        }
        let weight_sum: f64 = weights.iter().sum::<f64>().max(1e-6);
        let mut cur_z = base_z;
        let mut run_top_zs: Vec<f64> = Vec::with_capacity(runs.len());

        for (ri, run) in runs.iter().enumerate() {
            let rtype = run
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("straight")
                .to_ascii_lowercase();
            let run_rise = total_height * (weights[ri] / weight_sum);
            let run_z0 = run
                .get("base_elevation")
                .and_then(Value::as_f64)
                .map(|z| z * scale)
                .unwrap_or(cur_z);
            let run_z1 = if ri + 1 == runs.len() {
                // Degeneracy guard if an earlier run's explicit base_elevation overshoots total_height.
                (base_z + total_height).max(run_z0 + 1.0)
            } else {
                run_z0 + run_rise
            };
            cur_z = run_z1;
            run_top_zs.push(run_z1);

            if rtype == "sketched" {
                if let Some(bnd) = run.get("boundary").and_then(Value::as_array) {
                    let (pts_xy, _) = extract_curve_loop_xy(bnd, scale);
                    if pts_xy.len() >= 3 {
                        let path_pts = run
                            .get("path")
                            .and_then(Value::as_array)
                            .and_then(|p| {
                                let (s, _) = parse_curve_endpoints(p.first()?, scale)?;
                                let (_, e) = parse_curve_endpoints(p.last()?, scale)?;
                                Some(([s[0], s[1]], [e[0], e[1]]))
                            });
                        let (a0, a1) = path_pts.unwrap_or_else(|| {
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
                        });
                        let dx = a1[0] - a0[0];
                        let dy = a1[1] - a0[1];
                        let len2 = (dx * dx + dy * dy).max(1.0);
                        if let Some(m) = sloped_extruded_polygon(
                            &pts_xy,
                            |p| {
                                let t = (((p[0] - a0[0]) * dx + (p[1] - a0[1]) * dy) / len2)
                                    .clamp(0.0, 1.0);
                                run_z0 + t * (run_z1 - run_z0)
                            },
                            waist_mm,
                        ) {
                            meshes.push(m);
                            flights.push(HostFlightSegment {
                                p0: [a0[0], a0[1], run_z0],
                                p1: [a1[0], a1[1], run_z1],
                                width_mm: positive_f64(run.get("width"))
                                    .map(|v| v * scale)
                                    .unwrap_or(default_width),
                            });
                        }
                    }
                }
            } else if let (Some((s, _)), Some((e, _))) = (
                run.get("start").and_then(|v| parse_pt2_or_pt3_xy(v, scale)),
                run.get("end").and_then(|v| parse_pt2_or_pt3_xy(v, scale)),
            ) {
                let w = positive_f64(run.get("width"))
                    .map(|v| v * scale)
                    .unwrap_or(default_width);
                let just = run
                    .get("justification")
                    .and_then(Value::as_str)
                    .unwrap_or("center");
                let r_cnt = run
                    .get("riser_count")
                    .and_then(Value::as_u64)
                    .filter(|&n| n >= 1)
                    .map(|n| n as usize)
                    .unwrap_or_else(|| {
                        ((run_z1 - run_z0).abs() / defs.stair_riser_height_mm)
                            .round()
                            .max(1.0) as usize
                    });
                if let Some((m, f)) = build_straight_stair_run_mesh(
                    s, e, run_z0, run_z1, w, r_cnt, waist_mm, just,
                ) {
                    meshes.push(m);
                    flights.push(f);
                }
            }
        }

        // Landings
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
                            .unwrap_or(base_z + total_height * 0.5);
                        let thick = positive_f64(landing.get("thickness"))
                            .map(|v| v * scale)
                            .unwrap_or(waist_mm);
                        if let Some(m) =
                            extruded_polygon_prism_with_holes(&pts_xy, &[], elev - thick, elev)
                        {
                            meshes.push(m);
                        }
                    }
                }
            }
        }
    } else if let Some((s, _)) = el.get("start").and_then(|v| parse_pt2_or_pt3_xy(v, scale)) {
        let riser_count = total_risers_opt.unwrap_or_else(|| {
            (total_height / defs.stair_riser_height_mm)
                .round()
                .max(1.0) as usize
        });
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
                    .unwrap_or_else(|| riser_count.saturating_sub(1).max(1) as f64 * default_tread);
                let (sa, ca) = ang_deg.to_radians().sin_cos();
                [s[0] + len * ca, s[1] + len * sa]
            });
        let just = el
            .get("justification")
            .and_then(Value::as_str)
            .unwrap_or("center");
        if let Some((m, f)) = build_straight_stair_run_mesh(
            s,
            end_xy,
            base_z,
            base_z + total_height,
            default_width,
            riser_count,
            waist_mm,
            just,
        ) {
            meshes.push(m);
            flights.push(f);
        }
    }

    (meshes, flights)
}

/// Extract resolved 3D centerline flight segments (in mm) for a `stair` or `ramp` element.
pub fn extract_stair_or_ramp_flights(
    el: &Value,
    scale: f64,
    level_z: &HashMap<String, f64>,
) -> Vec<HostFlightSegment> {
    let kind = el
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    match kind.as_str() {
        "stair" => resolve_stair_parts(el, scale, level_z).1,
        "ramp" => resolve_ramp_parts(el, scale, level_z).1,
        _ => Vec::new(),
    }
}

/// Build a watertight, outward-oriented 3D mesh for a `stair` element (stepped runs + landings).
pub fn build_stair_mesh(
    el: &Value,
    scale: f64,
    level_z: &HashMap<String, f64>,
) -> Option<RawMesh> {
    let (meshes, _) = resolve_stair_parts(el, scale, level_z);
    merge_raw_meshes(meshes)
}

/// Build a watertight, outward-oriented 3D mesh for a `railing` element (top handrail, vertical
/// posts, and guard infill panel) along explicit `path` curves or along left/right edges of a
/// hosted `stair` or `ramp`.
pub fn build_railing_mesh(
    el: &Value,
    scale: f64,
    level_z: &HashMap<String, f64>,
    host_flights: Option<&[HostFlightSegment]>,
) -> Option<RawMesh> {
    let defs = geometry_defaults();
    let rail_h = positive_f64(el.get("height"))
        .map(|v| v * scale)
        .or_else(|| positive_f64(el.get("height_mm")))
        .unwrap_or(defs.railing_height_mm);
    // Degeneracy guard for procedural handrail/post/panel cross-section width.
    let rail_t = positive_f64(el.get("thickness_mm"))
        .or_else(|| positive_f64(el.get("thickness")).map(|v| v * scale))
        .unwrap_or(defs.railing_thickness_mm)
        .max(12.0);
    let base_off = el
        .get("base_offset")
        .and_then(Value::as_f64)
        .unwrap_or(0.0)
        * scale;
    let lvl = el.get("level").and_then(Value::as_str).unwrap_or("");
    let lvl_z_opt = (!lvl.is_empty())
        .then(|| level_z.get(&lvl.to_lowercase()).copied())
        .flatten();

    let mut segments: Vec<([f64; 3], [f64; 3])> = Vec::new();
    if let Some(path_arr) = el.get("path").and_then(Value::as_array).filter(|a| !a.is_empty()) {
        for seg in path_arr {
            let ct = seg
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("line")
                .to_ascii_lowercase();
            let shift_z = |p: [f64; 3], both_zero: bool| -> [f64; 3] {
                let z = if both_zero {
                    lvl_z_opt.unwrap_or(p[2]) + base_off
                } else {
                    p[2] + base_off
                };
                [p[0], p[1], z]
            };
            if ct == "arc" {
                if let (Some(p0), Some(pm), Some(p1)) = (
                    seg.get("start").and_then(|v| parse_pt3(v, scale)),
                    seg.get("mid").and_then(|v| parse_pt3(v, scale)),
                    seg.get("end").and_then(|v| parse_pt3(v, scale)),
                ) {
                    let both_zero = p0[2].abs() < 1e-3 && p1[2].abs() < 1e-3 && pm[2].abs() < 1e-3;
                    let a = shift_z(p0, both_zero);
                    let m = shift_z(pm, both_zero);
                    let b = shift_z(p1, both_zero);
                    if let Some(arc) = fit_arc_2d([a[0], a[1]], [m[0], m[1]], [b[0], b[1]]) {
                        let steps = 8usize;
                        let mut prev = a;
                        for k in 1..=steps {
                            let t = k as f64 / steps as f64;
                            let xy = arc.point_at_t(t);
                            let cur = [xy[0], xy[1], a[2] + t * (b[2] - a[2])];
                            segments.push((prev, cur));
                            prev = cur;
                        }
                    } else {
                        segments.push((a, b));
                    }
                }
            } else if let Some((p0, p1)) = parse_curve_endpoints(seg, scale) {
                let both_zero = p0[2].abs() < 1e-3 && p1[2].abs() < 1e-3;
                segments.push((shift_z(p0, both_zero), shift_z(p1, both_zero)));
            }
        }
    } else if let Some(flights) = host_flights {
        let side = el
            .get("side")
            .and_then(Value::as_str)
            .unwrap_or("both")
            .trim()
            .to_ascii_lowercase();
        let want_left = side != "right";
        let want_right = side != "left";
        for fl in flights {
            let dx = fl.p1[0] - fl.p0[0];
            let dy = fl.p1[1] - fl.p0[1];
            let len = dx.hypot(dy);
            if len < 1.0 {
                continue;
            }
            let left_n = [-dy / len, dx / len];
            let offset = (fl.width_mm * 0.5 - rail_t * 0.5).max(0.0);
            if want_left {
                segments.push((
                    [
                        fl.p0[0] + offset * left_n[0],
                        fl.p0[1] + offset * left_n[1],
                        fl.p0[2] + base_off,
                    ],
                    [
                        fl.p1[0] + offset * left_n[0],
                        fl.p1[1] + offset * left_n[1],
                        fl.p1[2] + base_off,
                    ],
                ));
            }
            if want_right {
                segments.push((
                    [
                        fl.p0[0] - offset * left_n[0],
                        fl.p0[1] - offset * left_n[1],
                        fl.p0[2] + base_off,
                    ],
                    [
                        fl.p1[0] - offset * left_n[0],
                        fl.p1[1] - offset * left_n[1],
                        fl.p1[2] + base_off,
                    ],
                ));
            }
        }
    }

    if segments.is_empty() {
        return None;
    }

    // Cap handrail profile height to total rail_h so low railings stay within [0, rail_h].
    let handrail_h = rail_t.clamp(35.0, 75.0).min(rail_h);
    let post_w = (rail_t * 0.75).clamp(24.0, 60.0);
    let panel_t = (rail_t * 0.36).clamp(12.0, 24.0);
    let mut parts: Vec<RawMesh> = Vec::new();

    for (a, b) in segments {
        let dx = b[0] - a[0];
        let dy = b[1] - a[1];
        let len_xy = dx.hypot(dy);
        if len_xy < 1.0 {
            continue;
        }
        let dir = [dx / len_xy, dy / len_xy];
        let left_n = [-dir[1], dir[0]];

        // 1. Top handrail (plumb vertical ends so corners join cleanly)
        let hr_prof = [
            [0.0, a[2] + rail_h - handrail_h],
            [len_xy, b[2] + rail_h - handrail_h],
            [len_xy, b[2] + rail_h],
            [0.0, a[2] + rail_h],
        ];
        if let Some(m) = extrude_sz_profile_along_run(
            &hr_prof,
            [a[0], a[1]],
            dir,
            -rail_t * 0.5,
            rail_t * 0.5,
        ) {
            parts.push(m);
        }

        // 2. Guard infill panel between base clearance (60 mm) and underside of handrail
        let panel_bot = 60.0;
        let panel_top = rail_h - handrail_h;
        if panel_top - panel_bot > 40.0 {
            let panel_prof = [
                [0.0, a[2] + panel_bot],
                [len_xy, b[2] + panel_bot],
                [len_xy, b[2] + panel_top],
                [0.0, a[2] + panel_top],
            ];
            if let Some(m) = extrude_sz_profile_along_run(
                &panel_prof,
                [a[0], a[1]],
                dir,
                -panel_t * 0.5,
                panel_t * 0.5,
            ) {
                parts.push(m);
            }
        }

        // 3. Vertical posts at endpoints and <= 1200 mm intervals (only when space exists under handrail)
        let n_spans = (len_xy / 1200.0).ceil().max(1.0) as usize;
        let hp = post_w * 0.5;
        let post_h = rail_h - handrail_h;
        if post_h > 1.0 {
            for k in 0..=n_spans {
                let t = k as f64 / n_spans as f64;
                let cx = a[0] + t * dx;
                let cy = a[1] + t * dy;
                let cz = a[2] + t * (b[2] - a[2]);
                let footprint = [
                    [cx - hp * dir[0] - hp * left_n[0], cy - hp * dir[1] - hp * left_n[1]],
                    [cx + hp * dir[0] - hp * left_n[0], cy + hp * dir[1] - hp * left_n[1]],
                    [cx + hp * dir[0] + hp * left_n[0], cy + hp * dir[1] + hp * left_n[1]],
                    [cx - hp * dir[0] + hp * left_n[0], cy - hp * dir[1] + hp * left_n[1]],
                ];
                if let Some(m) = extruded_polygon_prism_with_holes(&footprint, &[], cz, cz + post_h) {
                    parts.push(m);
                }
            }
        }
    }

    merge_raw_meshes(parts)
}
