//! 3D planar wall profile loop sampling, local frame construction, and extrusion with openings.

use serde_json::Value;

use super::curves::{fit_arc_2d, parse_curve_endpoints, parse_pt3};
use super::polygon::{
    axis_box, clean_ring_2d, cross2d, dist_sq_2d, extruded_polygon_prism_with_holes,
    point_in_polygon_2d, POLY_DEDUP_EPS_SQ,
};
use super::RawMesh;

// ---------------------------------------------------------------------------
// 3D Planar Wall Profile Loop Sampling, Local Frame & Extrusion with Openings
// ---------------------------------------------------------------------------

#[inline]
fn sub3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
fn dist_sq3(a: [f64; 3], b: [f64; 3]) -> f64 {
    let d = sub3(a, b);
    dot3(d, d)
}

fn normalize3(v: [f64; 3]) -> Option<[f64; 3]> {
    let len = dot3(v, v).sqrt();
    if !len.is_finite() || len < 1e-12 {
        return None;
    }
    Some([v[0] / len, v[1] / len, v[2] / len])
}

/// Sample a 3D circular arc passing through `start -> mid -> end` inclusive.
fn sample_arc_3d(start: [f64; 3], mid: [f64; 3], end: [f64; 3]) -> Vec<[f64; 3]> {
    let ab = sub3(mid, start);
    let ac = sub3(end, start);
    let Some(e1) = normalize3(ab) else {
        return vec![start, end];
    };
    let n = cross3(ab, ac);
    if dot3(n, n) < 1e-12 {
        return vec![start, end];
    }
    let Some(e2) = normalize3(cross3(n, e1)) else {
        return vec![start, end];
    };
    let a2 = [0.0, 0.0];
    let b2 = [dot3(ab, e1), dot3(ab, e2)];
    let c2 = [dot3(ac, e1), dot3(ac, e2)];
    let Some(arc) = fit_arc_2d(a2, b2, c2) else {
        return vec![start, end];
    };
    let steps = ((arc.sweep.abs().to_degrees() / 7.5).ceil() as usize).clamp(8, 48);
    let mut out = Vec::with_capacity(steps + 1);
    out.push(start);
    for step in 1..steps {
        let [u, v] = arc.point_at_t(step as f64 / steps as f64);
        out.push([
            start[0] + u * e1[0] + v * e2[0],
            start[1] + u * e1[1] + v * e2[1],
            start[2] + u * e1[2] + v * e2[2],
        ]);
    }
    out.push(end);
    out
}

/// Evaluate a 3D rational B-spline (NURBS) at parameter `u` via Cox-de Boor.
fn eval_nurbs_3d(
    degree: usize,
    cps: &[[f64; 3]],
    weights: &[f64],
    knots: &[f64],
    u: f64,
) -> Option<[f64; 3]> {
    let n = cps.len();
    if degree == 0 || n <= degree || weights.len() != n || knots.len() != n + degree + 1 {
        return None;
    }
    let u_min = knots[degree];
    let u_max = knots[n];
    let u = u.clamp(u_min, u_max);

    let mut span = degree;
    if u >= u_max - 1e-12 {
        span = n - 1;
    } else {
        for k in degree..n {
            if u >= knots[k] && u < knots[k + 1] {
                span = k;
                break;
            }
        }
    }

    let mut d: Vec<[f64; 4]> = Vec::with_capacity(degree + 1);
    for j in 0..=degree {
        let idx = span + j - degree;
        let cp = cps[idx];
        let w = weights[idx];
        d.push([cp[0] * w, cp[1] * w, cp[2] * w, w]);
    }

    for r in 1..=degree {
        for j in (r..=degree).rev() {
            let i = span + j - degree;
            let k_lo = knots[i];
            let k_hi = knots[i + degree + 1 - r];
            let denom = k_hi - k_lo;
            let alpha = if denom.abs() > 1e-12 {
                (u - k_lo) / denom
            } else {
                0.0
            };
            let prev = d[j - 1];
            let curr = d[j];
            d[j] = [
                prev[0] + (curr[0] - prev[0]) * alpha,
                prev[1] + (curr[1] - prev[1]) * alpha,
                prev[2] + (curr[2] - prev[2]) * alpha,
                prev[3] + (curr[3] - prev[3]) * alpha,
            ];
        }
    }

    let last = d[degree];
    if !last[3].is_finite() || last[3].abs() < 1e-12 {
        return None;
    }
    let p = [last[0] / last[3], last[1] / last[3], last[2] / last[3]];
    if p[0].is_finite() && p[1].is_finite() && p[2].is_finite() {
        Some(p)
    } else {
        None
    }
}

