//! Exact 3D pitched roof solid mesh generator (per-edge slopes & gable ends).
//!
//! Computes exact pitched roof faces for both convex and non-convex footprints (L/T/U shapes,
//! hips, gables, sheds, and mixed per-edge slopes) using weighted straight-skeleton wavefront
//! propagation (inward edge offset at speed `cot(slope_i)` for sloping edges and `0` for
//! vertical gable edges, resolving both edge-collapse and reflex split events). Each roof
//! face is extruded upward by plumb thickness `thickness_mm / cos(slope_i)` (matching Revit
//! and BIMCraft), stitched with T-junction-resolved vertical perimeter/gable/step side walls
//! into a closed manifold shell, and optionally cut by roof openings via BSP CSG subtraction.

use crate::bpv1::orient_closed_shells_outward;
use crate::csg::subtract_mesh;
use crate::primitives::{extract_curve_loop_xy, extruded_polygon_prism_with_holes, RawMesh};
use serde_json::Value;
use std::collections::HashMap;

const COORD_EPS: f64 = 1e-4;
const PLANE_EPS: f64 = 1e-9;
const SLOPE_MIN_DEG: f64 = 1e-4;
const SLOPE_MAX_DEG: f64 = 89.9;
const QUANT_SCALE_2D: f64 = 100.0; // 0.01 mm quantization for 2D seam matching

/// Resolved per-edge slope specification for a roof footprint edge.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RoofEdgeSlope {
    pub defines_slope: bool,
    pub slope_deg: f64,
}

impl RoofEdgeSlope {
    pub fn gable() -> Self {
        Self {
            defines_slope: false,
            slope_deg: 0.0,
        }
    }

    pub fn sloped(deg: f64) -> Self {
        if deg.is_finite() && deg > SLOPE_MIN_DEG && deg < SLOPE_MAX_DEG {
            Self {
                defines_slope: true,
                slope_deg: deg,
            }
        } else {
            Self::gable()
        }
    }

    /// Effective positive slope in degrees, or `None` if gable/flat.
    pub fn effective_deg(&self) -> Option<f64> {
        if self.defines_slope
            && self.slope_deg.is_finite()
            && self.slope_deg > SLOPE_MIN_DEG
            && self.slope_deg < SLOPE_MAX_DEG
        {
            Some(self.slope_deg)
        } else {
            None
        }
    }
}

/// Returns `true` if the IR roof element defines at least one positive slope
/// (via `edge_slopes` or fallback scalar `slope_deg`).
pub fn roof_has_positive_slope(el: &Value) -> bool {
    let scalar_slope = el
        .get("slope_deg")
        .and_then(Value::as_f64)
        .filter(|s| s.is_finite() && *s > 1e-3 && *s < SLOPE_MAX_DEG);
    if let Some(arr) = el
        .get("edge_slopes")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
    {
        return arr.iter().any(|item| {
            let defines = item
                .get("defines_slope")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if !defines {
                return false;
            }
            item.get("slope_deg")
                .and_then(Value::as_f64)
                .filter(|s| s.is_finite() && *s > 1e-3 && *s < SLOPE_MAX_DEG)
                .or(scalar_slope)
                .is_some()
        });
    }
    scalar_slope.is_some()
}

#[derive(Debug, Clone, Copy)]
struct RoofPlane {
    /// Gradient `(dz/dx, dz/dy) = n_in * tan(slope)`.
    g: [f64; 2],
    /// Constant intercept so `z_under(p) = g[0]*p[0] + g[1]*p[1] + c`.
    c: f64,
    /// Vertical (plumb) thickness `thickness_mm / cos(slope)`.
    dz: f64,
}

impl RoofPlane {
    #[inline]
    fn z_under(&self, p: [f64; 2]) -> f64 {
        self.g[0] * p[0] + self.g[1] * p[1] + self.c
    }

    #[inline]
    fn z_top(&self, p: [f64; 2]) -> f64 {
        self.z_under(p) + self.dz
    }
}

fn signed_area_2d(pts: &[[f64; 2]]) -> f64 {
    let n = pts.len();
    if n < 3 {
        return 0.0;
    }
    let o = pts[0];
    let mut sum = 0.0;
    for (i, &a) in pts.iter().enumerate() {
        let b = pts[(i + 1) % n];
        sum += (a[0] - o[0]) * (b[1] - o[1]) - (b[0] - o[0]) * (a[1] - o[1]);
    }
    0.5 * sum
}

#[inline]
fn cross_2d(a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

#[inline]
fn dist_2d(a: [f64; 2], b: [f64; 2]) -> f64 {
    (b[0] - a[0]).hypot(b[1] - a[1])
}

fn point_to_segment_dist_2d(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let len_sq = dx * dx + dy * dy;
    if len_sq < 1e-12 {
        return dist_2d(p, a);
    }
    let t = (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / len_sq).clamp(0.0, 1.0);
    let px = a[0] + t * dx;
    let py = a[1] + t * dy;
    (p[0] - px).hypot(p[1] - py)
}

fn is_convex_ccw(pts: &[[f64; 2]]) -> bool {
    let n = pts.len();
    if n < 3 {
        return false;
    }
    for i in 0..n {
        let prev = pts[(i + n - 1) % n];
        let curr = pts[i];
        let next = pts[(i + 1) % n];
        if cross_2d(prev, curr, next) < -1e-4 {
            return false;
        }
    }
    true
}

/// Clip a 2D polygon to the half-plane `a * x + b * y + c <= 0` using Sutherland-Hodgman.
fn clip_polygon_half_plane(poly: &[[f64; 2]], a: f64, b: f64, c: f64) -> Vec<[f64; 2]> {
    let n = poly.len();
    if n < 3 {
        return Vec::new();
    }
    let eval = |p: [f64; 2]| a * p[0] + b * p[1] + c;
    let mut out = Vec::with_capacity(n + 2);
    for i in 0..n {
        let s = poly[i];
        let e = poly[(i + 1) % n];
        let ds = eval(s);
        let de = eval(e);
        let s_in = ds <= PLANE_EPS;
        let e_in = de <= PLANE_EPS;
        if s_in && e_in {
            out.push(e);
        } else if s_in && !e_in {
            let denom = ds - de;
            if denom.abs() > 1e-15 {
                let t = (ds / denom).clamp(0.0, 1.0);
                out.push([s[0] + t * (e[0] - s[0]), s[1] + t * (e[1] - s[1])]);
            }
        } else if !s_in && e_in {
            let denom = ds - de;
            if denom.abs() > 1e-15 {
                let t = (ds / denom).clamp(0.0, 1.0);
                out.push([s[0] + t * (e[0] - s[0]), s[1] + t * (e[1] - s[1])]);
            }
            out.push(e);
        }
    }
    clean_poly_2d(&out)
}

fn clean_poly_2d(pts: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let mut out: Vec<[f64; 2]> = Vec::with_capacity(pts.len());
    for &p in pts {
        if !p[0].is_finite() || !p[1].is_finite() {
            continue;
        }
        if out.last().is_some_and(|&last| dist_2d(last, p) < COORD_EPS) {
            continue;
        }
        out.push(p);
    }
    while out.len() >= 2 && out.last().is_some_and(|&last| dist_2d(out[0], last) < COORD_EPS) {
        out.pop();
    }
    out
}

/// Normalize a roof footprint ring to CCW while keeping per-edge slopes aligned to each edge.
fn normalize_ring_and_slopes_ccw(
    raw_pts: &[[f64; 2]],
    raw_slopes: &[RoofEdgeSlope],
) -> (Vec<[f64; 2]>, Vec<RoofEdgeSlope>) {
    let n_raw = raw_pts.len();
    if n_raw < 3 {
        return (Vec::new(), Vec::new());
    }
    let mut pts = Vec::with_capacity(n_raw);
    let mut slopes = Vec::with_capacity(n_raw);
    for i in 0..n_raw {
        let a = raw_pts[i];
        let b = raw_pts[(i + 1) % n_raw];
        if !a[0].is_finite() || !a[1].is_finite() {
            continue;
        }
        if dist_2d(a, b) < COORD_EPS {
            continue;
        }
        let s = raw_slopes
            .get(i)
            .copied()
            .unwrap_or_else(RoofEdgeSlope::gable);
        pts.push(a);
        slopes.push(s);
    }
    if pts.len() < 3 {
        return (Vec::new(), Vec::new());
    }
    if signed_area_2d(&pts) < 0.0 {
        let n = pts.len();
        pts.reverse();
        let mut rev_slopes = Vec::with_capacity(n);
        for k in 0..n {
            let orig_idx = if k + 1 == n { n - 1 } else { n - 2 - k };
            rev_slopes.push(slopes[orig_idx]);
        }
        slopes = rev_slopes;
    }
    (pts, slopes)
}

/// Extract the footprint polygon (`pts_xy`), per-edge slopes aligned to each segment, and
/// first Z coordinate from a Scene IR roof element.
pub fn extract_roof_boundary_and_slopes(
    el: &Value,
    scale: f64,
) -> (Vec<[f64; 2]>, Vec<RoofEdgeSlope>, Option<f64>) {
    let Some(bnd) = el.get("boundary").and_then(Value::as_array) else {
        return (Vec::new(), Vec::new(), None);
    };
    let scalar_slope = el
        .get("slope_deg")
        .and_then(Value::as_f64)
        .filter(|s| s.is_finite() && *s > SLOPE_MIN_DEG && *s < SLOPE_MAX_DEG);
    let edge_slopes_arr = el.get("edge_slopes").and_then(Value::as_array);

    let resolve_seg_slope = |seg_idx: usize| -> RoofEdgeSlope {
        if let Some(arr) = edge_slopes_arr {
            if let Some(item) = arr.get(seg_idx).and_then(Value::as_object) {
                let defines = item
                    .get("defines_slope")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if !defines {
                    return RoofEdgeSlope::gable();
                }
                let deg = item
                    .get("slope_deg")
                    .and_then(Value::as_f64)
                    .filter(|s| s.is_finite() && *s > SLOPE_MIN_DEG && *s < SLOPE_MAX_DEG)
                    .or(scalar_slope);
                return match deg {
                    Some(d) => RoofEdgeSlope::sloped(d),
                    None => RoofEdgeSlope::gable(),
                };
            }
        }
        match scalar_slope {
            Some(d) => RoofEdgeSlope::sloped(d),
            None => RoofEdgeSlope::gable(),
        }
    };

    let mut pts_xy = Vec::new();
    let mut slopes = Vec::new();
    let mut first_z = None;

    for (seg_idx, seg) in bnd.iter().enumerate() {
        let seg_slope = resolve_seg_slope(seg_idx);
        let (seg_pts, seg_z) = extract_curve_loop_xy(std::slice::from_ref(seg), scale);
        if first_z.is_none() {
            first_z = seg_z;
        }
        for pt in seg_pts {
            pts_xy.push(pt);
            slopes.push(seg_slope);
        }
    }

    (pts_xy, slopes, first_z)
}

// ---------------------------------------------------------------------------
// Weighted Straight-Skeleton Wavefront Propagation (Convex + Non-Convex)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct WaveEdge {
    plane_idx: Option<usize>,
    dir: [f64; 2],
    normal: [f64; 2],
    /// Inward horizontal offset per unit height rise: `cot(slope)` if sloping, `0.0` if gable.
    speed: f64,
    start: [f64; 2],
}

