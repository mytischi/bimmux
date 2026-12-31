//! 2D sketch curve evaluation and blend (loft) mesh builder.

use super::polygon::triangulate_polygon_2d;
use super::RawMesh;

// ---------------------------------------------------------------------------
// 2D Sketch Curves & Blend (Loft) Mesh Builder
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub enum SketchCurve2dEval {
    Line {
        start: [f64; 2],
        end: [f64; 2],
    },
    Arc {
        start: [f64; 2],
        end: [f64; 2],
        turn_deg: f64,
    },
    Circle {
        center: [f64; 2],
        radius: f64,
    },
    EllipticalArc {
        center: [f64; 2],
        rx: f64,
        ry: f64,
        rotation_deg: f64,
        start_deg: f64,
        end_deg: f64,
    },
}

impl SketchCurve2dEval {
    fn eval_ellipse_pt(
        center: [f64; 2],
        rx: f64,
        ry: f64,
        rot_rad: f64,
        ang_rad: f64,
    ) -> [f64; 2] {
        let lx = rx * ang_rad.cos();
        let ly = ry * ang_rad.sin();
        let (sr, cr) = rot_rad.sin_cos();
        [center[0] + lx * cr - ly * sr, center[1] + lx * sr + ly * cr]
    }

    fn is_closed_single(&self) -> bool {
        match *self {
            SketchCurve2dEval::Circle { radius, .. } => radius > 1e-3,
            SketchCurve2dEval::EllipticalArc {
                rx,
                ry,
                start_deg,
                end_deg,
                ..
            } => rx > 1e-3 && ry > 1e-3 && (end_deg - start_deg).abs() >= 359.9,
            _ => false,
        }
    }

    fn endpoints(&self) -> Option<([f64; 2], [f64; 2])> {
        match *self {
            SketchCurve2dEval::Line { start, end } | SketchCurve2dEval::Arc { start, end, .. } => {
                Some((start, end))
            }
            SketchCurve2dEval::EllipticalArc {
                center,
                rx,
                ry,
                rotation_deg,
                start_deg,
                end_deg,
            } => {
                let rot = rotation_deg.to_radians();
                Some((
                    Self::eval_ellipse_pt(center, rx, ry, rot, start_deg.to_radians()),
                    Self::eval_ellipse_pt(center, rx, ry, rot, end_deg.to_radians()),
                ))
            }
            SketchCurve2dEval::Circle { .. } => None,
        }
    }

    fn reversed(&self) -> Self {
        match *self {
            SketchCurve2dEval::Line { start, end } => SketchCurve2dEval::Line {
                start: end,
                end: start,
            },
            SketchCurve2dEval::Arc {
                start,
                end,
                turn_deg,
            } => SketchCurve2dEval::Arc {
                start: end,
                end: start,
                turn_deg: -turn_deg,
            },
            SketchCurve2dEval::Circle { center, radius } => {
                SketchCurve2dEval::Circle { center, radius }
            }
            SketchCurve2dEval::EllipticalArc {
                center,
                rx,
                ry,
                rotation_deg,
                start_deg,
                end_deg,
            } => SketchCurve2dEval::EllipticalArc {
                center,
                rx,
                ry,
                rotation_deg,
                start_deg: end_deg,
                end_deg: start_deg,
            },
        }
    }

    fn default_steps(&self) -> usize {
        match *self {
            SketchCurve2dEval::Line { .. } => 1,
            SketchCurve2dEval::Arc { turn_deg, .. } => {
                ((turn_deg.abs() / 7.5).ceil() as usize).clamp(8, 64)
            }
            SketchCurve2dEval::Circle { .. } => 48,
            SketchCurve2dEval::EllipticalArc {
                start_deg, end_deg, ..
            } => (((end_deg - start_deg).abs() / 7.5).ceil() as usize).clamp(12, 64),
        }
    }