/// Sample a 3D NURBS IR segment into a polyline (inclusive of endpoints).
fn sample_nurbs_3d(seg: &Value, scale: f64) -> Vec<[f64; 3]> {
    let Some(raw_cps) = seg.get("control_points").and_then(Value::as_array) else {
        return Vec::new();
    };
    let cps: Vec<[f64; 3]> = raw_cps.iter().filter_map(|p| parse_pt3(p, scale)).collect();
    if cps.len() < 2 {
        return cps;
    }
    let degree = seg
        .get("degree")
        .and_then(Value::as_u64)
        .map(|d| d as usize)
        .unwrap_or(3)
        .clamp(1, cps.len() - 1);

    let mut knots: Vec<f64> = seg
        .get("knots")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_f64).collect())
        .unwrap_or_default();
    // Support OpenNURBS n + p - 1 convention by padding the redundant end knots.
    if knots.len() + 2 == cps.len() + degree + 1 {
        if let (Some(&first_k), Some(&last_k)) = (knots.first(), knots.last()) {
            let mut padded = Vec::with_capacity(knots.len() + 2);
            padded.push(first_k);
            padded.extend_from_slice(&knots);
            padded.push(last_k);
            knots = padded;
        }
    }

    let weights: Vec<f64> = seg
        .get("weights")
        .and_then(Value::as_array)
        .filter(|arr| arr.len() == cps.len())
        .and_then(|arr| {
            let ws: Option<Vec<f64>> = arr
                .iter()
                .map(|v| v.as_f64().filter(|w| w.is_finite() && *w > 0.0))
                .collect();
            ws
        })
        .unwrap_or_else(|| vec![1.0; cps.len()]);

    if knots.len() == cps.len() + degree + 1
        && knots.windows(2).all(|w| w[0].is_finite() && w[1].is_finite() && w[1] >= w[0])
        && knots[cps.len()] > knots[degree] + 1e-12
    {
        let u_min = knots[degree];
        let u_max = knots[cps.len()];
        let steps = (cps.len() * 4).clamp(8, 48);
        let mut pts = Vec::with_capacity(steps + 1);
        for s in 0..=steps {
            let u = u_min + (u_max - u_min) * (s as f64 / steps as f64);
            if let Some(pt) = eval_nurbs_3d(degree, &cps, &weights, &knots, u) {
                pts.push(pt);
            }
        }
        if pts.len() >= 2 {
            return pts;
        }
    }
    cps
}

/// Sample a single IR curve segment into an ordered 3D polyline (inclusive of start and end).
fn sample_curve_segment_3d(seg: &Value, scale: f64) -> Vec<[f64; 3]> {
    let ct = seg.get("type").and_then(Value::as_str).unwrap_or("");
    match ct {
        "line" => {
            if let (Some(s), Some(e)) = (
                seg.get("start").and_then(|v| parse_pt3(v, scale)),
                seg.get("end").and_then(|v| parse_pt3(v, scale)),
            ) {
                vec![s, e]
            } else {
                Vec::new()
            }
        }
        "arc" => {
            if let (Some(s), Some(e)) = (
                seg.get("start").and_then(|v| parse_pt3(v, scale)),
                seg.get("end").and_then(|v| parse_pt3(v, scale)),
            ) {
                if let Some(m) = seg.get("mid").and_then(|v| parse_pt3(v, scale)) {
                    sample_arc_3d(s, m, e)
                } else {
                    vec![s, e]
                }
            } else {
                Vec::new()
            }
        }
        "nurbs" => sample_nurbs_3d(seg, scale),
        _ => {
            if let Some((s, e)) = parse_curve_endpoints(seg, scale) {
                vec![s, e]
            } else if let Some(p) = parse_pt3(seg, scale) {
                vec![p]
            } else {
                Vec::new()
            }
        }
    }
}