fn compute_wave_velocities(edges: &[WaveEdge]) -> Option<Vec<[f64; 2]>> {
    let m = edges.len();
    if m < 3 {
        return None;
    }
    let mut vels = Vec::with_capacity(m);
    for k in 0..m {
        let prev = &edges[(k + m - 1) % m];
        let curr = &edges[k];
        let n1 = prev.normal;
        let n2 = curr.normal;
        let v1 = prev.speed;
        let v2 = curr.speed;
        let det = n1[0] * n2[1] - n1[1] * n2[0];
        if det.abs() > 1e-7 {
            let vx = (v1 * n2[1] - v2 * n1[1]) / det;
            let vy = (n1[0] * v2 - n2[0] * v1) / det;
            if !vx.is_finite() || !vy.is_finite() {
                return None;
            }
            vels.push([vx, vy]);
        } else {
            let dot = n1[0] * n2[0] + n1[1] * n2[1];
            if dot > 0.0 {
                // Parallel same-direction edges: advance along shared normal.
                let s = v1.max(v2);
                vels.push([n1[0] * s, n1[1] * s]);
            } else {
                // Antiparallel 180-deg fold -> loop has collapsed to zero width.
                return None;
            }
        }
    }
    Some(vels)
}

fn loop_signed_area(edges: &[WaveEdge]) -> f64 {
    let pts: Vec<[f64; 2]> = edges.iter().map(|e| e.start).collect();
    signed_area_2d(&pts)
}

fn clean_wave_loop(mut edges: Vec<WaveEdge>) -> Option<Vec<WaveEdge>> {
    loop {
        let m = edges.len();
        if m < 3 {
            return None;
        }
        // Remove any collapsed edges (zero or reversed length along `dir`).
        let mut removed_any = false;
        let mut kept: Vec<WaveEdge> = Vec::with_capacity(m);
        for i in 0..m {
            let a = edges[i].start;
            let b = edges[(i + 1) % m].start;
            let proj = (b[0] - a[0]) * edges[i].dir[0] + (b[1] - a[1]) * edges[i].dir[1];
            if proj <= 1e-3 || dist_2d(a, b) <= 1e-3 {
                removed_any = true;
            } else {
                kept.push(edges[i].clone());
            }
        }
        edges = kept;
        if edges.len() < 3 {
            return None;
        }

        // Remove consecutive antiparallel 180-deg fold overlaps (e.g. a wavefront edge meeting
        // a parallel non-sloping notch edge head-on after a split).
        if edges.len() >= 2 {
            let mut trimmed_fold = false;
            let mut i = 0usize;
            while i < edges.len() && edges.len() >= 3 {
                let m = edges.len();
                let next_i = (i + 1) % m;
                let next2_i = (i + 2) % m;
                let dot = edges[i].dir[0] * edges[next_i].dir[0]
                    + edges[i].dir[1] * edges[next_i].dir[1];
                if dot < -1.0 + 1e-6 {
                    let a = edges[i].start;
                    let b = edges[next_i].start;
                    let c = edges[next2_i].start;
                    let len_a = dist_2d(a, b);
                    let len_b = dist_2d(b, c);
                    if (len_a - len_b).abs() <= 1e-3 {
                        // Equal-length spike: remove both edges.
                        if next_i > i {
                            edges.remove(next_i);
                            edges.remove(i);
                        } else {
                            edges.remove(i);
                            edges.remove(next_i);
                        }
                    } else if len_a > len_b {
                        // First edge is longer: shorten it to end at `c` by removing `next_i`.
                        edges.remove(next_i);
                    } else {
                        // Second edge is longer: start it at `a` and remove `i`.
                        edges[next_i].start = a;
                        edges.remove(i);
                    }
                    trimmed_fold = true;
                    break;
                }
                i += 1;
            }
            if trimmed_fold {
                continue;
            }
        }

        // Promote a collinear non-sloping edge (`plane_idx == None`, `speed == 0`) that has
        // become collinear same-direction with an adjacent active sloping wavefront edge
        // (e.g. a recessed cutout/notch top edge once the vertical notch side walls collapse).
        let mut promoted_any = false;
        let m = edges.len();
        if m >= 3 {
            for i in 0..m {
                if edges[i].plane_idx.is_some() || edges[i].speed > 1e-9 {
                    continue;
                }
                let prev = &edges[(i + m - 1) % m];
                let next = &edges[(i + 1) % m];
                let prev_col = prev.plane_idx.is_some()
                    && prev.speed > 1e-9
                    && (prev.dir[0] * edges[i].dir[0] + prev.dir[1] * edges[i].dir[1]
                        > 1.0 - 1e-6);
                let next_col = next.plane_idx.is_some()
                    && next.speed > 1e-9
                    && (next.dir[0] * edges[i].dir[0] + next.dir[1] * edges[i].dir[1]
                        > 1.0 - 1e-6);
                let donor = match (prev_col, next_col) {
                    (true, true) => {
                        if prev.speed >= next.speed {
                            Some((prev.plane_idx, prev.speed))
                        } else {
                            Some((next.plane_idx, next.speed))
                        }
                    }
                    (true, false) => Some((prev.plane_idx, prev.speed)),
                    (false, true) => Some((next.plane_idx, next.speed)),
                    (false, false) => None,
                };
                if let Some((p_idx, spd)) = donor {
                    edges[i].plane_idx = p_idx;
                    edges[i].speed = spd;
                    promoted_any = true;
                }
            }
        }

        // Merge consecutive collinear edges that share the same plane and speed.
        let mut merged: Vec<WaveEdge> = Vec::with_capacity(edges.len());
        let mut merged_any = false;
        for edge in edges {
            if let Some(last) = merged.last() {
                let same_dir = last.dir[0] * edge.dir[0] + last.dir[1] * edge.dir[1] > 1.0 - 1e-6;
                if same_dir
                    && last.plane_idx == edge.plane_idx
                    && (last.speed - edge.speed).abs() < 1e-6
                {
                    merged_any = true;
                    continue;
                }
            }
            merged.push(edge);
        }
        if merged.len() >= 2 {
            let last_idx = merged.len() - 1;
            let same_dir = merged[last_idx].dir[0] * merged[0].dir[0]
                + merged[last_idx].dir[1] * merged[0].dir[1]
                > 1.0 - 1e-6;
            if same_dir
                && merged[last_idx].plane_idx == merged[0].plane_idx
                && (merged[last_idx].speed - merged[0].speed).abs() < 1e-6
            {
                let start = merged[last_idx].start;
                merged.pop();
                if let Some(first) = merged.first_mut() {
                    first.start = start;
                }
                merged_any = true;
            }
        }
        edges = merged;
        if !removed_any && !promoted_any && !merged_any {
            break;
        }
    }

    if edges.len() < 3 || loop_signed_area(&edges) <= 1e-2 {
        return None;
    }
    if !edges.iter().any(|e| e.speed > 1e-9) {
        return None;
    }
    Some(edges)
}