    /// Sample `steps` intervals returning `steps + 1` points (from start to end inclusive).
    fn sample_points(&self, steps: usize) -> Vec<[f64; 2]> {
        let steps = steps.max(1);
        let mut pts = Vec::with_capacity(steps + 1);
        match *self {
            SketchCurve2dEval::Line { start, end } => {
                for k in 0..=steps {
                    let t = k as f64 / steps as f64;
                    pts.push([
                        start[0] + (end[0] - start[0]) * t,
                        start[1] + (end[1] - start[1]) * t,
                    ]);
                }
            }
            SketchCurve2dEval::Arc {
                start,
                end,
                turn_deg,
            } => {
                let dx = end[0] - start[0];
                let dy = end[1] - start[1];
                let chord = dx.hypot(dy);
                if chord < 1e-6 || turn_deg.abs() < 1e-4 {
                    for k in 0..=steps {
                        let t = k as f64 / steps as f64;
                        pts.push([start[0] + dx * t, start[1] + dy * t]);
                    }
                } else {
                    let theta = turn_deg.to_radians();
                    let half = theta * 0.5;
                    let left = [-dy / chord, dx / chord];
                    let d_left = if (half.abs() - std::f64::consts::FRAC_PI_2).abs() < 1e-9 {
                        0.0
                    } else {
                        (chord * 0.5) / half.tan()
                    };
                    let cx = (start[0] + end[0]) * 0.5 + left[0] * d_left;
                    let cy = (start[1] + end[1]) * 0.5 + left[1] * d_left;
                    let r = (start[0] - cx).hypot(start[1] - cy);
                    let a0 = (start[1] - cy).atan2(start[0] - cx);
                    for k in 0..=steps {
                        if k == 0 {
                            pts.push(start);
                        } else if k == steps {
                            pts.push(end);
                        } else {
                            let a = a0 + theta * (k as f64 / steps as f64);
                            pts.push([cx + r * a.cos(), cy + r * a.sin()]);
                        }
                    }
                }
            }
            SketchCurve2dEval::Circle { center, radius } => {
                for k in 0..=steps {
                    let a = std::f64::consts::TAU * (k as f64 / steps as f64);
                    pts.push([center[0] + radius * a.cos(), center[1] + radius * a.sin()]);
                }
            }
            SketchCurve2dEval::EllipticalArc {
                center,
                rx,
                ry,
                rotation_deg,
                start_deg,
                end_deg,
            } => {
                let rot = rotation_deg.to_radians();
                let a0 = start_deg.to_radians();
                let a1 = end_deg.to_radians();
                for k in 0..=steps {
                    let a = a0 + (a1 - a0) * (k as f64 / steps as f64);
                    pts.push(Self::eval_ellipse_pt(center, rx, ry, rot, a));
                }
            }
        }
        pts
    }

    fn midpoint(&self) -> [f64; 2] {
        let s = self.sample_points(2);
        s[1]
    }
}

fn poly_signed_area_2d(pts: &[[f64; 2]]) -> f64 {
    let mut area2 = 0.0;
    for i in 0..pts.len() {
        let a = pts[i];
        let b = pts[(i + 1) % pts.len()];
        area2 += a[0] * b[1] - b[0] * a[1];
    }
    area2 * 0.5
}

fn sample_curve_loop_points(loop_curves: &[SketchCurve2dEval], steps_override: Option<&[usize]>) -> Vec<[f64; 2]> {
    let mut pts = Vec::new();
    for (idx, c) in loop_curves.iter().enumerate() {
        let st = steps_override
            .and_then(|s| s.get(idx).copied())
            .unwrap_or_else(|| c.default_steps());
        let seg_pts = c.sample_points(st);
        // Drop the closing endpoint of each curve; the next curve starts there
        for &p in &seg_pts[..seg_pts.len().saturating_sub(1)] {
            pts.push(p);
        }
    }
    pts
}

fn chain_sketch_curves_ccw(curves: &[SketchCurve2dEval]) -> Option<Vec<SketchCurve2dEval>> {
    if curves.is_empty() {
        return None;
    }
    if curves.len() == 1 && curves[0].is_closed_single() {
        let mut c = curves[0].clone();
        if let SketchCurve2dEval::EllipticalArc {
            start_deg, end_deg, ..
        } = c
        {
            if end_deg < start_deg {
                c = c.reversed();
            }
        }
        return Some(vec![c]);
    }

    let mut open: Vec<SketchCurve2dEval> = Vec::with_capacity(curves.len());
    for c in curves {
        if let Some((s, e)) = c.endpoints() {
            if (e[0] - s[0]).hypot(e[1] - s[1]) > 1e-4 {
                open.push(c.clone());
            }
        }
    }
    if open.len() < 2 {
        return None;
    }

    const SNAP_TOL: f64 = 0.5;
    let mut used = vec![false; open.len()];
    used[0] = true;
    let mut ordered = vec![open[0].clone()];
    let head = open[0].endpoints()?.0;
    let mut tail = open[0].endpoints()?.1;

    while ordered.len() < open.len() {
        let mut best: Option<(usize, bool, f64)> = None;
        for (j, c) in open.iter().enumerate() {
            if used[j] {
                continue;
            }
            let (s, e) = c.endpoints()?;
            let d_fwd = (s[0] - tail[0]).hypot(s[1] - tail[1]);
            if d_fwd <= SNAP_TOL && best.is_none_or(|(_, _, bd)| d_fwd < bd) {
                best = Some((j, false, d_fwd));
            }
            let d_rev = (e[0] - tail[0]).hypot(e[1] - tail[1]);
            if d_rev <= SNAP_TOL && best.is_none_or(|(_, _, bd)| d_rev < bd) {
                best = Some((j, true, d_rev));
            }
        }
        let (j, rev, _) = best?;
        used[j] = true;
        let seg = if rev { open[j].reversed() } else { open[j].clone() };
        tail = seg.endpoints()?.1;
        ordered.push(seg);
    }

    if (tail[0] - head[0]).hypot(tail[1] - head[1]) > SNAP_TOL {
        return None;
    }

    let sampled = sample_curve_loop_points(&ordered, None);
    if sampled.len() < 3 || poly_signed_area_2d(&sampled).abs() < 1e-3 {
        return None;
    }
    if poly_signed_area_2d(&sampled) < 0.0 {
        ordered.reverse();
        for c in &mut ordered {
            *c = c.reversed();
        }
    }
    Some(ordered)
}