/// Sample a closed 3D IR curve loop (`line`, `arc`, `nurbs`, or raw 3D points) into an ordered
/// list of 3D vertices in mm (with consecutive duplicates and closing duplicate removed).
pub fn extract_curve_loop_3d(segs: &[Value], scale: f64) -> Vec<[f64; 3]> {
    let mut polylines: Vec<Vec<[f64; 3]>> = Vec::with_capacity(segs.len());
    for seg in segs {
        let pts = sample_curve_segment_3d(seg, scale);
        if !pts.is_empty() {
            polylines.push(pts);
        }
    }
    if polylines.is_empty() {
        return Vec::new();
    }

    // Attempt head-to-tail chaining when there are multiple multi-point curve segments.
    let ordered: Vec<Vec<[f64; 3]>> = if polylines.len() >= 2
        && polylines.iter().all(|pl| pl.len() >= 2)
    {
        const SNAP_TOL_SQ: f64 = 2.0 * 2.0; // 2 mm snap tolerance
        let n = polylines.len();
        let mut used = vec![false; n];
        used[0] = true;
        let mut chain = Vec::with_capacity(n);
        let mut tail = polylines[0][polylines[0].len() - 1];
        chain.push(polylines[0].clone());
        let mut chained_ok = true;

        while chain.len() < n {
            let mut best: Option<(usize, bool, f64)> = None;
            for (j, pl) in polylines.iter().enumerate() {
                if used[j] {
                    continue;
                }
                let d_fwd = dist_sq3(pl[0], tail);
                if d_fwd <= SNAP_TOL_SQ && best.is_none_or(|(_, _, bd)| d_fwd < bd) {
                    best = Some((j, false, d_fwd));
                }
                let d_rev = dist_sq3(pl[pl.len() - 1], tail);
                if d_rev <= SNAP_TOL_SQ && best.is_none_or(|(_, _, bd)| d_rev < bd) {
                    best = Some((j, true, d_rev));
                }
            }
            if let Some((j, rev, _)) = best {
                used[j] = true;
                let mut pl = polylines[j].clone();
                if rev {
                    pl.reverse();
                }
                if let Some(&last) = pl.last() {
                    tail = last;
                }
                chain.push(pl);
            } else {
                chained_ok = false;
                break;
            }
        }
        if chained_ok {
            chain
        } else {
            polylines
        }
    } else {
        polylines
    };

    let mut out: Vec<[f64; 3]> = Vec::new();
    let multi = ordered.len() > 1;
    for pl in ordered {
        let take_n = if multi && pl.len() >= 2 {
            pl.len() - 1
        } else {
            pl.len()
        };
        for &p in pl.iter().take(take_n) {
            if !p[0].is_finite() || !p[1].is_finite() || !p[2].is_finite() {
                continue;
            }
            if out
                .last()
                .is_some_and(|&prev| dist_sq3(prev, p) < POLY_DEDUP_EPS_SQ)
            {
                continue;
            }
            out.push(p);
        }
    }
    while out.len() >= 2
        && out
            .last()
            .is_some_and(|&last| dist_sq3(out[0], last) < POLY_DEDUP_EPS_SQ)
    {
        out.pop();
    }
    out
}

/// Parsed 2D local-plane representation of a `wall.profile` 3D closed curve loop
/// plus optional inner opening loops (`wall.profile_openings`).
#[derive(Debug, Clone)]
pub struct WallProfile2d {
    /// World point (mm) corresponding to local `(u=0, v=0, w=0)`.
    pub origin: [f64; 3],
    /// Unit in-plane primary axis (horizontal along the wall for vertical walls).
    pub u_axis: [f64; 3],
    /// Unit in-plane secondary axis (`[0, 0, 1]` for vertical walls).
    pub v_axis: [f64; 3],
    /// Unit plane normal `w_axis = u_axis x v_axis` (`det([u, v, w]) == +1`).
    pub w_axis: [f64; 3],
    /// Cleaned CCW outer polygon in local `(u, v)` coordinates (mm).
    pub outer_uv: Vec<[f64; 2]>,
    /// Cleaned CCW inner opening polygons (`wall.profile_openings`) in local `(u, v)` coordinates (mm).
    pub openings_uv: Vec<Vec<[f64; 2]>>,
    /// Span along `u_axis` (mm).
    pub len_mm: f64,
    /// Span along `v_axis` (mm).
    pub height_mm: f64,
    /// True when the profile lies in a vertical plane (`v_axis == [0, 0, 1]`).
    pub is_vertical: bool,
}