/// If a cleaned loop has a reflex vertex touching a non-adjacent edge (or another vertex),
/// split it into two smaller CCW loops. Returns `None` if no split is needed.
fn try_split_wave_loop(edges: &[WaveEdge]) -> Option<(Vec<WaveEdge>, Vec<WaveEdge>)> {
    let m = edges.len();
    if m < 4 {
        return None;
    }
    const TOUCH_EPS: f64 = 1e-2;
    for k in 0..m {
        let prev_idx = (k + m - 1) % m;
        let p = edges[k].start;
        // Check if vertex k is reflex or pinched against a non-adjacent edge/vertex.
        let cross = edges[prev_idx].dir[0] * edges[k].dir[1]
            - edges[prev_idx].dir[1] * edges[k].dir[0];
        let is_reflex = cross < -1e-6;

        for j in 0..m {
            if j == k || j == prev_idx {
                continue;
            }
            let vj = edges[j].start;
            let vj_next = edges[(j + 1) % m].start;

            // Vertex-to-vertex pinch (can happen for reflex or symmetric collapse).
            if dist_2d(p, vj) < TOUCH_EPS && j != (k + 1) % m && k != (j + 1) % m {
                let mut loop_a = Vec::new();
                let mut idx = k;
                while idx != j {
                    loop_a.push(edges[idx].clone());
                    idx = (idx + 1) % m;
                }
                let mut loop_b = Vec::new();
                let mut idx2 = j;
                while idx2 != k {
                    loop_b.push(edges[idx2].clone());
                    idx2 = (idx2 + 1) % m;
                }
                return Some((loop_a, loop_b));
            }

            if !is_reflex {
                continue;
            }

            // Reflex vertex hitting the interior of non-adjacent edge `j`.
            if point_to_segment_dist_2d(p, vj, vj_next) < TOUCH_EPS
                && dist_2d(p, vj) >= TOUCH_EPS
                && dist_2d(p, vj_next) >= TOUCH_EPS
            {
                let e_j_first = edges[j].clone(); // starts at vj, ends at p
                let mut e_j_second = edges[j].clone();
                e_j_second.start = p; // starts at p, ends at vj_next

                // Loop A: k -> ... -> (j - 1) -> e_j_first (which closes back to p == edges[k].start)
                let mut loop_a = Vec::new();
                let mut idx = k;
                while idx != j {
                    loop_a.push(edges[idx].clone());
                    idx = (idx + 1) % m;
                }
                loop_a.push(e_j_first);

                // Loop B: e_j_second -> (j + 1) -> ... -> (k - 1) (which closes back to p)
                let mut loop_b = Vec::new();
                loop_b.push(e_j_second);
                let mut idx2 = (j + 1) % m;
                while idx2 != k {
                    loop_b.push(edges[idx2].clone());
                    idx2 = (idx2 + 1) % m;
                }
                return Some((loop_a, loop_b));
            }
        }
    }
    None
}

/// Propagate the inward roof wavefront from eave height (`h = 0`) to completion, collecting
/// planar convex roof face patches `(poly_2d, plane_idx)`.
fn build_patches_via_wavefront(
    pts: &[[f64; 2]],
    edge_plane_idx: &[Option<usize>],
    edge_speeds: &[f64],
) -> Vec<(Vec<[f64; 2]>, usize)> {
    let n = pts.len();
    let mut initial: Vec<WaveEdge> = Vec::with_capacity(n);
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        let dx = b[0] - a[0];
        let dy = b[1] - a[1];
        let len = dx.hypot(dy);
        if len < COORD_EPS {
            continue;
        }
        let dir = [dx / len, dy / len];
        let normal = [-dy / len, dx / len];
        initial.push(WaveEdge {
            plane_idx: edge_plane_idx[i],
            dir,
            normal,
            speed: edge_speeds[i],
            start: a,
        });
    }

    let Some(clean_init) = clean_wave_loop(initial) else {
        return Vec::new();
    };

    let mut active_loops: Vec<Vec<WaveEdge>> = vec![clean_init];
    let mut patches: Vec<(Vec<[f64; 2]>, usize)> = Vec::new();
    let max_iters = (n * 12).max(64);

    for _iter in 0..max_iters {
        if active_loops.is_empty() {
            break;
        }

        // Compute velocities for every active loop; drop any degenerate loop.
        let mut prepared: Vec<(Vec<WaveEdge>, Vec<[f64; 2]>)> =
            Vec::with_capacity(active_loops.len());
        for lp in active_loops.drain(..) {
            if let Some(vels) = compute_wave_velocities(&lp) {
                prepared.push((lp, vels));
            }
        }
        if prepared.is_empty() {
            break;
        }

        // Find the earliest strictly-positive event `dh_min` across all active loops
        // (edge collapse events AND reflex-vertex split events).
        let mut dh_min = f64::INFINITY;
        for (lp, vels) in &prepared {
            let m = lp.len();
            // 1. Edge collapse events.
            for k in 0..m {
                let next_k = (k + 1) % m;
                let a = lp[k].start;
                let b = lp[next_k].start;
                let len = (b[0] - a[0]) * lp[k].dir[0] + (b[1] - a[1]) * lp[k].dir[1];
                let dlen = (vels[next_k][0] - vels[k][0]) * lp[k].dir[0]
                    + (vels[next_k][1] - vels[k][1]) * lp[k].dir[1];
                if dlen < -1e-9 {
                    let t = (-len / dlen).max(0.0);
                    if t.is_finite() && t < dh_min {
                        dh_min = t;
                    }
                }
            }

            // 2. Reflex vertex split / vertex-vertex collision events.
            for k in 0..m {
                let prev_k = (k + m - 1) % m;
                let cross = lp[prev_k].dir[0] * lp[k].dir[1] - lp[prev_k].dir[1] * lp[k].dir[0];
                if cross >= -1e-6 {
                    continue;
                }
                let vk = lp[k].start;
                let vel_k = vels[k];
                for j in 0..m {
                    if j == k || j == prev_k {
                        continue;
                    }
                    let ej = &lp[j];
                    let vj = ej.start;
                    let dist0 = (vk[0] - vj[0]) * ej.normal[0] + (vk[1] - vj[1]) * ej.normal[1];
                    if dist0 <= 1e-6 {
                        continue;
                    }
                    let rate = vel_k[0] * ej.normal[0] + vel_k[1] * ej.normal[1] - ej.speed;
                    if rate >= -1e-9 {
                        continue;
                    }
                    let t = -dist0 / rate;
                    if !t.is_finite() || t <= 0.0 || t >= dh_min {
                        continue;
                    }
                    let next_j = (j + 1) % m;
                    let hit = [vk[0] + vel_k[0] * t, vk[1] + vel_k[1] * t];
                    let a_t = [vj[0] + vels[j][0] * t, vj[1] + vels[j][1] * t];
                    let b_t = [
                        lp[next_j].start[0] + vels[next_j][0] * t,
                        lp[next_j].start[1] + vels[next_j][1] * t,
                    ];
                    let seg_len =
                        (b_t[0] - a_t[0]) * ej.dir[0] + (b_t[1] - a_t[1]) * ej.dir[1];
                    if seg_len < -1e-3 {
                        continue;
                    }
                    let proj = (hit[0] - a_t[0]) * ej.dir[0] + (hit[1] - a_t[1]) * ej.dir[1];
                    if proj >= -1e-2 && proj <= seg_len + 1e-2 {
                        dh_min = t;
                    }
                }
            }
        }

        if !dh_min.is_finite() || dh_min <= 1e-9 {
            break;
        }

        // Advance all active loops by `dh_min`, emit swept roof patches, and resolve topology.
        let mut next_loops: Vec<Vec<WaveEdge>> = Vec::new();
        for (mut lp, vels) in prepared {
            let m = lp.len();
            let old_pts: Vec<[f64; 2]> = lp.iter().map(|e| e.start).collect();
            let new_pts: Vec<[f64; 2]> = lp
                .iter()
                .zip(vels.iter())
                .map(|(e, v)| [e.start[0] + v[0] * dh_min, e.start[1] + v[1] * dh_min])
                .collect();

            for k in 0..m {
                if let Some(p_idx) = lp[k].plane_idx {
                    let next_k = (k + 1) % m;
                    let quad = clean_poly_2d(&[
                        old_pts[k],
                        old_pts[next_k],
                        new_pts[next_k],
                        new_pts[k],
                    ]);
                    if quad.len() >= 3 && signed_area_2d(&quad) > 1e-2 {
                        patches.push((quad, p_idx));
                    }
                }
            }

            for (edge, np) in lp.iter_mut().zip(new_pts) {
                edge.start = np;
            }

            let mut stack: Vec<Vec<WaveEdge>> = Vec::new();
            if let Some(cleaned) = clean_wave_loop(lp) {
                stack.push(cleaned);
            }
            let mut split_guard = 0usize;
            while let Some(curr) = stack.pop() {
                if split_guard < 32 {
                    if let Some((la, lb)) = try_split_wave_loop(&curr) {
                        split_guard += 1;
                        if let Some(ca) = clean_wave_loop(la) {
                            stack.push(ca);
                        }
                        if let Some(cb) = clean_wave_loop(lb) {
                            stack.push(cb);
                        }
                        continue;
                    }
                }
                next_loops.push(curr);
            }
        }
        active_loops = next_loops;
    }

    patches
}