fn cumulative_arc_params(pts: &[[f64; 2]]) -> Vec<f64> {
    let n = pts.len();
    let mut cum = Vec::with_capacity(n + 1);
    cum.push(0.0);
    let mut total = 0.0;
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        total += (b[0] - a[0]).hypot(b[1] - a[1]);
        cum.push(total);
    }
    if total > 1e-9 {
        for v in &mut cum {
            *v /= total;
        }
    }
    cum[n] = 1.0;
    cum
}

fn eval_loop_at_param(pts: &[[f64; 2]], cum: &[f64], s: f64) -> [f64; 2] {
    let n = pts.len();
    let s = s.clamp(0.0, 1.0);
    for i in 0..n {
        let s0 = cum[i];
        let s1 = cum[i + 1];
        if s <= s1 + 1e-12 || i == n - 1 {
            let t = if (s1 - s0).abs() > 1e-12 {
                ((s - s0) / (s1 - s0)).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let a = pts[i];
            let b = pts[(i + 1) % n];
            return [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
        }
    }
    pts[0]
}

fn map_sketch_plane_uvw(plane: &str, u: f64, v: f64, w: f64) -> [f64; 3] {
    match plane.trim().to_ascii_lowercase().as_str() {
        "xz" => [u, -w, v],
        "yz" => [w, u, v],
        _ => [u, v, w],
    }
}

/// Build a closed, watertight, outward-oriented 3D triangle mesh for a `blend` form
/// lofted between `bottom_curves` (at `from_w`) and `top_curves` (at `to_w`) on `plane`
/// (`"xy"`, `"xz"`, or `"yz"`). Supports lines, circular arcs, full circles, elliptical arcs,
/// non-convex contours, and loops with different segment counts.
pub fn build_blend_prism_mesh(
    bottom_curves: &[SketchCurve2dEval],
    top_curves: &[SketchCurve2dEval],
    plane: &str,
    from_w: f64,
    to_w: f64,
) -> Option<RawMesh> {
    if !from_w.is_finite() || !to_w.is_finite() || (to_w - from_w).abs() < 0.1 {
        return None;
    }
    let (bot_in, top_in, w0, w1) = if from_w <= to_w {
        (bottom_curves, top_curves, from_w, to_w)
    } else {
        (top_curves, bottom_curves, to_w, from_w)
    };

    let bot_loop = chain_sketch_curves_ccw(bot_in)?;
    let mut top_loop = chain_sketch_curves_ccw(top_in)?;

    let (bot_pts, top_pts, same_topology): (Vec<[f64; 2]>, Vec<[f64; 2]>, bool) =
        if bot_loop.len() == top_loop.len() {
            let k_len = bot_loop.len();
            if k_len > 1 {
                let mut best_shift = 0usize;
                let mut best_cost = f64::INFINITY;
                for shift in 0..k_len {
                    let mut cost = 0.0;
                    for k in 0..k_len {
                        let bm = bot_loop[k].midpoint();
                        let tm = top_loop[(k + shift) % k_len].midpoint();
                        cost += (bm[0] - tm[0]).powi(2) + (bm[1] - tm[1]).powi(2);
                        if let (Some((bs, _)), Some((ts, _))) = (
                            bot_loop[k].endpoints(),
                            top_loop[(k + shift) % k_len].endpoints(),
                        ) {
                            cost += (bs[0] - ts[0]).powi(2) + (bs[1] - ts[1]).powi(2);
                        }
                    }
                    if cost < best_cost {
                        best_cost = cost;
                        best_shift = shift;
                    }
                }
                if best_shift > 0 {
                    top_loop.rotate_left(best_shift);
                }
            }
            let steps: Vec<usize> = (0..k_len)
                .map(|k| bot_loop[k].default_steps().max(top_loop[k].default_steps()))
                .collect();
            let bp = sample_curve_loop_points(&bot_loop, Some(&steps));
            let tp = sample_curve_loop_points(&top_loop, Some(&steps));
            if bp.len() >= 3 && bp.len() == tp.len() {
                (bp, tp, true)
            } else {
                return None;
            }
        } else {
            let bp = sample_curve_loop_points(&bot_loop, None);
            let mut tp = sample_curve_loop_points(&top_loop, None);
            if bp.len() < 3 || tp.len() < 3 {
                return None;
            }
            let u_cum = cumulative_arc_params(&bp);
            let mut best_shift = 0usize;
            let mut best_cost = f64::INFINITY;
            let nt = tp.len();
            let mut cand = Vec::with_capacity(nt);
            for shift in 0..nt {
                cand.clear();
                cand.extend_from_slice(&tp[shift..]);
                cand.extend_from_slice(&tp[..shift]);
                let v_cum = cumulative_arc_params(&cand);
                let mut cost = 0.0;
                for (i, b_pt) in bp.iter().enumerate() {
                    let t_pt = eval_loop_at_param(&cand, &v_cum, u_cum[i]);
                    cost += (b_pt[0] - t_pt[0]).powi(2) + (b_pt[1] - t_pt[1]).powi(2);
                }
                if cost < best_cost {
                    best_cost = cost;
                    best_shift = shift;
                }
            }
            if best_shift > 0 {
                tp.rotate_left(best_shift);
            }
            (bp, tp, false)
        };

    let nb = bot_pts.len();
    let nt = top_pts.len();
    if nb < 3 || nt < 3 {
        return None;
    }

    let b_origin = bot_pts[0];
    let bot_work: Vec<[f64; 2]> = bot_pts
        .iter()
        .map(|p| [p[0] - b_origin[0], p[1] - b_origin[1]])
        .collect();
    let bot_tris = triangulate_polygon_2d(&bot_work, (0..nb).collect());
    if bot_tris.is_empty() {
        return None;
    }

    let t_origin = top_pts[0];
    let top_work: Vec<[f64; 2]> = top_pts
        .iter()
        .map(|p| [p[0] - t_origin[0], p[1] - t_origin[1]])
        .collect();
    let top_tris = triangulate_polygon_2d(&top_work, (0..nt).collect());
    if top_tris.is_empty() {
        return None;
    }

    let mut verts: Vec<[f64; 3]> = Vec::with_capacity(nb + nt);
    for p in &bot_pts {
        verts.push(map_sketch_plane_uvw(plane, p[0], p[1], w0));
    }
    for p in &top_pts {
        verts.push(map_sketch_plane_uvw(plane, p[0], p[1], w1));
    }

    let top_base = nb as u32;
    let mut idx: Vec<[u32; 3]> = Vec::with_capacity(bot_tris.len() + top_tris.len() + nb + nt);

    // Bottom cap (-W outward normal)
    for [a, b, c] in bot_tris {
        idx.push([a, c, b]);
    }
    // Top cap (+W outward normal)
    for [a, b, c] in top_tris {
        idx.push([top_base + a, top_base + b, top_base + c]);
    }

    // Side walls (outward normals)
    if same_topology {
        for i in 0..nb {
            let j = (i + 1) % nb;
            let b0 = i as u32;
            let b1 = j as u32;
            let t0 = top_base + i as u32;
            let t1 = top_base + j as u32;
            idx.push([b0, b1, t1]);
            idx.push([b0, t1, t0]);
        }
    } else {
        let u_cum = cumulative_arc_params(&bot_pts);
        let v_cum = cumulative_arc_params(&top_pts);
        let mut i = 0usize;
        let mut j = 0usize;
        while i < nb || j < nt {
            let bi = (i % nb) as u32;
            let tj = top_base + (j % nt) as u32;
            if i < nb && j < nt {
                let u_next = u_cum[i + 1];
                let v_next = v_cum[j + 1];
                let bi_next = ((i + 1) % nb) as u32;
                let tj_next = top_base + ((j + 1) % nt) as u32;
                if (u_next - v_next).abs() < 1e-6 {
                    idx.push([bi, bi_next, tj_next]);
                    idx.push([bi, tj_next, tj]);
                    i += 1;
                    j += 1;
                } else if u_next < v_next {
                    idx.push([bi, bi_next, tj]);
                    i += 1;
                } else {
                    idx.push([bi, tj_next, tj]);
                    j += 1;
                }
            } else if i < nb {
                let bi_next = ((i + 1) % nb) as u32;
                idx.push([bi, bi_next, tj]);
                i += 1;
            } else {
                let tj_next = top_base + ((j + 1) % nt) as u32;
                idx.push([bi, tj_next, tj]);
                j += 1;
            }
        }
    }

    Some((verts, idx))
}