/// Parse a `wall.profile` 3D curve loop into a right-handed local plane frame and cleaned 2D CCW
/// polygon. When `curve` is also present and parallel to the profile plane, aligns `u_axis` with
/// `curve`'s horizontal direction while keeping all coordinates strictly from `profile`.
pub fn parse_wall_profile_2d(
    profile_segs: &[Value],
    curve: Option<&Value>,
    scale: f64,
) -> Option<WallProfile2d> {
    let pts_3d = extract_curve_loop_3d(profile_segs, scale);
    if pts_3d.len() < 3 {
        return None;
    }

    // Fit plane normal via Newell's method shifted to pts_3d[0] for large-coordinate precision.
    let ref_pt = pts_3d[0];
    let mut n_acc = [0.0; 3];
    let n_pts = pts_3d.len();
    for i in 0..n_pts {
        let a = sub3(pts_3d[i], ref_pt);
        let b = sub3(pts_3d[(i + 1) % n_pts], ref_pt);
        n_acc[0] += (a[1] - b[1]) * (a[2] + b[2]);
        n_acc[1] += (a[2] - b[2]) * (a[0] + b[0]);
        n_acc[2] += (a[0] - b[0]) * (a[1] + b[1]);
    }
    let n_len = dot3(n_acc, n_acc).sqrt();
    if !n_len.is_finite() || n_len < 1e-4 {
        return None;
    }
    let n_newell = [n_acc[0] / n_len, n_acc[1] / n_len, n_acc[2] / n_len];

    let is_vertical = n_newell[2].abs() < 1e-3;
    let (u_axis, v_axis, w_axis) = if is_vertical {
        let h_len = n_newell[0].hypot(n_newell[1]);
        if h_len < 1e-9 {
            return None;
        }
        let n_horiz = [n_newell[0] / h_len, n_newell[1] / h_len];
        let mut u_xy = [-n_horiz[1], n_horiz[0]];
        if let Some((c0, c1)) = curve.and_then(|c| parse_curve_endpoints(c, scale)) {
            let dx = c1[0] - c0[0];
            let dy = c1[1] - c0[1];
            let clen = dx.hypot(dy);
            if clen > 1e-3 {
                let cd = [dx / clen, dy / clen];
                if (cd[0] * n_horiz[0] + cd[1] * n_horiz[1]).abs() < 0.1 {
                    u_xy = cd;
                }
            }
        }
        let u = [u_xy[0], u_xy[1], 0.0];
        let v = [0.0, 0.0, 1.0];
        let w = [u_xy[1], -u_xy[0], 0.0]; // u x v -> det == +1
        (u, v, w)
    } else {
        let w = n_newell;
        let u = normalize3(cross3([0.0, 0.0, 1.0], w))
            .or_else(|| {
                let proj = sub3([1.0, 0.0, 0.0], [w[0] * w[0], w[1] * w[0], w[2] * w[0]]);
                normalize3(proj)
            })
            .or_else(|| {
                let proj = sub3([0.0, 1.0, 0.0], [w[0] * w[1], w[1] * w[1], w[2] * w[1]]);
                normalize3(proj)
            })?;
        let v = normalize3(cross3(w, u))?; // w x u = v => u x v = w (det == +1)
        (u, v, w)
    };

    let mut u_raw = Vec::with_capacity(n_pts);
    let mut v_raw = Vec::with_capacity(n_pts);
    let mut w_sum = 0.0;
    let mut u_min = f64::INFINITY;
    let mut u_max = f64::NEG_INFINITY;
    let mut v_min = f64::INFINITY;
    let mut v_max = f64::NEG_INFINITY;

    for &p in &pts_3d {
        let u_val = dot3(p, u_axis);
        let v_val = dot3(p, v_axis);
        let w_val = dot3(p, w_axis);
        u_raw.push(u_val);
        v_raw.push(v_val);
        w_sum += w_val;
        u_min = u_min.min(u_val);
        u_max = u_max.max(u_val);
        v_min = v_min.min(v_val);
        v_max = v_max.max(v_val);
    }

    let len_mm = u_max - u_min;
    let height_mm = v_max - v_min;
    if !len_mm.is_finite() || !height_mm.is_finite() || len_mm < 1e-3 || height_mm < 1e-3 {
        return None;
    }

    let d_plane = w_sum / n_pts as f64;
    let origin = [
        u_min * u_axis[0] + v_min * v_axis[0] + d_plane * w_axis[0],
        u_min * u_axis[1] + v_min * v_axis[1] + d_plane * w_axis[1],
        u_min * u_axis[2] + v_min * v_axis[2] + d_plane * w_axis[2],
    ];

    let raw_uv: Vec<[f64; 2]> = u_raw
        .into_iter()
        .zip(v_raw)
        .map(|(u, v)| [u - u_min, v - v_min])
        .collect();
    let outer_uv = clean_ring_2d(&raw_uv, true);
    if outer_uv.len() < 3 {
        return None;
    }

    Some(WallProfile2d {
        origin,
        u_axis,
        v_axis,
        w_axis,
        outer_uv,
        openings_uv: Vec::new(),
        len_mm,
        height_mm,
        is_vertical,
    })
}