/// Fallback lower-envelope clipping for strictly convex footprints.
fn build_patches_convex_envelope(
    pts: &[[f64; 2]],
    planes: &[RoofPlane],
) -> Vec<(Vec<[f64; 2]>, usize)> {
    let mut patches = Vec::new();
    for p_idx in 0..planes.len() {
        let p_plane = planes[p_idx];
        let mut poly = pts.to_vec();
        for (q_idx, q_plane) in planes.iter().enumerate() {
            if q_idx == p_idx {
                continue;
            }
            let a = p_plane.g[0] - q_plane.g[0];
            let b = p_plane.g[1] - q_plane.g[1];
            let c = p_plane.c - q_plane.c;
            if a.hypot(b) < 1e-12 {
                if c > 1e-6 || (c.abs() <= 1e-6 && p_idx > q_idx) {
                    poly.clear();
                    break;
                }
                continue;
            }
            poly = clip_polygon_half_plane(&poly, a, b, c);
            if poly.len() < 3 {
                break;
            }
        }
        if poly.len() >= 3 && signed_area_2d(&poly) > 1e-2 {
            patches.push((poly, p_idx));
        }
    }
    patches
}

type Quant2d = (i64, i64);

#[inline]
fn quant_2d(p: [f64; 2]) -> Quant2d {
    (
        (p[0] * QUANT_SCALE_2D).round() as i64,
        (p[1] * QUANT_SCALE_2D).round() as i64,
    )
}

fn subdivide_patch_edges(poly: &[[f64; 2]], all_pts: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let n = poly.len();
    if n < 3 {
        return poly.to_vec();
    }
    let mut out = Vec::with_capacity(n + 4);
    for i in 0..n {
        let a = poly[i];
        let b = poly[(i + 1) % n];
        out.push(a);
        let dx = b[0] - a[0];
        let dy = b[1] - a[1];
        let len_sq = dx * dx + dy * dy;
        let len = len_sq.sqrt();
        if len < COORD_EPS {
            continue;
        }
        let mut splits: Vec<(f64, [f64; 2])> = Vec::new();
        for &w in all_pts {
            let wx = w[0] - a[0];
            let wy = w[1] - a[1];
            let t = (wx * dx + wy * dy) / len_sq;
            if t <= 1e-6 || t >= 1.0 - 1e-6 {
                continue;
            }
            let px = a[0] + t * dx;
            let py = a[1] + t * dy;
            if (w[0] - px).hypot(w[1] - py) < 1e-3 && dist_2d(w, a) > 1e-3 && dist_2d(w, b) > 1e-3 {
                splits.push((t, [px, py]));
            }
        }
        if !splits.is_empty() {
            splits.sort_by(|u, v| u.0.total_cmp(&v.0));
            for (_, sp) in splits {
                if out.last().is_none_or(|&prev| dist_2d(prev, sp) > 1e-3) {
                    out.push(sp);
                }
            }
        }
    }
    clean_poly_2d(&out)
}

#[inline]
fn push_tri_checked(
    verts: &mut Vec<[f64; 3]>,
    tris: &mut Vec<[u32; 3]>,
    a: [f64; 3],
    b: [f64; 3],
    c: [f64; 3],
) {
    let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let ac = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
    let cr = [
        ab[1] * ac[2] - ab[2] * ac[1],
        ab[2] * ac[0] - ab[0] * ac[2],
        ab[0] * ac[1] - ab[1] * ac[0],
    ];
    let area_sq = cr[0] * cr[0] + cr[1] * cr[1] + cr[2] * cr[2];
    if !area_sq.is_finite() || area_sq <= 1e-10 {
        return;
    }
    let base = verts.len() as u32;
    verts.push(a);
    verts.push(b);
    verts.push(c);
    tris.push([base, base + 1, base + 2]);
}

/// Emit an outward-facing vertical quad (or triangle) along `a -> b` from `[za_lo, zb_lo]` to
/// `[za_hi, zb_hi]`, subdividing vertical edges at `a` and `b` by any intermediate Z levels
/// present at those 2D corners so adjacent step/perimeter walls share exact matching half-edges.
#[allow(clippy::too_many_arguments)]
fn emit_vertical_wall_subdivided(
    verts: &mut Vec<[f64; 3]>,
    tris: &mut Vec<[u32; 3]>,
    a: [f64; 2],
    b: [f64; 2],
    za_lo: f64,
    zb_lo: f64,
    za_hi: f64,
    zb_hi: f64,
    vertex_zs: &HashMap<Quant2d, Vec<f64>>,
) {
    const Z_EPS: f64 = 1e-3;
    let qa = quant_2d(a);
    let qb = quant_2d(b);

    let mut chain_a: Vec<f64> = Vec::new();
    chain_a.push(za_lo);
    if za_hi > za_lo + Z_EPS {
        if let Some(zs) = vertex_zs.get(&qa) {
            for &z in zs {
                if z > za_lo + Z_EPS && z < za_hi - Z_EPS {
                    chain_a.push(z);
                }
            }
        }
        chain_a.push(za_hi);
    }

    let mut chain_b: Vec<f64> = Vec::new();
    chain_b.push(zb_lo);
    if zb_hi > zb_lo + Z_EPS {
        if let Some(zs) = vertex_zs.get(&qb) {
            for &z in zs {
                if z > zb_lo + Z_EPS && z < zb_hi - Z_EPS {
                    chain_b.push(z);
                }
            }
        }
        chain_b.push(zb_hi);
    }

    if chain_a.len() <= 2 && chain_b.len() <= 2 {
        let a_lo = [a[0], a[1], za_lo];
        let b_lo = [b[0], b[1], zb_lo];
        let a_hi = [a[0], a[1], za_hi.max(za_lo)];
        let b_hi = [b[0], b[1], zb_hi.max(zb_lo)];
        push_tri_checked(verts, tris, a_lo, b_lo, b_hi);
        push_tri_checked(verts, tris, a_lo, b_hi, a_hi);
        return;
    }

    let mut ring: Vec<[f64; 3]> = Vec::with_capacity(chain_a.len() + chain_b.len());
    ring.push([a[0], a[1], chain_a[0]]);
    for &z in &chain_b {
        ring.push([b[0], b[1], z]);
    }
    for &z in chain_a.iter().skip(1).rev() {
        ring.push([a[0], a[1], z]);
    }
    let center = [
        0.5 * (a[0] + b[0]),
        0.5 * (a[1] + b[1]),
        0.25 * (za_lo + zb_lo + za_hi.max(za_lo) + zb_hi.max(zb_lo)),
    ];
    let rlen = ring.len();
    for i in 0..rlen {
        push_tri_checked(verts, tris, center, ring[i], ring[(i + 1) % rlen]);
    }
}

/// Emit outward-facing vertical step wall along edge `a -> b` wherever `z_hi > z_lo`.
/// Outward normal faces right of `a -> b` (matching perimeter side walls of a CCW patch).
#[allow(clippy::too_many_arguments)]
fn emit_vertical_step_wall(
    verts: &mut Vec<[f64; 3]>,
    tris: &mut Vec<[u32; 3]>,
    a: [f64; 2],
    b: [f64; 2],
    za_lo: f64,
    zb_lo: f64,
    za_hi: f64,
    zb_hi: f64,
    vertex_zs: &HashMap<Quant2d, Vec<f64>>,
) {
    const STEP_EPS: f64 = 1e-3;
    let da = za_hi - za_lo;
    let db = zb_hi - zb_lo;
    if da <= STEP_EPS && db <= STEP_EPS {
        return;
    }
    if da >= -STEP_EPS && db >= -STEP_EPS {
        emit_vertical_wall_subdivided(
            verts, tris, a, b, za_lo, zb_lo, za_hi, zb_hi, vertex_zs,
        );
    } else if da > STEP_EPS && db < -STEP_EPS {
        let t = (da / (da - db)).clamp(0.0, 1.0);
        let m = [a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1])];
        let zm = za_lo + t * (zb_lo - za_lo);
        emit_vertical_wall_subdivided(verts, tris, a, m, za_lo, zm, za_hi, zm, vertex_zs);
    } else if db > STEP_EPS && da < -STEP_EPS {
        let t = (-da / (db - da)).clamp(0.0, 1.0);
        let m = [a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1])];
        let zm = za_lo + t * (zb_lo - za_lo);
        emit_vertical_wall_subdivided(verts, tris, m, b, zm, zb_lo, zm, zb_hi, vertex_zs);
    }
}

