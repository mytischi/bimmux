//! Exact 3D pitched roof solid mesh generator (per-edge slopes & gable ends).
//!
//! Computes the lower envelope `z_under(x, y) = min_i z_i(x, y)` over all slope-defining
//! footprint edges using 2D half-plane bisector clipping, extrudes each sloped face upward
//! by its plumb thickness `thickness_mm / cos(slope_i)` (matching Revit and BIMCraft),
//! stitches vertical eave/gable/step side walls into a closed manifold shell, and cuts
//! optional roof openings via BSP CSG subtraction.

use crate::bpv1::orient_closed_shells_outward;
use crate::csg::subtract_mesh;
use crate::primitives::{
    extract_curve_loop_xy, extruded_polygon_prism_with_holes, triangulate_polygon_2d_with_holes,
    RawMesh,
};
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
    // Filter finite points & drop zero-length edges while preserving each surviving edge's slope.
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
        // Reversing vertices Q[k] = P[n - 1 - k] maps edge Q[k] -> Q[(k+1)%n]
        // to the reverse of original edge (n - 2 - k) mod n (i.e. n - 1 when k == n - 1).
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

    // Fast path: standard unsubdivided quad / triangle.
    if chain_a.len() <= 2 && chain_b.len() <= 2 {
        let a_lo = [a[0], a[1], za_lo];
        let b_lo = [b[0], b[1], zb_lo];
        let a_hi = [a[0], a[1], za_hi.max(za_lo)];
        let b_hi = [b[0], b[1], zb_hi.max(zb_lo)];
        push_tri_checked(verts, tris, a_lo, b_lo, b_hi);
        push_tri_checked(verts, tris, a_lo, b_hi, a_hi);
        return;
    }

    // Build CCW boundary loop on the outward face (right of a -> b):
    // a_lo -> b_lo -> ...up chain_b... -> b_hi -> a_hi -> ...down chain_a... -> a_lo.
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

    // Build plane equations for every slope-defining edge.
    let n = pts.len();
    let mut planes: Vec<RoofPlane> = Vec::new();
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
        if !tan_s.is_finite() || !cos_s.is_finite() || cos_s <= 1e-6 {
            continue;
        }
        let g = [n_in[0] * tan_s, n_in[1] * tan_s];
        let c = z_eave_mm - (g[0] * a[0] + g[1] * a[1]);
        let dz = thickness_mm / cos_s;
        planes.push(RoofPlane { g, c, dz });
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

    // Decompose footprint into convex cells (direct single cell if already convex).
    let mut convex_cells: Vec<Vec<[f64; 2]>> = if is_convex_ccw(&pts) {
        vec![pts.clone()]
    } else if let Some((tri_pts, tri_idx)) = triangulate_polygon_2d_with_holes(&pts, &[]) {
        let mut cells = Vec::with_capacity(tri_idx.len());
        for [i0, i1, i2] in tri_idx {
            let (Some(&p0), Some(&p1), Some(&p2)) = (
                tri_pts.get(i0 as usize),
                tri_pts.get(i1 as usize),
                tri_pts.get(i2 as usize),
            ) else {
                continue;
            };
            let cell = vec![p0, p1, p2];
            if signed_area_2d(&cell) > 1e-2 {
                cells.push(cell);
            }
        }
        cells
    } else {
        Vec::new()
    };

    if convex_cells.is_empty() {
        return extruded_polygon_prism_with_holes(
            &pts,
            holes_xy,
            z_eave_mm,
            z_eave_mm + thickness_mm,
        );
    }

    // For non-convex footprints, split cells along any reflex edge's eave line `z_p(x,y) = z_eave`
    // so each sub-cell has a consistent set of valid (above-eave) planes.
    if !is_convex_ccw(&pts) {
        for plane in &planes {
            let has_neg = pts.iter().any(|&p| plane.z_under(p) < z_eave_mm - 1e-3);
            if !has_neg {
                continue;
            }
            let a = plane.g[0];
            let b = plane.g[1];
            let c = plane.c - z_eave_mm;
            let mut next_cells = Vec::with_capacity(convex_cells.len());
            for cell in convex_cells {
                // Side 1: z_p >= z_eave  <=>  -a*x - b*y - c <= 0
                let pos = clip_polygon_half_plane(&cell, -a, -b, -c);
                if pos.len() >= 3 && signed_area_2d(&pos) > 1e-2 {
                    next_cells.push(pos);
                }
                // Side 2: z_p <= z_eave  <=>  a*x + b*y + c <= 0
                let neg = clip_polygon_half_plane(&cell, a, b, c);
                if neg.len() >= 3 && signed_area_2d(&neg) > 1e-2 {
                    next_cells.push(neg);
                }
            }
            convex_cells = next_cells;
        }
    }

    // Clip each convex cell against pairwise linear bisectors `z_i(x,y) <= z_j(x,y)`.
    let mut raw_patches: Vec<(Vec<[f64; 2]>, usize)> = Vec::new();
    for cell in &convex_cells {
        let inv_len = 1.0 / (cell.len() as f64);
        let centroid = cell.iter().fold([0.0, 0.0], |acc, p| {
            [acc[0] + p[0] * inv_len, acc[1] + p[1] * inv_len]
        });

        let mut active: Vec<usize> = (0..planes.len())
            .filter(|&idx| planes[idx].z_under(centroid) >= z_eave_mm - 1e-3)
            .collect();
        if active.is_empty() {
            active = (0..planes.len()).collect();
        }

        for &p_idx in &active {
            let p_plane = planes[p_idx];
            let mut poly = cell.clone();
            for &q_idx in &active {
                if q_idx == p_idx {
                    continue;
                }
                let q_plane = planes[q_idx];
                // Keep z_p <= z_q  <=>  (g_p - g_q)·p + (c_p - c_q) <= 0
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
                raw_patches.push((poly, p_idx));
            }
        }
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
                    // Bottom step where this patch sits lower than its neighbor (reflex step).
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

/// Convenience builder directly from a Scene IR `roof` JSON element.
pub fn build_roof_mesh_from_ir(
    el: &Value,
    holes_xy: &[Vec<[f64; 2]>],
    scale: f64,
    z_eave_mm: f64,
    thickness_mm: f64,
) -> Option<RawMesh> {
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

    #[test]
    fn gable_roof_8000x6000_at_30deg_has_exact_ridge_height_volume_and_watertight_shell() {
        let pts = rect_ccw(8000.0, 6000.0);
        // Edges 0 (y=0) and 2 (y=6000) slope at 30 deg; edges 1 (x=8000) and 3 (x=0) are gables.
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

        // Ridge underside height must hold along the full length x in [0, 8000] (not hipped!)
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

        // Exact volume by Cavalieri's principle: plan area * plumb thickness.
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

        // At x = 0 (hipped end), max Z must stay at eave top, not ridge!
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
        // CW rectangle: edge 0 is left (6000, gable), edge 1 is top (8000, 30 deg),
        // edge 2 is right (6000, gable), edge 3 is bottom (8000, 30 deg).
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
    fn non_convex_l_shaped_hip_roof_builds_valid_mesh() {
        let l_shape = vec![
            [0.0, 0.0],
            [10000.0, 0.0],
            [10000.0, 4000.0],
            [4000.0, 4000.0],
            [4000.0, 10000.0],
            [0.0, 10000.0],
        ];
        let slopes = vec![RoofEdgeSlope::sloped(30.0); 6];
        let mesh = build_pitched_roof_mesh(&l_shape, &slopes, &[], 3000.0, 250.0)
            .expect("L-shape roof");
        let min_z = mesh.0.iter().map(|v| v[2]).fold(f64::INFINITY, f64::min);
        let max_z = mesh.0.iter().map(|v| v[2]).fold(f64::NEG_INFINITY, f64::max);
        assert!(min_z >= 3000.0 - 0.1, "L-shape must never dip below eave: {min_z}");
        assert!(max_z > 3500.0, "L-shape must pitch upward: {max_z}");
        assert!(mesh_signed_volume(&mesh) > 0.0);
    }
}