/// Parse a `wall.profile` outer loop AND optional `wall.profile_openings` inner curve loops
/// (preserving circular arcs and NURBS via smooth 3D curve sampling) into a single `WallProfile2d`.
pub fn parse_wall_profile_with_openings_2d(
    profile_segs: &[Value],
    raw_openings: Option<&[Value]>,
    curve: Option<&Value>,
    scale: f64,
) -> Option<WallProfile2d> {
    let mut prof = parse_wall_profile_2d(profile_segs, curve, scale)?;
    let Some(opening_loops) = raw_openings else {
        return Some(prof);
    };

    for loop_val in opening_loops {
        let Some(segs) = loop_val.as_array() else {
            continue;
        };
        let pts_3d = extract_curve_loop_3d(segs, scale);
        if pts_3d.len() < 3 {
            continue;
        }
        let mut uv_pts: Vec<[f64; 2]> = Vec::with_capacity(pts_3d.len());
        let mut planar = true;
        for &p in &pts_3d {
            let rel = sub3(p, prof.origin);
            let w_off = dot3(rel, prof.w_axis).abs();
            if w_off > 50.0 {
                planar = false;
                break;
            }
            uv_pts.push([dot3(rel, prof.u_axis), dot3(rel, prof.v_axis)]);
        }
        if !planar {
            continue;
        }
        let cleaned = clean_ring_2d(&uv_pts, true);
        if cleaned.len() >= 3 {
            prof.openings_uv.push(cleaned);
        }
    }
    Some(prof)
}

fn point_to_segment_dist_sq_2d(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let abx = b[0] - a[0];
    let aby = b[1] - a[1];
    let len_sq = abx * abx + aby * aby;
    if len_sq < 1e-12 {
        return dist_sq_2d(p, a);
    }
    let t = (((p[0] - a[0]) * abx + (p[1] - a[1]) * aby) / len_sq).clamp(0.0, 1.0);
    let proj = [a[0] + t * abx, a[1] + t * aby];
    dist_sq_2d(p, proj)
}

fn segments_intersect_2d(a0: [f64; 2], a1: [f64; 2], b0: [f64; 2], b1: [f64; 2]) -> bool {
    let d1 = cross2d(a0, a1, b0);
    let d2 = cross2d(a0, a1, b1);
    let d3 = cross2d(b0, b1, a0);
    let d4 = cross2d(b0, b1, a1);
    if ((d1 > 0.0 && d2 < 0.0) || (d1 < 0.0 && d2 > 0.0))
        && ((d3 > 0.0 && d4 < 0.0) || (d3 < 0.0 && d4 > 0.0))
    {
        return true;
    }
    let on_seg = |p: [f64; 2], q: [f64; 2], r: [f64; 2]| {
        q[0] >= p[0].min(r[0]) - 1e-9
            && q[0] <= p[0].max(r[0]) + 1e-9
            && q[1] >= p[1].min(r[1]) - 1e-9
            && q[1] <= p[1].max(r[1]) + 1e-9
    };
    (d1.abs() <= 1e-9 && on_seg(a0, b0, a1))
        || (d2.abs() <= 1e-9 && on_seg(a0, b1, a1))
        || (d3.abs() <= 1e-9 && on_seg(b0, a0, b1))
        || (d4.abs() <= 1e-9 && on_seg(b0, a1, b1))
}