/// Build an exact watertight 3D pitched roof solid mesh from a footprint polygon, per-edge
/// slopes, optional openings, eave elevation, and plumb thickness.
///
/// Falls back cleanly to a flat roof extrusion when no edge defines a positive slope.
pub fn build_pitched_roof_mesh(
    outer_xy: &[[f64; 2]],
    edge_slopes: &[RoofEdgeSlope],
    holes_xy: &[Vec<[f64; 2]>],
    z_eave_mm: f64,
    thickness_mm: f64,
) -> Option<RawMesh> {
    if outer_xy.len() < 3 || !z_eave_mm.is_finite() || !thickness_mm.is_finite() || thickness_mm <= 1e-4
    {
        return None;
    }

    let (pts, slopes) = normalize_ring_and_slopes_ccw(outer_xy, edge_slopes);
    if pts.len() < 3 {
        return None;
    }

    // Build plane equations and wavefront speeds for every edge.
    let n = pts.len();
    let mut planes: Vec<RoofPlane> = Vec::new();
    let mut edge_plane_idx: Vec<Option<usize>> = vec![None; n];
    let mut edge_speeds: Vec<f64> = vec![0.0; n];

    for i in 0..n {
        let Some(deg) = slopes[i].effective_deg() else {
            continue;
        };
        let a = pts[i];
        let b = pts[(i + 1) % n];
        let dx = b[0] - a[0];
        let dy = b[1] - a[1];
        let len = dx.hypot(dy);
        if len < COORD_EPS {
            continue;
        }
        // CCW ring: inward unit normal points to the left of (a -> b).
        let n_in = [-dy / len, dx / len];
        let rad = deg.to_radians();
        let tan_s = rad.tan();
        let cos_s = rad.cos();
        if !tan_s.is_finite() || !cos_s.is_finite() || tan_s <= 1e-6 || cos_s <= 1e-6 {
            continue;
        }
        let g = [n_in[0] * tan_s, n_in[1] * tan_s];
        let c = z_eave_mm - (g[0] * a[0] + g[1] * a[1]);
        let dz = thickness_mm / cos_s;
        let existing_idx = planes.iter().position(|p| {
            (p.g[0] - g[0]).abs() < 1e-6
                && (p.g[1] - g[1]).abs() < 1e-6
                && (p.c - c).abs() < 1e-2
                && (p.dz - dz).abs() < 1e-2
        });
        let p_idx = match existing_idx {
            Some(idx) => idx,
            None => {
                let idx = planes.len();
                planes.push(RoofPlane { g, c, dz });
                idx
            }
        };
        edge_plane_idx[i] = Some(p_idx);
        edge_speeds[i] = 1.0 / tan_s;
    }

    // No sloping edge -> standard flat roof extrusion [z_eave, z_eave + thickness].
    if planes.is_empty() {
        return extruded_polygon_prism_with_holes(
            &pts,
            holes_xy,
            z_eave_mm,
            z_eave_mm + thickness_mm,
        );
    }

    // Single-plane fast path: when all sloping edges define the exact same mathematical
    // inclined plane (a single sloping edge or multiple collinear eave segments separated by
    // cutouts/notches), shear the exact 2D triangulated polygon-with-holes prism directly onto
    // `[z_under(x,y), z_top(x,y)]`. Since the shear has positive Jacobian `dz > 0`, it is
    // strictly orientation-preserving, watertight, and exact for arbitrary non-convex notches
    // and interior openings with zero BSP CSG overhead.
    if planes.len() == 1 {
        let plane = planes[0];
        if let Some((mut verts, tris)) =
            extruded_polygon_prism_with_holes(&pts, holes_xy, 0.0, 1.0)
        {
            for v in &mut verts {
                let p2 = [v[0], v[1]];
                v[2] = if v[2] < 0.5 {
                    plane.z_under(p2)
                } else {
                    plane.z_top(p2)
                };
            }
            return Some((verts, tris));
        }
    }

    // Primary solver: weighted straight-skeleton wavefront propagation (handles convex and
    // non-convex footprints, including valleys at reflex corners, gables, hips, sheds, and
    // mixed slopes). Fall back to exact convex half-plane envelope if wavefront coverage
    // is incomplete on a convex polygon.
    let footprint_area = signed_area_2d(&pts);
    let mut raw_patches = build_patches_via_wavefront(&pts, &edge_plane_idx, &edge_speeds);
    let wave_area: f64 = raw_patches.iter().map(|(p, _)| signed_area_2d(p)).sum();
    if is_convex_ccw(&pts)
        && (raw_patches.is_empty() || (wave_area - footprint_area).abs() > footprint_area * 1e-3)
    {
        raw_patches = build_patches_convex_envelope(&pts, &planes);
    }

    if raw_patches.is_empty() {
        return extruded_polygon_prism_with_holes(
            &pts,
            holes_xy,
            z_eave_mm,
            z_eave_mm + thickness_mm,
        );
    }

    // Collect all unique 2D vertices across patches and resolve T-junctions on shared edges.
    let mut all_pts_2d: Vec<[f64; 2]> = Vec::new();
    for (poly, _) in &raw_patches {
        for &p in poly {
            if !all_pts_2d.iter().any(|&q| dist_2d(p, q) < 1e-3) {
                all_pts_2d.push(p);
            }
        }
    }

    let patches: Vec<(Vec<[f64; 2]>, usize)> = raw_patches
        .into_iter()
        .filter_map(|(poly, p_idx)| {
            let sub = subdivide_patch_edges(&poly, &all_pts_2d);
            (sub.len() >= 3 && signed_area_2d(&sub) > 1e-2).then_some((sub, p_idx))
        })
        .collect();

    if patches.is_empty() {
        return extruded_polygon_prism_with_holes(
            &pts,
            holes_xy,
            z_eave_mm,
            z_eave_mm + thickness_mm,
        );
    }

    // Map every directed 2D half-edge `(qa, qb)` to its owning patch index, and collect all
    // Z levels appearing at each 2D vertex so vertical walls subdivide cleanly at T-junctions.
    let mut edge_owner: HashMap<(Quant2d, Quant2d), usize> = HashMap::new();
    let mut vertex_zs: HashMap<Quant2d, Vec<f64>> = HashMap::new();
    for (patch_idx, (poly, plane_idx)) in patches.iter().enumerate() {
        let plane = planes[*plane_idx];
        let m = poly.len();
        for i in 0..m {
            let p = poly[i];
            let qa = quant_2d(p);
            let qb = quant_2d(poly[(i + 1) % m]);
            if qa != qb {
                edge_owner.insert((qa, qb), patch_idx);
            }
            let zb = plane.z_under(p);
            let zt = zb + plane.dz;
            let entry = vertex_zs.entry(qa).or_default();
            if !entry.iter().any(|&z| (z - zb).abs() < 1e-3) {
                entry.push(zb);
            }
            if !entry.iter().any(|&z| (z - zt).abs() < 1e-3) {
                entry.push(zt);
            }
        }
    }
    for zs in vertex_zs.values_mut() {
        zs.sort_by(|u, v| u.total_cmp(v));
    }

    // Stitch top faces, bottom faces, perimeter side/gable walls, and internal step walls.
    let mut verts: Vec<[f64; 3]> = Vec::new();
    let mut tris: Vec<[u32; 3]> = Vec::new();

    for (poly, plane_idx) in &patches {
        let plane = planes[*plane_idx];
        let m = poly.len();
        let inv_m = 1.0 / (m as f64);
        let c_xy = poly.iter().fold([0.0, 0.0], |acc, p| {
            [acc[0] + p[0] * inv_m, acc[1] + p[1] * inv_m]
        });
        let c_bot = [c_xy[0], c_xy[1], plane.z_under(c_xy)];
        let c_top = [c_xy[0], c_xy[1], plane.z_top(c_xy)];

        for i in 0..m {
            let a = poly[i];
            let b = poly[(i + 1) % m];
            let qa = quant_2d(a);
            let qb = quant_2d(b);
            if qa == qb {
                continue;
            }
            let za_bot = plane.z_under(a);
            let zb_bot = plane.z_under(b);
            let za_top = za_bot + plane.dz;
            let zb_top = zb_bot + plane.dz;

            let a_bot = [a[0], a[1], za_bot];
            let b_bot = [b[0], b[1], zb_bot];
            let a_top = [a[0], a[1], za_top];
            let b_top = [b[0], b[1], zb_top];

            // Top face (CCW in XY -> +Z outward) & bottom face (CW in XY -> -Z outward).
            push_tri_checked(&mut verts, &mut tris, c_top, a_top, b_top);
            push_tri_checked(&mut verts, &mut tris, c_bot, b_bot, a_bot);

            match edge_owner.get(&(qb, qa)).copied() {
                None => {
                    // Outer perimeter edge (eave or gable end): full vertical side wall.
                    emit_vertical_wall_subdivided(
                        &mut verts, &mut tris, a, b, za_bot, zb_bot, za_top, zb_top, &vertex_zs,
                    );
                }
                Some(nb_patch_idx) => {
                    let nb_plane = planes[patches[nb_patch_idx].1];
                    let nb_za_bot = nb_plane.z_under(a);
                    let nb_zb_bot = nb_plane.z_under(b);
                    let nb_za_top = nb_za_bot + nb_plane.dz;
                    let nb_zb_top = nb_zb_bot + nb_plane.dz;

                    // Top step where this patch sits higher than its neighbor (e.g. steeper slope).
                    emit_vertical_step_wall(
                        &mut verts, &mut tris, a, b, nb_za_top, nb_zb_top, za_top, zb_top,
                        &vertex_zs,
                    );
                    // Bottom step where this patch sits lower than its neighbor.
                    emit_vertical_step_wall(
                        &mut verts, &mut tris, a, b, za_bot, zb_bot, nb_za_bot, nb_zb_bot,
                        &vertex_zs,
                    );
                }
            }
        }
    }

    if tris.is_empty() {
        return extruded_polygon_prism_with_holes(
            &pts,
            holes_xy,
            z_eave_mm,
            z_eave_mm + thickness_mm,
        );
    }

    let mut mesh = (verts, tris);
    orient_closed_shells_outward(&mut mesh);

    // Cut optional roof openings via vertical void prism CSG subtraction.
    if !holes_xy.is_empty() {
        let (z_min, z_max) = mesh.0.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| {
            (lo.min(v[2]), hi.max(v[2]))
        });
        if z_min.is_finite() && z_max.is_finite() {
            for hole in holes_xy {
                if hole.len() < 3 {
                    continue;
                }
                if let Some(void_prism) =
                    extruded_polygon_prism_with_holes(hole, &[], z_min - 500.0, z_max + 500.0)
                {
                    if let Some(cut) = subtract_mesh(&mesh, &void_prism) {
                        if !cut.1.is_empty() {
                            mesh = cut;
                        }
                    }
                }
            }
        }
    }

    Some(mesh)
}