fn seg_seg_dist_sq_2d(a0: [f64; 2], a1: [f64; 2], b0: [f64; 2], b1: [f64; 2]) -> f64 {
    if segments_intersect_2d(a0, a1, b0, b1) {
        return 0.0;
    }
    point_to_segment_dist_sq_2d(a0, b0, b1)
        .min(point_to_segment_dist_sq_2d(a1, b0, b1))
        .min(point_to_segment_dist_sq_2d(b0, a0, a1))
        .min(point_to_segment_dist_sq_2d(b1, a0, a1))
}

/// Returns true iff polygon `hole` lies strictly inside `outer` with at least `margin` clearance
/// from every vertex and edge of `outer` (safe for 2D bridge-cutting triangulation).
fn polygon_strictly_inside_polygon_2d(hole: &[[f64; 2]], outer: &[[f64; 2]], margin: f64) -> bool {
    if hole.len() < 3 || outer.len() < 3 {
        return false;
    }
    for &p in hole {
        if !point_in_polygon_2d(p, outer) {
            return false;
        }
    }
    for &v in outer {
        if point_in_polygon_2d(v, hole) {
            return false;
        }
    }
    let margin_sq = margin * margin;
    let nh = hole.len();
    let no = outer.len();
    for i in 0..nh {
        let ha = hole[i];
        let hb = hole[(i + 1) % nh];
        for j in 0..no {
            let oa = outer[j];
            let ob = outer[(j + 1) % no];
            if seg_seg_dist_sq_2d(ha, hb, oa, ob) <= margin_sq {
                return false;
            }
        }
    }
    true
}

/// Returns true iff two 2D polygons are strictly disjoint with at least `margin` clearance.
fn polygons_disjoint_2d(a: &[[f64; 2]], b: &[[f64; 2]], margin: f64) -> bool {
    let margin_sq = margin * margin;
    let na = a.len();
    let nb = b.len();
    if na < 3 || nb < 3 {
        return true;
    }
    if point_in_polygon_2d(a[0], b) || point_in_polygon_2d(b[0], a) {
        return false;
    }
    for i in 0..na {
        let a0 = a[i];
        let a1 = a[(i + 1) % na];
        for j in 0..nb {
            let b0 = b[j];
            let b1 = b[(j + 1) % nb];
            if seg_seg_dist_sq_2d(a0, a1, b0, b1) <= margin_sq {
                return false;
            }
        }
    }
    true
}