/// Convenience builder directly from a Scene IR `roof` JSON element
/// (handles both extrusion roofs and pitched/flat footprint roofs).
pub fn build_roof_mesh_from_ir(
    el: &Value,
    holes_xy: &[Vec<[f64; 2]>],
    scale: f64,
    z_eave_mm: f64,
    thickness_mm: f64,
) -> Option<RawMesh> {
    if crate::roof_extrusion::roof_has_extrusion(el) {
        return crate::roof_extrusion::build_extrusion_roof_mesh_from_ir(el, scale, thickness_mm);
    }
    let (pts_xy, edge_slopes, _) = extract_roof_boundary_and_slopes(el, scale);
    build_pitched_roof_mesh(&pts_xy, &edge_slopes, holes_xy, z_eave_mm, thickness_mm)
}

/// Summary of a roof element's geometry for inspector HUD dimensions.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RoofGeomSummary {
    pub max_underside_z_mm: f64,
    pub max_top_z_mm: f64,
    pub primary_slope_deg: Option<f64>,
    pub has_gable_edges: bool,
}

/// Compute ridge elevation and primary slope summary for an IR roof element.
pub fn summarize_roof_geom(
    el: &Value,
    scale: f64,
    z_eave_mm: f64,
    thickness_mm: f64,
) -> Option<RoofGeomSummary> {
    if crate::roof_extrusion::roof_has_extrusion(el) {
        return crate::roof_extrusion::summarize_extrusion_roof_geom(el, scale, thickness_mm);
    }
    let (pts_xy, edge_slopes, _) = extract_roof_boundary_and_slopes(el, scale);
    if pts_xy.len() < 3 {
        return None;
    }
    let primary_slope_deg = edge_slopes.iter().find_map(RoofEdgeSlope::effective_deg);
    let has_gable_edges = primary_slope_deg.is_some()
        && edge_slopes.iter().any(|e| e.effective_deg().is_none());
    let mesh = build_pitched_roof_mesh(&pts_xy, &edge_slopes, &[], z_eave_mm, thickness_mm)?;
    let max_top_z_mm = mesh
        .0
        .iter()
        .map(|v| v[2])
        .fold(f64::NEG_INFINITY, f64::max);
    let max_dz = edge_slopes
        .iter()
        .filter_map(RoofEdgeSlope::effective_deg)
        .map(|deg| thickness_mm / deg.to_radians().cos())
        .fold(thickness_mm, f64::max);
    let max_underside_z_mm = if primary_slope_deg.is_some() {
        max_top_z_mm - max_dz
    } else {
        z_eave_mm
    };
    Some(RoofGeomSummary {
        max_underside_z_mm,
        max_top_z_mm,
        primary_slope_deg,
        has_gable_edges,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::csg::{mesh_is_closed, mesh_signed_volume};
    use serde_json::json;

    fn rect_ccw(w: f64, d: f64) -> Vec<[f64; 2]> {
        vec![[0.0, 0.0], [w, 0.0], [w, d], [0.0, d]]
    }

    /// Sample the lowest Z (underside) of all triangles covering `(x, y)` in XY projection.
    fn sample_underside_z(mesh: &RawMesh, x: f64, y: f64) -> Option<f64> {
        let (verts, tris) = mesh;
        let mut best: Option<f64> = None;
        for &[i0, i1, i2] in tris {
            let a = verts[i0 as usize];
            let b = verts[i1 as usize];
            let c = verts[i2 as usize];
            let denom = (b[1] - c[1]) * (a[0] - c[0]) + (c[0] - b[0]) * (a[1] - c[1]);
            if denom.abs() < 1e-6 {
                continue; // vertical wall triangle
            }
            let u = ((b[1] - c[1]) * (x - c[0]) + (c[0] - b[0]) * (y - c[1])) / denom;
            let v = ((c[1] - a[1]) * (x - c[0]) + (a[0] - c[0]) * (y - c[1])) / denom;
            let w = 1.0 - u - v;
            if u >= -1e-5 && v >= -1e-5 && w >= -1e-5 {
                let z = u * a[2] + v * b[2] + w * c[2];
                best = Some(best.map_or(z, |prev| prev.min(z)));
            }
        }
        best
    }

    #[test]
    fn gable_roof_8000x6000_at_30deg_has_exact_ridge_height_volume_and_watertight_shell() {
        let pts = rect_ccw(8000.0, 6000.0);
        let slopes = vec![
            RoofEdgeSlope::sloped(30.0),
            RoofEdgeSlope::gable(),
            RoofEdgeSlope::sloped(30.0),
            RoofEdgeSlope::gable(),
        ];
        let z_eave = 3000.0;
        let thick = 250.0;
        let mesh = build_pitched_roof_mesh(&pts, &slopes, &[], z_eave, thick)
            .expect("gable roof mesh");

        assert!(mesh_is_closed(&mesh), "gable roof mesh must be watertight");

        let expected_ridge_under = z_eave + 3000.0 * 30.0_f64.to_radians().tan();
        let expected_dz = thick / 30.0_f64.to_radians().cos();
        let expected_ridge_top = expected_ridge_under + expected_dz;

        let max_z = mesh.0.iter().map(|v| v[2]).fold(f64::NEG_INFINITY, f64::max);
        let min_z = mesh.0.iter().map(|v| v[2]).fold(f64::INFINITY, f64::min);
        assert!((min_z - z_eave).abs() < 0.1, "min_z={min_z} expected={z_eave}");
        assert!(
            (max_z - expected_ridge_top).abs() < 0.1,
            "max_z={max_z} expected={expected_ridge_top}"
        );

        let ridge_under_at_ends: Vec<f64> = mesh
            .0
            .iter()
            .filter(|v| (v[0].abs() < 0.5 || (v[0] - 8000.0).abs() < 0.5) && (v[1] - 3000.0).abs() < 0.5)
            .map(|v| v[2])
            .collect();
        assert!(
            ridge_under_at_ends
                .iter()
                .any(|&z| (z - expected_ridge_under).abs() < 0.1),
            "expected gable end ridge underside at {expected_ridge_under}, got {:?}",
            ridge_under_at_ends
        );

        let expected_vol = 8000.0 * 6000.0 * expected_dz;
        let vol = mesh_signed_volume(&mesh);
        assert!(
            (vol - expected_vol).abs() / expected_vol < 1e-5,
            "vol={vol} expected={expected_vol}"
        );
    }

    #[test]
    fn hip_roof_8000x6000_at_30deg_is_watertight_and_hips_at_ends() {
        let pts = rect_ccw(8000.0, 6000.0);
        let slopes = vec![RoofEdgeSlope::sloped(30.0); 4];
        let z_eave = 3000.0;
        let thick = 200.0;
        let mesh = build_pitched_roof_mesh(&pts, &slopes, &[], z_eave, thick)
            .expect("hip roof mesh");

        assert!(mesh_is_closed(&mesh), "hip roof mesh must be watertight");

        let expected_dz = thick / 30.0_f64.to_radians().cos();
        let expected_ridge_top = z_eave + 3000.0 * 30.0_f64.to_radians().tan() + expected_dz;
        let max_z = mesh.0.iter().map(|v| v[2]).fold(f64::NEG_INFINITY, f64::max);
        assert!((max_z - expected_ridge_top).abs() < 0.1);

        let end_max_z = mesh
            .0
            .iter()
            .filter(|v| v[0].abs() < 0.5)
            .map(|v| v[2])
            .fold(f64::NEG_INFINITY, f64::max);
        assert!(
            (end_max_z - (z_eave + expected_dz)).abs() < 0.1,
            "hipped end must stay at eave height, got {end_max_z}"
        );
    }

    #[test]
    fn shed_roof_single_sloping_edge_rises_across_full_span() {
        let pts = rect_ccw(8000.0, 6000.0);
        let slopes = vec![
            RoofEdgeSlope::sloped(15.0),
            RoofEdgeSlope::gable(),
            RoofEdgeSlope::gable(),
            RoofEdgeSlope::gable(),
        ];
        let z_eave = 2800.0;
        let thick = 200.0;
        let mesh = build_pitched_roof_mesh(&pts, &slopes, &[], z_eave, thick)
            .expect("shed roof mesh");

        assert!(mesh_is_closed(&mesh), "shed roof mesh must be watertight");

        let expected_dz = thick / 15.0_f64.to_radians().cos();
        let expected_top = z_eave + 6000.0 * 15.0_f64.to_radians().tan() + expected_dz;
        let max_z = mesh.0.iter().map(|v| v[2]).fold(f64::NEG_INFINITY, f64::max);
        assert!((max_z - expected_top).abs() < 0.1);
    }

    #[test]
    fn mixed_slope_gable_roof_seals_ridge_step_watertight() {
        let pts = rect_ccw(8000.0, 6000.0);
        let slopes = vec![
            RoofEdgeSlope::sloped(25.0),
            RoofEdgeSlope::gable(),
            RoofEdgeSlope::sloped(40.0),
            RoofEdgeSlope::gable(),
        ];
        let z_eave = 3000.0;
        let thick = 250.0;
        let mesh = build_pitched_roof_mesh(&pts, &slopes, &[], z_eave, thick)
            .expect("mixed slope roof mesh");

        assert!(
            mesh_is_closed(&mesh),
            "mixed slope roof mesh must be watertight with sealed ridge step"
        );

        let t1 = 25.0_f64.to_radians().tan();
        let t2 = 40.0_f64.to_radians().tan();
        let y_ridge = 6000.0 * t2 / (t1 + t2);
        let expected_under = z_eave + y_ridge * t1;
        let expected_top = expected_under + thick / 40.0_f64.to_radians().cos();
        let max_z = mesh.0.iter().map(|v| v[2]).fold(f64::NEG_INFINITY, f64::max);
        assert!(
            (max_z - expected_top).abs() < 0.1,
            "max_z={max_z} expected={expected_top}"
        );
    }

    #[test]
    fn clockwise_boundary_reindexes_edge_slopes_correctly() {
        let el = json!({
            "kind": "roof",
            "boundary": [
                { "type": "line", "start": [0.0, 0.0, 3000.0], "end": [0.0, 6000.0, 3000.0] },
                { "type": "line", "start": [0.0, 6000.0, 3000.0], "end": [8000.0, 6000.0, 3000.0] },
                { "type": "line", "start": [8000.0, 6000.0, 3000.0], "end": [8000.0, 0.0, 3000.0] },
                { "type": "line", "start": [8000.0, 0.0, 3000.0], "end": [0.0, 0.0, 3000.0] }
            ],
            "edge_slopes": [
                { "defines_slope": false },
                { "defines_slope": true, "slope_deg": 30.0 },
                { "defines_slope": false },
                { "defines_slope": true, "slope_deg": 30.0 }
            ]
        });
        let mesh = build_roof_mesh_from_ir(&el, &[], 1.0, 3000.0, 200.0)
            .expect("cw gable roof mesh");
        assert!(mesh_is_closed(&mesh));
        let expected_top = 3000.0 + 3000.0 * 30.0_f64.to_radians().tan() + 200.0 / 30.0_f64.to_radians().cos();
        let max_z = mesh.0.iter().map(|v| v[2]).fold(f64::NEG_INFINITY, f64::max);
        assert!((max_z - expected_top).abs() < 0.1);
    }

    #[test]
    fn flat_roof_fallback_when_no_sloping_edges() {
        let pts = rect_ccw(5000.0, 4000.0);
        let slopes = vec![RoofEdgeSlope::gable(); 4];
        let mesh = build_pitched_roof_mesh(&pts, &slopes, &[], 3000.0, 250.0)
            .expect("flat fallback mesh");
        assert!(mesh_is_closed(&mesh));
        let max_z = mesh.0.iter().map(|v| v[2]).fold(f64::NEG_INFINITY, f64::max);
        assert!((max_z - 3250.0).abs() < 0.1);
    }

    #[test]
    fn pitched_roof_with_opening_subtracts_cleanly() {
        let pts = rect_ccw(8000.0, 6000.0);
        let slopes = vec![
            RoofEdgeSlope::sloped(30.0),
            RoofEdgeSlope::gable(),
            RoofEdgeSlope::sloped(30.0),
            RoofEdgeSlope::gable(),
        ];
        let hole = vec![[3000.0, 1000.0], [5000.0, 1000.0], [5000.0, 2000.0], [3000.0, 2000.0]];
        let full = build_pitched_roof_mesh(&pts, &slopes, &[], 3000.0, 250.0).expect("full");
        let with_hole = build_pitched_roof_mesh(&pts, &slopes, &[hole], 3000.0, 250.0)
            .expect("with hole");
        assert!(mesh_is_closed(&with_hole));
        let dz = 250.0 / 30.0_f64.to_radians().cos();
        let expected_vol = (8000.0 * 6000.0 - 2000.0 * 1000.0) * dz;
        let vol = mesh_signed_volume(&with_hole);
        assert!(
            (vol - expected_vol).abs() / expected_vol < 1e-4,
            "full={} hole={} expected={}",
            mesh_signed_volume(&full),
            vol,
            expected_vol
        );
    }

    #[test]
    fn non_convex_l_shaped_hip_roof_forms_continuous_ridges_clean_valley_and_exact_volume() {
        let l_shape = vec![
            [0.0, 0.0],
            [10000.0, 0.0],
            [10000.0, 4000.0],
            [4000.0, 4000.0],
            [4000.0, 10000.0],
            [0.0, 10000.0],
        ];
        let slopes = vec![RoofEdgeSlope::sloped(30.0); 6];
        let z_eave = 3000.0;
        let thick = 250.0;
        let mesh = build_pitched_roof_mesh(&l_shape, &slopes, &[], z_eave, thick)
            .expect("L-shape roof");

        assert!(mesh_is_closed(&mesh), "L-shape hip roof must be watertight");

        let tan30 = 30.0_f64.to_radians().tan();
        let dz = thick / 30.0_f64.to_radians().cos();
        let expected_ridge_under = z_eave + 2000.0 * tan30;
        let expected_ridge_top = expected_ridge_under + dz;

        let min_z = mesh.0.iter().map(|v| v[2]).fold(f64::INFINITY, f64::min);
        let max_z = mesh.0.iter().map(|v| v[2]).fold(f64::NEG_INFINITY, f64::max);
        assert!((min_z - z_eave).abs() < 0.1, "min_z={min_z}");
        assert!(
            (max_z - expected_ridge_top).abs() < 0.1,
            "max_z={max_z} expected={expected_ridge_top}"
        );

        // Wing ridges must run continuously across x=4000 and y=4000 into (2000, 2000) with zero cliffs!
        for &(rx, ry) in &[
            (2000.0, 2000.0),
            (4000.0, 2000.0),
            (6000.0, 2000.0),
            (2000.0, 4000.0),
            (2000.0, 6000.0),
        ] {
            let z_u = sample_underside_z(&mesh, rx, ry).expect("ridge point covered");
            assert!(
                (z_u - expected_ridge_under).abs() < 0.5,
                "ridge at ({rx},{ry}): z_under={z_u} expected={expected_ridge_under}"
            );
        }

        // Clean valley along the diagonal from (2000, 2000) to (4000, 4000): at (3000, 3000),
        // inward distance from y=4000 and x=4000 is 1000 mm -> z_under = z_eave + 1000*tan(30).
        let z_valley = sample_underside_z(&mesh, 3000.0, 3000.0).expect("valley midpoint covered");
        let expected_valley = z_eave + 1000.0 * tan30;
        assert!(
            (z_valley - expected_valley).abs() < 0.5,
            "valley at (3000,3000): z={z_valley} expected={expected_valley}"
        );

        // Exact Cavalieri volume: (10000*4000 + 4000*6000) * thickness / cos(30).
        let plan_area = 10000.0 * 4000.0 + 4000.0 * 6000.0;
        let expected_vol = plan_area * dz;
        let vol = mesh_signed_volume(&mesh);
        assert!(
            (vol - expected_vol).abs() / expected_vol < 1e-5,
            "L-shape vol={vol} expected={expected_vol}"
        );
    }

    #[test]
    fn asymmetric_l_shaped_hip_roof_resolves_split_event_watertight_with_exact_volume() {
        // Bottom wing 6000 mm deep, upper wing 4000 mm wide -> triggers a true split event
        // where reflex vertex (4000, 6000) hits edge x=0 at (2000, 4000) before bottom ridge finishes.
        let l_asym = vec![
            [0.0, 0.0],
            [10000.0, 0.0],
            [10000.0, 6000.0],
            [4000.0, 6000.0],
            [4000.0, 10000.0],
            [0.0, 10000.0],
        ];
        let slopes = vec![RoofEdgeSlope::sloped(30.0); 6];
        let z_eave = 3000.0;
        let thick = 250.0;
        let mesh = build_pitched_roof_mesh(&l_asym, &slopes, &[], z_eave, thick)
            .expect("asymmetric L-shape roof");

        assert!(mesh_is_closed(&mesh), "asymmetric L-shape roof must be watertight");

        let tan30 = 30.0_f64.to_radians().tan();
        let dz = thick / 30.0_f64.to_radians().cos();
        let expected_max_top = z_eave + 3000.0 * tan30 + dz;
        let max_z = mesh.0.iter().map(|v| v[2]).fold(f64::NEG_INFINITY, f64::max);
        assert!(
            (max_z - expected_max_top).abs() < 0.1,
            "max_z={max_z} expected={expected_max_top}"
        );

        let plan_area = 10000.0 * 6000.0 + 4000.0 * 4000.0;
        let expected_vol = plan_area * dz;
        let vol = mesh_signed_volume(&mesh);
        assert!(
            (vol - expected_vol).abs() / expected_vol < 1e-5,
            "asym L-shape vol={vol} expected={expected_vol}"
        );
    }

    /// Build a 27000 x 7000 mm CCW roof contour with four 4000 x 2000 mm rectangular cutouts
    /// notched along the lower edge (y = 0).
    /// Returns `(pts, lower_eave_indices, top_eave_index)`.
    fn notched_27x7_contour() -> (Vec<[f64; 2]>, Vec<usize>, usize) {
        let mut pts = Vec::new();
        let mut lower_eave_indices = Vec::new();
        let cutouts = [
            (2000.0, 6000.0),
            (8000.0, 12000.0),
            (14000.0, 18000.0),
            (20000.0, 24000.0),
        ];
        let mut x = 0.0;
        for (c0, c1) in cutouts {
            lower_eave_indices.push(pts.len());
            pts.push([x, 0.0]);
            pts.push([c0, 0.0]);
            pts.push([c0, 2000.0]);
            pts.push([c1, 2000.0]);
            x = c1;
        }
        lower_eave_indices.push(pts.len());
        pts.push([x, 0.0]);
        pts.push([27000.0, 0.0]);
        let top_eave_index = pts.len();
        pts.push([27000.0, 7000.0]);
        pts.push([0.0, 7000.0]);
        (pts, lower_eave_indices, top_eave_index)
    }

    #[test]
    fn arc251_single_slope_27x7m_four_cutouts_along_lower_edge_exact_mesh_and_volume() {
        let (pts, lower_idxs, top_idx) = notched_27x7_contour();
        let z_eave = 3000.0;
        let thick = 250.0;
        let tan30 = 30.0_f64.to_radians().tan();
        let dz = thick / 30.0_f64.to_radians().cos();
        let plan_area = 27000.0 * 7000.0 - 4.0 * 4000.0 * 2000.0; // 157_000_000 mm^2
        let expected_vol = plan_area * dz;

        // Case A: single sloping edge on the top long edge (y = 7000), all other edges non-sloping.
        let mut slopes_top = vec![RoofEdgeSlope::gable(); pts.len()];
        slopes_top[top_idx] = RoofEdgeSlope::sloped(30.0);
        let mesh_top = build_pitched_roof_mesh(&pts, &slopes_top, &[], z_eave, thick)
            .expect("notched single-slope top mesh");
        assert!(mesh_is_closed(&mesh_top), "Case A mesh must be watertight");
        let vol_top = mesh_signed_volume(&mesh_top);
        assert!(
            (vol_top - expected_vol).abs() / expected_vol < 1e-3,
            "Case A volume mismatch: got={vol_top} expected={expected_vol}"
        );
        for &(px, py) in &[
            (1000.0, 1000.0),
            (7000.0, 1000.0),
            (13000.0, 1000.0),
            (19000.0, 1000.0),
            (25500.0, 1000.0),
            (4000.0, 4500.0),
            (10000.0, 4500.0),
            (16000.0, 4500.0),
            (22000.0, 4500.0),
        ] {
            let z = sample_underside_z(&mesh_top, px, py)
                .unwrap_or_else(|| panic!("Case A missing roof face at ({px}, {py})"));
            let exp_z = z_eave + (7000.0 - py) * tan30;
            assert!(
                (z - exp_z).abs() < 0.5,
                "Case A ({px},{py}): z={z} expected={exp_z}"
            );
        }
        for &(cx, cy) in &[(4000.0, 1000.0), (10000.0, 1000.0), (16000.0, 1000.0), (22000.0, 1000.0)] {
            assert!(
                sample_underside_z(&mesh_top, cx, cy).is_none(),
                "Case A cutout ({cx},{cy}) must be empty"
            );
        }

        // Case B: collinear sloping edges along the lower edge (y = 0) separated by the 4 cutouts.
        let mut slopes_bot = vec![RoofEdgeSlope::gable(); pts.len()];
        for idx in lower_idxs {
            slopes_bot[idx] = RoofEdgeSlope::sloped(30.0);
        }
        let mesh_bot = build_pitched_roof_mesh(&pts, &slopes_bot, &[], z_eave, thick)
            .expect("notched single-slope bottom mesh");
        assert!(mesh_is_closed(&mesh_bot), "Case B mesh must be watertight");
        let vol_bot = mesh_signed_volume(&mesh_bot);
        assert!(
            (vol_bot - expected_vol).abs() / expected_vol < 1e-3,
            "Case B volume mismatch: got={vol_bot} expected={expected_vol}"
        );
        for &(px, py) in &[
            (1000.0, 1000.0),
            (7000.0, 1000.0),
            (13000.0, 1000.0),
            (19000.0, 1000.0),
            (25500.0, 1000.0),
            (4000.0, 4500.0),
            (10000.0, 4500.0),
            (16000.0, 4500.0),
            (22000.0, 4500.0),
        ] {
            let z = sample_underside_z(&mesh_bot, px, py)
                .unwrap_or_else(|| panic!("Case B missing roof face at ({px}, {py})"));
            let exp_z = z_eave + py * tan30;
            assert!(
                (z - exp_z).abs() < 0.5,
                "Case B ({px},{py}): z={z} expected={exp_z}"
            );
        }
        let min_z = mesh_bot.0.iter().map(|v| v[2]).fold(f64::INFINITY, f64::min);
        let max_z = mesh_bot.0.iter().map(|v| v[2]).fold(f64::NEG_INFINITY, f64::max);
        assert!((min_z - z_eave).abs() < 0.1, "min_z={min_z}");
        assert!(
            (max_z - (z_eave + 7000.0 * tan30 + dz)).abs() < 0.1,
            "max_z={max_z}"
        );
    }

    #[test]
    fn arc251_single_slope_27x7m_with_cutouts_and_interior_openings() {
        let (pts, lower_idxs, _) = notched_27x7_contour();
        let mut slopes = vec![RoofEdgeSlope::gable(); pts.len()];
        for idx in lower_idxs {
            slopes[idx] = RoofEdgeSlope::sloped(30.0);
        }
        let holes = vec![
            vec![[3000.0, 3500.0], [6000.0, 3500.0], [6000.0, 5000.0], [3000.0, 5000.0]],
            vec![[15000.0, 3500.0], [18000.0, 3500.0], [18000.0, 5000.0], [15000.0, 5000.0]],
        ];
        let z_eave = 3000.0;
        let thick = 250.0;
        let dz = thick / 30.0_f64.to_radians().cos();
        let expected_area = 27000.0 * 7000.0 - 4.0 * 4000.0 * 2000.0 - 2.0 * 3000.0 * 1500.0;
        let expected_vol = expected_area * dz;

        let mesh = build_pitched_roof_mesh(&pts, &slopes, &holes, z_eave, thick)
            .expect("notched roof with openings");
        assert!(mesh_is_closed(&mesh), "notched roof with openings must be watertight");
        let vol = mesh_signed_volume(&mesh);
        assert!(
            (vol - expected_vol).abs() / expected_vol < 1e-3,
            "openings vol={vol} expected={expected_vol}"
        );
        assert!(sample_underside_z(&mesh, 4500.0, 4250.0).is_none(), "hole 1 must be open");
        assert!(sample_underside_z(&mesh, 16500.0, 4250.0).is_none(), "hole 2 must be open");
        assert!(sample_underside_z(&mesh, 10000.0, 4250.0).is_some(), "solid between holes must exist");
    }

    #[test]
    fn arc251_multi_plane_gable_roof_with_lower_cutouts_and_opening() {
        let (pts, lower_idxs, top_idx) = notched_27x7_contour();
        let mut slopes = vec![RoofEdgeSlope::gable(); pts.len()];
        for idx in lower_idxs {
            slopes[idx] = RoofEdgeSlope::sloped(30.0);
        }
        slopes[top_idx] = RoofEdgeSlope::sloped(30.0);
        let hole = vec![[9000.0, 4200.0], [11000.0, 4200.0], [11000.0, 5600.0], [9000.0, 5600.0]];

        let z_eave = 3000.0;
        let thick = 250.0;
        let tan30 = 30.0_f64.to_radians().tan();
        let dz = thick / 30.0_f64.to_radians().cos();
        let expected_area = 27000.0 * 7000.0 - 4.0 * 4000.0 * 2000.0 - 2000.0 * 1400.0;
        let expected_vol = expected_area * dz;

        let mesh = build_pitched_roof_mesh(&pts, &slopes, &[hole], z_eave, thick)
            .expect("notched gable roof");
        assert!(mesh_is_closed(&mesh), "notched gable roof must be watertight");
        let vol = mesh_signed_volume(&mesh);
        assert!(
            (vol - expected_vol).abs() / expected_vol < 1e-3,
            "notched gable vol={vol} expected={expected_vol}"
        );
        // Ridge at y=3500 must be continuous across every strip above the 4 cutouts!
        let exp_ridge = z_eave + 3500.0 * tan30;
        for &rx in &[4000.0, 10000.0, 16000.0, 22000.0] {
            let z = sample_underside_z(&mesh, rx, 3500.0)
                .unwrap_or_else(|| panic!("missing gable ridge above cutout at x={rx}"));
            assert!((z - exp_ridge).abs() < 0.5, "ridge at x={rx}: z={z} expected={exp_ridge}");
        }
        assert!(sample_underside_z(&mesh, 10000.0, 4900.0).is_none(), "opening must be cut");
    }
}