/// Extrude a parsed `WallProfile2d` symmetrically along `±w_axis * (thickness_mm / 2)` into a
/// closed, watertight, outward-oriented 3D triangle mesh, cutting both `profile.openings_uv`
/// (arbitrary 2D polygons including arched tops) and hosted rectangular `openings_uv`
/// `[u_min, u_max, v_min, v_max]` cleanly out of the wall body.
pub fn extrude_wall_profile_mesh(
    profile: &WallProfile2d,
    thickness_mm: f64,
    openings_uv: &[[f64; 4]],
) -> Option<RawMesh> {
    if !thickness_mm.is_finite() || thickness_mm <= 1e-3 {
        return None;
    }
    let half_t = thickness_mm * 0.5;
    const HOLE_MARGIN_MM: f64 = 1.0;

    enum OpeningCandidate {
        Rect([f64; 4]),
        Poly(Vec<[f64; 2]>),
    }

    let mut all_polys: Vec<(Vec<[f64; 2]>, OpeningCandidate)> = Vec::new();

    for hole in &profile.openings_uv {
        if hole.len() >= 3 {
            all_polys.push((hole.clone(), OpeningCandidate::Poly(hole.clone())));
        }
    }
    for &[u0, u1, v0, v1] in openings_uv {
        if u0.is_finite()
            && u1.is_finite()
            && v0.is_finite()
            && v1.is_finite()
            && (u1 - u0) > 1.0
            && (v1 - v0) > 1.0
        {
            let rect_poly = vec![[u0, v0], [u1, v0], [u1, v1], [u0, v1]];
            all_polys.push((rect_poly, OpeningCandidate::Rect([u0, u1, v0, v1])));
        }
    }

    let mut interior_holes: Vec<Vec<[f64; 2]>> = Vec::new();
    let mut csg_openings: Vec<OpeningCandidate> = Vec::new();

    for (i, (poly, cand)) in all_polys.iter().enumerate() {
        let overlaps_other = all_polys
            .iter()
            .enumerate()
            .any(|(j, (other, _))| i != j && !polygons_disjoint_2d(poly, other, HOLE_MARGIN_MM));
        if !overlaps_other
            && polygon_strictly_inside_polygon_2d(poly, &profile.outer_uv, HOLE_MARGIN_MM)
        {
            interior_holes.push(poly.clone());
        } else {
            match cand {
                OpeningCandidate::Rect(r) => csg_openings.push(OpeningCandidate::Rect(*r)),
                OpeningCandidate::Poly(p) => csg_openings.push(OpeningCandidate::Poly(p.clone())),
            }
        }
    }

    let (verts_uvw, tris) =
        extruded_polygon_prism_with_holes(&profile.outer_uv, &interior_holes, -half_t, half_t)?;

    let map_pt = |p: [f64; 3]| -> [f64; 3] {
        [
            profile.origin[0]
                + p[0] * profile.u_axis[0]
                + p[1] * profile.v_axis[0]
                + p[2] * profile.w_axis[0],
            profile.origin[1]
                + p[0] * profile.u_axis[1]
                + p[1] * profile.v_axis[1]
                + p[2] * profile.w_axis[1],
            profile.origin[2]
                + p[0] * profile.u_axis[2]
                + p[1] * profile.v_axis[2]
                + p[2] * profile.w_axis[2],
        ]
    };

    let mut mesh: RawMesh = (verts_uvw.into_iter().map(map_pt).collect(), tris);

    // Subtract boundary-touching / boundary-crossing / overlapping openings via exact 3D BSP CSG.
    for cand in csg_openings {
        let pad_w = half_t + 50.0;
        let void_mesh: RawMesh = match cand {
            OpeningCandidate::Rect([u0, u1, v0, v1]) => {
                let u0_eff = if u0 <= 1e-3 { u0 - 50.0 } else { u0 };
                let u1_eff = if u1 >= profile.len_mm - 1e-3 {
                    u1 + 50.0
                } else {
                    u1
                };
                let v0_eff = if v0 <= 1e-3 { v0 - 50.0 } else { v0 };
                let v1_eff = if v1 >= profile.height_mm - 1e-3 {
                    v1 + 50.0
                } else {
                    v1
                };
                let (v_verts, v_tris) = axis_box([u0_eff, v0_eff, -pad_w], [u1_eff, v1_eff, pad_w]);
                (v_verts.into_iter().map(map_pt).collect(), v_tris)
            }
            OpeningCandidate::Poly(mut poly) => {
                // Pad vertices lying directly on the wall outer bounds outward slightly so BSP
                // CSG cleanly pierces boundary-touching openings (e.g. floor-level arches).
                for pt in &mut poly {
                    if pt[0] <= 1e-3 {
                        pt[0] -= 5.0;
                    } else if pt[0] >= profile.len_mm - 1e-3 {
                        pt[0] += 5.0;
                    }
                    if pt[1] <= 1e-3 {
                        pt[1] -= 5.0;
                    } else if pt[1] >= profile.height_mm - 1e-3 {
                        pt[1] += 5.0;
                    }
                }
                let cleaned = clean_ring_2d(&poly, true);
                let Some((v_verts, v_tris)) =
                    extruded_polygon_prism_with_holes(&cleaned, &[], -pad_w, pad_w)
                else {
                    continue;
                };
                (v_verts.into_iter().map(map_pt).collect(), v_tris)
            }
        };
        mesh = crate::csg::subtract_mesh(&mesh, &void_mesh)?;
    }

    Some(mesh)
}
