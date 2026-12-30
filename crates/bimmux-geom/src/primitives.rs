//! Pure-Rust BIM solid/polygon/curve mesh primitives and Revit catalog dimension hints (in mm).
//! Zero `parry3d-f64` dependency so `bimmux-geom` can compile BPV1 scenes independently of clash.

use bimmux_ir::defaults::geometry_defaults;
use bimmux_ir::errors::CliError;
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::Path;

pub type RawMesh = (Vec<[f64; 3]>, Vec<[u32; 3]>);

/// Real-world element thicknesses & cross-section sizes in millimeters keyed by lowercase
/// `type_name` (and optionally `"family:type"`).
#[derive(Debug, Clone, Default)]
pub struct DimensionHints {
    pub wall_thickness_mm: HashMap<String, f64>,
    pub slab_thickness_mm: HashMap<String, f64>,
    pub section_dims_mm: HashMap<String, (f64, f64)>,
}

/// Backwards-compatible alias for catalog dimension hints.
#[allow(dead_code)]
pub type CatalogDimHints = DimensionHints;

impl DimensionHints {
    pub fn lookup_wall_thickness(&self, family: &str, type_name: &str) -> Option<f64> {
        let t = type_name.trim().to_lowercase();
        if t.is_empty() {
            return None;
        }
        let f = family.trim().to_lowercase();
        if !f.is_empty() {
            let key = format!("{}:{}", f, t);
            if let Some(&v) = self.wall_thickness_mm.get(&key) {
                return Some(v);
            }
        }
        self.wall_thickness_mm.get(&t).copied()
    }

    pub fn lookup_slab_thickness(&self, family: &str, type_name: &str) -> Option<f64> {
        let t = type_name.trim().to_lowercase();
        if t.is_empty() {
            return None;
        }
        let f = family.trim().to_lowercase();
        if !f.is_empty() {
            let key = format!("{}:{}", f, t);
            if let Some(&v) = self.slab_thickness_mm.get(&key) {
                return Some(v);
            }
        }
        self.slab_thickness_mm.get(&t).copied()
    }

    pub fn lookup_section_dims(&self, family: &str, type_name: &str) -> Option<(f64, f64)> {
        let t = type_name.trim().to_lowercase();
        if t.is_empty() {
            return None;
        }
        let f = family.trim().to_lowercase();
        if !f.is_empty() {
            let key = format!("{}:{}", f, t);
            if let Some(&v) = self.section_dims_mm.get(&key) {
                return Some(v);
            }
        }
        self.section_dims_mm.get(&t).copied()
    }
}

pub fn box_prism_along_segment(
    p0: [f64; 3],
    p1: [f64; 3],
    width: f64,
    z_bottom_rel: f64,
    z_top_rel: f64,
) -> Option<RawMesh> {
    let dx = p1[0] - p0[0];
    let dy = p1[1] - p0[1];
    let len_xy = (dx * dx + dy * dy).sqrt();
    if len_xy < 1e-3 {
        return None;
    }
    let nx = -dy / len_xy * (width * 0.5);
    let ny = dx / len_xy * (width * 0.5);
    let verts = vec![
        [p0[0] - nx, p0[1] - ny, p0[2] + z_bottom_rel],
        [p1[0] - nx, p1[1] - ny, p1[2] + z_bottom_rel],
        [p1[0] + nx, p1[1] + ny, p1[2] + z_bottom_rel],
        [p0[0] + nx, p0[1] + ny, p0[2] + z_bottom_rel],
        [p0[0] - nx, p0[1] - ny, p0[2] + z_top_rel],
        [p1[0] - nx, p1[1] - ny, p1[2] + z_top_rel],
        [p1[0] + nx, p1[1] + ny, p1[2] + z_top_rel],
        [p0[0] + nx, p0[1] + ny, p0[2] + z_top_rel],
    ];
    let idx = vec![
        [0, 2, 1],
        [0, 3, 2],
        [4, 5, 6],
        [4, 6, 7],
        [0, 1, 5],
        [0, 5, 4],
        [2, 3, 7],
        [2, 7, 6],
        [1, 2, 6],
        [1, 6, 5],
        [3, 0, 4],
        [3, 4, 7],
    ];
    Some((verts, idx))
}

/// Build a closed outward-oriented 3D rectangular prism centered along any 3D segment
/// `p0 -> p1` (handles horizontal, sloped, AND vertical MEP risers seamlessly).
pub fn oriented_prism_along_segment_3d(
    p0: [f64; 3],
    p1: [f64; 3],
    width: f64,
    height: f64,
) -> Option<RawMesh> {
    let dx = p1[0] - p0[0];
    let dy = p1[1] - p0[1];
    let dz = p1[2] - p0[2];
    let len = (dx * dx + dy * dy + dz * dz).sqrt();
    if len < 1e-3 || width <= 0.0 || height <= 0.0 {
        return None;
    }
    let t = [dx / len, dy / len, dz / len];
    let horiz = (t[0] * t[0] + t[1] * t[1]).sqrt();
    let u = if horiz > 1e-3 {
        [-t[1] / horiz, t[0] / horiz, 0.0]
    } else {
        [1.0, 0.0, 0.0]
    };
    // Right-handed cross product v = t x u (for horizontal runs v = [0, 0, 1])
    let v = [
        t[1] * u[2] - t[2] * u[1],
        t[2] * u[0] - t[0] * u[2],
        t[0] * u[1] - t[1] * u[0],
    ];

    let hw = width * 0.5;
    let hh = height * 0.5;
    let offset = |base: [f64; 3], su: f64, sv: f64| -> [f64; 3] {
        [
            base[0] + su * hw * u[0] + sv * hh * v[0],
            base[1] + su * hw * u[1] + sv * hh * v[1],
            base[2] + su * hw * u[2] + sv * hh * v[2],
        ]
    };

    let verts = vec![
        offset(p0, -1.0, -1.0), // 0
        offset(p0, 1.0, -1.0),  // 1
        offset(p0, 1.0, 1.0),   // 2
        offset(p0, -1.0, 1.0),  // 3
        offset(p1, -1.0, -1.0), // 4
        offset(p1, 1.0, -1.0),  // 5
        offset(p1, 1.0, 1.0),   // 6
        offset(p1, -1.0, 1.0),  // 7
    ];
    let idx = vec![
        [0, 3, 2],
        [0, 2, 1], // -t start cap
        [4, 5, 6],
        [4, 6, 7], // +t end cap
        [0, 1, 5],
        [0, 5, 4], // -v bottom face
        [3, 7, 6],
        [3, 6, 2], // +v top face
        [1, 2, 6],
        [1, 6, 5], // +u right face
        [0, 4, 7],
        [0, 7, 3], // -u left face
    ];
    Some((verts, idx))
}

pub fn axis_box(min: [f64; 3], max: [f64; 3]) -> RawMesh {
    let verts = vec![
        [min[0], min[1], min[2]],
        [max[0], min[1], min[2]],
        [max[0], max[1], min[2]],
        [min[0], max[1], min[2]],
        [min[0], min[1], max[2]],
        [max[0], min[1], max[2]],
        [max[0], max[1], max[2]],
        [min[0], max[1], max[2]],
    ];
    let idx = vec![
        [0, 2, 1],
        [0, 3, 2],
        [4, 5, 6],
        [4, 6, 7],
        [0, 1, 5],
        [0, 5, 4],
        [2, 3, 7],
        [2, 7, 6],
        [1, 2, 6],
        [1, 6, 5],
        [3, 0, 4],
        [3, 4, 7],
    ];
    (verts, idx)
}

// ---------------------------------------------------------------------------
// 2D Ear-Clipping Triangulation with Holes (David Eberly Bridge-Cutting)
// ---------------------------------------------------------------------------

const POLY_DEDUP_EPS: f64 = 1e-4; // mm
const POLY_DEDUP_EPS_SQ: f64 = POLY_DEDUP_EPS * POLY_DEDUP_EPS;

fn cross2d(a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

fn dist_sq_2d(a: [f64; 2], b: [f64; 2]) -> f64 {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    dx * dx + dy * dy
}

fn signed_area_2d(ring: &[[f64; 2]]) -> f64 {
    let n = ring.len();
    if n < 3 {
        return 0.0;
    }
    let o = ring[0];
    let mut sum = 0.0;
    for (i, &a) in ring.iter().enumerate() {
        let b = ring[(i + 1) % n];
        sum += (a[0] - o[0]) * (b[1] - o[1]) - (b[0] - o[0]) * (a[1] - o[1]);
    }
    0.5 * sum
}

fn clean_ring_2d(pts: &[[f64; 2]], want_ccw: bool) -> Vec<[f64; 2]> {
    let mut ring: Vec<[f64; 2]> = Vec::with_capacity(pts.len());
    for &p in pts {
        if !p[0].is_finite() || !p[1].is_finite() {
            continue;
        }
        if ring
            .last()
            .is_some_and(|&last| dist_sq_2d(last, p) < POLY_DEDUP_EPS_SQ)
        {
            continue;
        }
        ring.push(p);
    }
    while ring.len() >= 2
        && ring
            .last()
            .is_some_and(|&last| dist_sq_2d(ring[0], last) < POLY_DEDUP_EPS_SQ)
    {
        ring.pop();
    }
    if ring.len() < 3 {
        return Vec::new();
    }

    // Iteratively drop degenerate / collinear vertices (redundant midpoints & zero-width spikes)
    loop {
        let n = ring.len();
        if n < 3 {
            return Vec::new();
        }
        let mut drop_idx: Option<usize> = None;
        for (i, &curr) in ring.iter().enumerate() {
            let prev = ring[(i + n - 1) % n];
            let next = ring[(i + 1) % n];
            let d1 = dist_sq_2d(prev, curr);
            let d2 = dist_sq_2d(curr, next);
            if d1 < POLY_DEDUP_EPS_SQ || d2 < POLY_DEDUP_EPS_SQ {
                drop_idx = Some(i);
                break;
            }
            let cr = cross2d(prev, curr, next).abs();
            let scale = (d1 * d2).sqrt();
            if cr <= 1e-7 * scale.max(1.0) {
                drop_idx = Some(i);
                break;
            }
        }
        if let Some(idx) = drop_idx {
            ring.remove(idx);
        } else {
            break;
        }
    }

    let area = signed_area_2d(&ring);
    if area.abs() < 1e-4 {
        return Vec::new();
    }
    if (area > 0.0) != want_ccw {
        ring.reverse();
    }
    ring
}

fn point_in_polygon_2d(pt: [f64; 2], ring: &[[f64; 2]]) -> bool {
    let n = ring.len();
    if n < 3 {
        return false;
    }
    let mut inside = false;
    for (i, &a) in ring.iter().enumerate() {
        let b = ring[(i + 1) % n];
        if (a[1] > pt[1]) != (b[1] > pt[1]) {
            let x_inter = a[0] + (pt[1] - a[1]) * (b[0] - a[0]) / (b[1] - a[1]);
            if pt[0] < x_inter {
                inside = !inside;
            }
        }
    }
    inside
}

fn point_in_triangle_inclusive(p: [f64; 2], a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> bool {
    let orient = cross2d(a, b, c);
    if orient.abs() < 1e-12 {
        return false;
    }
    let (b, c) = if orient < 0.0 { (c, b) } else { (b, c) };
    cross2d(a, b, p) >= -1e-9 && cross2d(b, c, p) >= -1e-9 && cross2d(c, a, p) >= -1e-9
}

fn in_interior_cone(prev: [f64; 2], curr: [f64; 2], next: [f64; 2], target: [f64; 2]) -> bool {
    let ux = prev[0] - curr[0];
    let uy = prev[1] - curr[1];
    let wx = next[0] - curr[0];
    let wy = next[1] - curr[1];
    let dx = target[0] - curr[0];
    let dy = target[1] - curr[1];

    let w_cross_u = wx * uy - wy * ux;
    let w_cross_d = wx * dy - wy * dx;
    let d_cross_u = dx * uy - dy * ux;

    if w_cross_u > 1e-12 {
        w_cross_d >= -1e-9 && d_cross_u >= -1e-9
    } else if w_cross_u < -1e-12 {
        w_cross_d >= -1e-9 || d_cross_u >= -1e-9
    } else {
        let w_dot_u = wx * ux + wy * uy;
        if w_dot_u <= 0.0 {
            w_cross_d >= -1e-9
        } else {
            true
        }
    }
}

fn poly_cone_contains(pts: &[[f64; 2]], poly: &[usize], pos: usize, target: [f64; 2]) -> bool {
    let n = poly.len();
    let prev = pts[poly[(pos + n - 1) % n]];
    let curr = pts[poly[pos]];
    let next = pts[poly[(pos + 1) % n]];
    in_interior_cone(prev, curr, next, target)
}

fn select_cone_occurrence(
    pts: &[[f64; 2]],
    poly: &[usize],
    v_idx: usize,
    fallback_pos: usize,
    target: [f64; 2],
) -> usize {
    if poly_cone_contains(pts, poly, fallback_pos, target) {
        return fallback_pos;
    }
    for (pos, &vk) in poly.iter().enumerate() {
        if vk == v_idx && poly_cone_contains(pts, poly, pos, target) {
            return pos;
        }
    }
    fallback_pos
}

/// Find the mutually visible vertex position in `poly` for hole rightmost vertex `m_idx`
/// using David Eberly's `+X` raycast + reflex-angle triangle test.
fn find_bridge_vertex(pts: &[[f64; 2]], poly: &[usize], m_idx: usize) -> Option<usize> {
    let n = poly.len();
    if n < 3 {
        return None;
    }
    let m = pts[m_idx];
    let eps_y = 1e-9;

    let mut best_ix = f64::INFINITY;
    let mut best_edge: Option<usize> = None;
    let mut best_exact_pos: Option<usize> = None;

    for (e, &vi) in poly.iter().enumerate() {
        let e_next = (e + 1) % n;
        let vj = poly[e_next];
        let a = pts[vi];
        let b = pts[vj];

        if a[1] <= m[1] + eps_y && b[1] >= m[1] - eps_y && (b[1] - a[1]) > 1e-9 {
            let t = ((m[1] - a[1]) / (b[1] - a[1])).clamp(0.0, 1.0);
            let ix = a[0] + t * (b[0] - a[0]);
            if ix < m[0] - 1e-9 {
                continue;
            }
            let exact_pos = if t <= 1e-7 || dist_sq_2d([ix, m[1]], a) < 1e-10 {
                Some(e)
            } else if t >= 1.0 - 1e-7 || dist_sq_2d([ix, m[1]], b) < 1e-10 {
                Some(e_next)
            } else {
                None
            };

            let is_better = if ix < best_ix - 1e-9 {
                true
            } else if (ix - best_ix).abs() <= 1e-9 {
                match (best_exact_pos, exact_pos) {
                    (None, Some(_)) => true,
                    (Some(old_p), Some(new_p)) => {
                        !poly_cone_contains(pts, poly, old_p, m)
                            && poly_cone_contains(pts, poly, new_p, m)
                    }
                    _ => false,
                }
            } else {
                false
            };

            if is_better {
                best_ix = ix;
                best_edge = Some(e);
                best_exact_pos = exact_pos;
            }
        }
    }

    let edge = best_edge?;

    if let Some(exact_pos) = best_exact_pos {
        return Some(select_cone_occurrence(
            pts,
            poly,
            poly[exact_pos],
            exact_pos,
            m,
        ));
    }

    let edge_next = (edge + 1) % n;
    let a = pts[poly[edge]];
    let b = pts[poly[edge_next]];
    let p_pos = if (a[0] - b[0]).abs() > 1e-9 {
        if a[0] > b[0] {
            edge
        } else {
            edge_next
        }
    } else if (b[1] - m[1]).abs() <= (a[1] - m[1]).abs() {
        edge_next
    } else {
        edge
    };
    let p_idx = poly[p_pos];
    let p = pts[p_idx];
    let inter = [best_ix, m[1]];

    let mut best_reflex: Option<(usize, f64, f64)> = None;
    for (k, &vk) in poly.iter().enumerate() {
        if vk == p_idx || vk == m_idx {
            continue;
        }
        let prev_pt = pts[poly[(k + n - 1) % n]];
        let curr_pt = pts[vk];
        let next_pt = pts[poly[(k + 1) % n]];
        if cross2d(prev_pt, curr_pt, next_pt) > 1e-9 {
            continue;
        }
        if !in_interior_cone(prev_pt, curr_pt, next_pt, m) {
            continue;
        }
        if !point_in_triangle_inclusive(curr_pt, m, inter, p) {
            continue;
        }
        let dx = (curr_pt[0] - m[0]).max(0.0);
        let dy = (curr_pt[1] - m[1]).abs();
        let angle = dy.atan2(dx);
        let d2 = dist_sq_2d(m, curr_pt);
        let better = match best_reflex {
            None => true,
            Some((_, best_ang, best_d2)) => {
                angle < best_ang - 1e-9 || ((angle - best_ang).abs() <= 1e-9 && d2 < best_d2)
            }
        };
        if better {
            best_reflex = Some((k, angle, d2));
        }
    }

    if let Some((rk, _, _)) = best_reflex {
        Some(rk)
    } else {
        Some(select_cone_occurrence(pts, poly, p_idx, p_pos, m))
    }
}

fn collapse_degenerate_vertices(poly: &mut Vec<usize>, pts: &[[f64; 2]]) -> bool {
    let n = poly.len();
    if n < 3 {
        return false;
    }
    for i in 0..n {
        let prev = (i + n - 1) % n;
        let next = (i + 1) % n;
        if poly[i] == poly[next] || dist_sq_2d(pts[poly[i]], pts[poly[next]]) < 1e-10 {
            poly.remove(next);
            return true;
        }
        if poly[prev] == poly[next] || dist_sq_2d(pts[poly[prev]], pts[poly[next]]) < 1e-10 {
            poly.remove(i);
            return true;
        }
    }
    false
}

fn is_valid_ear(
    pts: &[[f64; 2]],
    poly: &[usize],
    i: usize,
    min_cross: f64,
    inclusive_boundary: bool,
) -> bool {
    let n = poly.len();
    let i_prev = poly[(i + n - 1) % n];
    let i_curr = poly[i];
    let i_next = poly[(i + 1) % n];
    if i_prev == i_curr || i_curr == i_next || i_prev == i_next {
        return false;
    }
    let a = pts[i_prev];
    let b = pts[i_curr];
    let c = pts[i_next];
    if cross2d(a, b, c) <= min_cross {
        return false;
    }

    for &vk in poly {
        if vk == i_prev || vk == i_curr || vk == i_next {
            continue;
        }
        let p = pts[vk];
        if dist_sq_2d(p, a) < 1e-10 || dist_sq_2d(p, b) < 1e-10 || dist_sq_2d(p, c) < 1e-10 {
            continue;
        }
        let c1 = cross2d(a, b, p);
        let c2 = cross2d(b, c, p);
        let c3 = cross2d(c, a, p);
        let inside = if inclusive_boundary {
            c1 >= -1e-9 && c2 >= -1e-9 && c3 >= -1e-9
        } else {
            c1 > 1e-9 && c2 > 1e-9 && c3 > 1e-9
        };
        if inside {
            return false;
        }
    }
    true
}

fn triangulate_polygon_2d(pts: &[[f64; 2]], mut poly: Vec<usize>) -> Vec<[u32; 3]> {
    let mut triangles: Vec<[u32; 3]> = Vec::with_capacity(poly.len().saturating_sub(2));
    let max_iters = poly.len().saturating_mul(2).saturating_add(16);
    let mut iters = 0usize;

    while poly.len() > 3 && iters < max_iters {
        iters += 1;

        if collapse_degenerate_vertices(&mut poly, pts) {
            continue;
        }
        if poly.len() <= 3 {
            break;
        }

        let n = poly.len();
        let mut clipped = false;

        for i in 0..n {
            if is_valid_ear(pts, &poly, i, 1e-9, true) {
                let i_prev = poly[(i + n - 1) % n];
                let i_curr = poly[i];
                let i_next = poly[(i + 1) % n];
                triangles.push([i_prev as u32, i_curr as u32, i_next as u32]);
                poly.remove(i);
                clipped = true;
                break;
            }
        }
        if clipped {
            continue;
        }

        for i in 0..n {
            if is_valid_ear(pts, &poly, i, 1e-12, false) {
                let i_prev = poly[(i + n - 1) % n];
                let i_curr = poly[i];
                let i_next = poly[(i + 1) % n];
                if cross2d(pts[i_prev], pts[i_curr], pts[i_next]) > 1e-12 {
                    triangles.push([i_prev as u32, i_curr as u32, i_next as u32]);
                }
                poly.remove(i);
                clipped = true;
                break;
            }
        }
        if clipped {
            continue;
        }

        let mut best_collinear: Option<(usize, f64)> = None;
        for (i, &vi) in poly.iter().enumerate() {
            let a = pts[poly[(i + n - 1) % n]];
            let b = pts[vi];
            let c = pts[poly[(i + 1) % n]];
            let cr = cross2d(a, b, c).abs();
            if best_collinear.is_none_or(|(_, best)| cr < best) {
                best_collinear = Some((i, cr));
            }
        }
        if let Some((idx, cr)) = best_collinear {
            if cr <= 1e-6 {
                poly.remove(idx);
                continue;
            }
        }

        let mut best_convex: Option<(usize, f64)> = None;
        for (i, &vi) in poly.iter().enumerate() {
            let a = pts[poly[(i + n - 1) % n]];
            let b = pts[vi];
            let c = pts[poly[(i + 1) % n]];
            let cr = cross2d(a, b, c);
            if cr > 0.0 && best_convex.is_none_or(|(_, best)| cr < best) {
                best_convex = Some((i, cr));
            }
        }
        if let Some((idx, _)) = best_convex {
            let i_prev = poly[(idx + n - 1) % n];
            let i_curr = poly[idx];
            let i_next = poly[(idx + 1) % n];
            triangles.push([i_prev as u32, i_curr as u32, i_next as u32]);
            poly.remove(idx);
        } else {
            break;
        }
    }

    if poly.len() == 3 {
        let (i0, i1, i2) = (poly[0], poly[1], poly[2]);
        if i0 != i1 && i1 != i2 && i0 != i2 && cross2d(pts[i0], pts[i1], pts[i2]) > 1e-12 {
            triangles.push([i0 as u32, i1 as u32, i2 as u32]);
        }
    }
    triangles
}

pub(crate) type TriangulatedPolygon2d = (Vec<[f64; 2]>, Vec<[u32; 3]>);

/// Triangulate a 2D outer polygon with optional interior holes into CCW triangles `(all_pts, tris)`.
pub(crate) fn triangulate_polygon_2d_with_holes(
    outer_xy: &[[f64; 2]],
    holes_xy: &[Vec<[f64; 2]>],
) -> Option<TriangulatedPolygon2d> {
    let outer = clean_ring_2d(outer_xy, true);
    if outer.len() < 3 {
        return None;
    }

    let mut valid_holes: Vec<(Vec<[f64; 2]>, usize, [f64; 2])> = Vec::new();
    for raw_hole in holes_xy {
        let hole = clean_ring_2d(raw_hole, false);
        if hole.len() < 3 {
            continue;
        }
        let mut m_pos = 0usize;
        let mut m_pt = hole[0];
        for (i, &p) in hole.iter().enumerate().skip(1) {
            if p[0] > m_pt[0] + 1e-9 || ((p[0] - m_pt[0]).abs() <= 1e-9 && p[1] > m_pt[1]) {
                m_pos = i;
                m_pt = p;
            }
        }
        if point_in_polygon_2d(m_pt, &outer) {
            valid_holes.push((hole, m_pos, m_pt));
        }
    }

    valid_holes.sort_by(|a, b| {
        b.2[0]
            .partial_cmp(&a.2[0])
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.2[1].partial_cmp(&a.2[1]).unwrap_or(std::cmp::Ordering::Equal))
    });

    let origin = outer[0];
    let mut all_pts: Vec<[f64; 2]> = Vec::with_capacity(
        outer.len() + valid_holes.iter().map(|(h, _, _)| h.len()).sum::<usize>(),
    );
    let mut work_pts: Vec<[f64; 2]> = Vec::with_capacity(all_pts.capacity());
    for &p in &outer {
        all_pts.push(p);
        work_pts.push([p[0] - origin[0], p[1] - origin[1]]);
    }

    let outer_len = outer.len();
    let mut poly: Vec<usize> = (0..outer_len).collect();

    for (hole, m_pos, _) in valid_holes {
        let base_idx = all_pts.len();
        let h_len = hole.len();
        for &p in &hole {
            all_pts.push(p);
            work_pts.push([p[0] - origin[0], p[1] - origin[1]]);
        }
        let m_global = base_idx + m_pos;
        if let Some(vis_pos) = find_bridge_vertex(&work_pts, &poly, m_global) {
            let mut merged = Vec::with_capacity(poly.len() + h_len + 2);
            merged.extend_from_slice(&poly[..=vis_pos]);
            for step in 0..h_len {
                merged.push(base_idx + (m_pos + step) % h_len);
            }
            merged.push(m_global);
            merged.push(poly[vis_pos]);
            merged.extend_from_slice(&poly[(vis_pos + 1)..]);
            poly = merged;
        } else {
            all_pts.truncate(base_idx);
            work_pts.truncate(base_idx);
        }
    }

    let tris_2d = triangulate_polygon_2d(&work_pts, poly);
    if tris_2d.is_empty() {
        return None;
    }
    Some((all_pts, tris_2d))
}

pub fn extruded_polygon_prism_with_holes(
    outer_xy: &[[f64; 2]],
    holes_xy: &[Vec<[f64; 2]>],
    z0: f64,
    z1: f64,
) -> Option<RawMesh> {
    let outer = clean_ring_2d(outer_xy, true);
    if outer.len() < 3 {
        return None;
    }
    let (zb, zt) = if z0 <= z1 { (z0, z1) } else { (z1, z0) };
    if (zt - zb).abs() < 1e-4 {
        return None;
    }

    let mut valid_holes: Vec<(Vec<[f64; 2]>, usize, [f64; 2])> = Vec::new();
    for raw_hole in holes_xy {
        let hole = clean_ring_2d(raw_hole, false);
        if hole.len() < 3 {
            continue;
        }
        let mut m_pos = 0usize;
        let mut m_pt = hole[0];
        for (i, &p) in hole.iter().enumerate().skip(1) {
            if p[0] > m_pt[0] + 1e-9 || ((p[0] - m_pt[0]).abs() <= 1e-9 && p[1] > m_pt[1]) {
                m_pos = i;
                m_pt = p;
            }
        }
        if point_in_polygon_2d(m_pt, &outer) {
            valid_holes.push((hole, m_pos, m_pt));
        }
    }

    valid_holes.sort_by(|a, b| {
        b.2[0]
            .partial_cmp(&a.2[0])
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.2[1].partial_cmp(&a.2[1]).unwrap_or(std::cmp::Ordering::Equal))
    });

    let origin = outer[0];
    let mut all_pts: Vec<[f64; 2]> = Vec::with_capacity(
        outer.len() + valid_holes.iter().map(|(h, _, _)| h.len()).sum::<usize>(),
    );
    let mut work_pts: Vec<[f64; 2]> = Vec::with_capacity(all_pts.capacity());
    for &p in &outer {
        all_pts.push(p);
        work_pts.push([p[0] - origin[0], p[1] - origin[1]]);
    }

    let outer_len = outer.len();
    let mut hole_ranges: Vec<(usize, usize)> = Vec::with_capacity(valid_holes.len());
    let mut poly: Vec<usize> = (0..outer_len).collect();

    for (hole, m_pos, _) in valid_holes {
        let base_idx = all_pts.len();
        let h_len = hole.len();
        for &p in &hole {
            all_pts.push(p);
            work_pts.push([p[0] - origin[0], p[1] - origin[1]]);
        }
        let m_global = base_idx + m_pos;
        if let Some(vis_pos) = find_bridge_vertex(&work_pts, &poly, m_global) {
            let mut merged = Vec::with_capacity(poly.len() + h_len + 2);
            merged.extend_from_slice(&poly[..=vis_pos]);
            for step in 0..h_len {
                merged.push(base_idx + (m_pos + step) % h_len);
            }
            merged.push(m_global);
            merged.push(poly[vis_pos]);
            merged.extend_from_slice(&poly[(vis_pos + 1)..]);
            poly = merged;
            hole_ranges.push((base_idx, h_len));
        } else {
            all_pts.truncate(base_idx);
            work_pts.truncate(base_idx);
        }
    }

    let tris_2d = triangulate_polygon_2d(&work_pts, poly);
    if tris_2d.is_empty() {
        return None;
    }

    let n_2d = all_pts.len();
    let nu = n_2d as u32;
    let mut verts = Vec::with_capacity(n_2d * 2);
    for p in &all_pts {
        verts.push([p[0], p[1], zb]);
    }
    for p in &all_pts {
        verts.push([p[0], p[1], zt]);
    }

    let side_edges = outer_len + hole_ranges.iter().map(|&(_, l)| l).sum::<usize>();
    let mut idx = Vec::with_capacity(tris_2d.len() * 2 + side_edges * 2);

    for [a, b, c] in tris_2d {
        idx.push([a, c, b]);
        idx.push([nu + a, nu + b, nu + c]);
    }

    for i in 0..outer_len {
        let a = i as u32;
        let b = ((i + 1) % outer_len) as u32;
        idx.push([a, b, nu + b]);
        idx.push([a, nu + b, nu + a]);
    }

    for (start, len) in hole_ranges {
        for i in 0..len {
            let a = (start + i) as u32;
            let b = (start + (i + 1) % len) as u32;
            idx.push([a, b, nu + b]);
            idx.push([a, nu + b, nu + a]);
        }
    }

    Some((verts, idx))
}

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

// ---------------------------------------------------------------------------
// Real Element Dimensions & Optional Catalog Hints
// ---------------------------------------------------------------------------

const WALL_THICK_BOUNDS: (f64, f64) = (30.0, 1500.0);
const SLAB_THICK_BOUNDS: (f64, f64) = (40.0, 2000.0);
const EXPLICIT_THICK_BOUNDS: (f64, f64) = (f64::MIN_POSITIVE, 5000.0);
const SECTION_DIM_BOUNDS: (f64, f64) = (20.0, 2500.0);
const EXPLICIT_SECTION_DIM_BOUNDS: (f64, f64) = (f64::MIN_POSITIVE, f64::MAX);

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResolvedThickness {
    pub mm: f64,
    pub used_default: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResolvedSectionDims {
    pub width_mm: f64,
    pub depth_mm: f64,
    pub used_default: bool,
}

/// Extract `(kind_lowercase, type_name_lowercase) -> thickness_mm` from `doc.system_types[]`.
/// Accepts any positive thickness (`> 0.0`), including thin glass/membrane/gypsum assemblies.
pub fn extract_system_type_thicknesses_mm(doc: &Value) -> HashMap<(String, String), f64> {
    let mut out = HashMap::new();
    let Some(stypes) = doc.get("system_types").and_then(Value::as_array) else {
        return out;
    };
    for st in stypes {
        let kind = st
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        let name = st
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        if kind.is_empty() || name.is_empty() {
            continue;
        }
        let layer_sum: f64 = st
            .get("layers")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|l| l.get("thickness_mm").and_then(Value::as_f64))
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .sum()
            })
            .unwrap_or(0.0);
        let thick_mm = st
            .get("thickness_mm")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(layer_sum);
        let thick_mm = match st.get("curtain") {
            Some(_) => crate::curtain::curtain_type_thickness_mm(doc, &name).unwrap_or(thick_mm),
            None => thick_mm,
        };
        if thick_mm.is_finite() && thick_mm > 0.0 && thick_mm <= EXPLICIT_THICK_BOUNDS.1 {
            out.insert((kind, name), thick_mm);
        }
    }
    out
}

fn is_cross_sep(c: char) -> bool {
    matches!(c, 'x' | 'X' | '×' | 'х' | 'Х')
}

fn parse_number_at(chars: &[char], start: usize) -> Option<(f64, usize)> {
    if start >= chars.len() || !chars[start].is_ascii_digit() {
        return None;
    }
    let mut end = start;
    let mut seen_dot = false;
    while end < chars.len() {
        let c = chars[end];
        if c.is_ascii_digit() {
            end += 1;
        } else if c == '.'
            && !seen_dot
            && end + 1 < chars.len()
            && chars[end + 1].is_ascii_digit()
        {
            seen_dot = true;
            end += 1;
        } else {
            break;
        }
    }
    let s: String = chars[start..end].iter().collect();
    let val = s.parse::<f64>().ok()?;
    if !val.is_finite() {
        return None;
    }
    Some((val, end))
}

fn word_before(chars: &[char], pos: usize) -> String {
    let mut j = pos;
    while j > 0
        && (chars[j - 1].is_whitespace() || matches!(chars[j - 1], '_' | '-' | ':' | '='))
    {
        j -= 1;
    }
    let end = j;
    while j > 0 && chars[j - 1].is_alphabetic() {
        j -= 1;
    }
    chars[j..end].iter().collect::<String>().to_lowercase()
}

fn word_after(chars: &[char], pos: usize) -> String {
    let mut j = pos;
    while j < chars.len() && chars[j].is_whitespace() {
        j += 1;
    }
    let start = j;
    while j < chars.len() && chars[j].is_alphanumeric() {
        j += 1;
    }
    chars[start..j].iter().collect::<String>().to_lowercase()
}

fn has_mm_suffix(chars: &[char], after_num: usize) -> bool {
    let unit = word_after(chars, after_num);
    unit == "mm" || unit == "мм"
}

fn preceded_by_cross_pair(chars: &[char], num_start: usize) -> bool {
    let mut j = num_start;
    while j > 0 && chars[j - 1].is_whitespace() {
        j -= 1;
    }
    if j == 0 || !is_cross_sep(chars[j - 1]) {
        return false;
    }
    j -= 1;
    while j > 0 && chars[j - 1].is_whitespace() {
        j -= 1;
    }
    j > 0 && chars[j - 1].is_ascii_digit()
}

fn followed_by_cross_pair(chars: &[char], num_end: usize) -> bool {
    let mut j = num_end;
    while j < chars.len() && chars[j].is_whitespace() {
        j += 1;
    }
    if j >= chars.len() || !is_cross_sep(chars[j]) {
        return false;
    }
    j += 1;
    while j < chars.len() && chars[j].is_whitespace() {
        j += 1;
    }
    j < chars.len() && chars[j].is_ascii_digit()
}

pub fn parse_single_dim_from_name(name: &str, min_mm: f64, max_mm: f64) -> Option<f64> {
    let chars: Vec<char> = name.chars().collect();
    let len = chars.len();

    let mut i = 0;
    while i < len {
        if let Some((val, end)) = parse_number_at(&chars, i) {
            let bad_prev = (i > 0 && matches!(chars[i - 1], '/' | ':' | '%' | '#' | '№'))
                || preceded_by_cross_pair(&chars, i);
            if !bad_prev
                && !followed_by_cross_pair(&chars, end)
                && has_mm_suffix(&chars, end)
                && (min_mm..=max_mm).contains(&val)
            {
                return Some(val);
            }
            i = end;
            continue;
        }
        i += 1;
    }

    const BAD_PREFIX_WORDS: &[&str] = &[
        "type", "тип", "mark", "марка", "no", "num", "id", "rev", "ver", "level", "этаж", "gost",
        "гост", "iso", "din", "en", "class", "класс", "grade", "rei", "ei", "fire", "огнест",
    ];
    const BAD_SUFFIX_WORDS: &[&str] = &[
        "m", "cm", "см", "м", "m2", "m3", "м2", "м3", "kg", "кг", "kn", "кн", "mpa", "мпа", "db",
        "дб", "min", "мин", "hr", "hrs", "ч",
    ];

    i = 0;
    while i < len {
        if let Some((val, end)) = parse_number_at(&chars, i) {
            let prev_ch = if i > 0 { Some(chars[i - 1]) } else { None };
            let next_ch = if end < len { Some(chars[end]) } else { None };

            let attached_prev = prev_ch.is_some_and(|c| {
                c.is_alphabetic() || matches!(c, '#' | '№' | '/' | ':' | '.' | '%')
            });
            let attached_next = next_ch
                .is_some_and(|c| c.is_alphabetic() || matches!(c, '%' | '/' | ':' | '.'));
            let is_year = (val - val.round()).abs() < 1e-9 && (1990.0..=2099.0).contains(&val);

            if !attached_prev
                && !attached_next
                && !is_year
                && !preceded_by_cross_pair(&chars, i)
                && !followed_by_cross_pair(&chars, end)
            {
                let prev_word = word_before(&chars, i);
                let next_word = word_after(&chars, end);
                let bad_word = BAD_PREFIX_WORDS.contains(&prev_word.as_str())
                    || BAD_SUFFIX_WORDS.contains(&next_word.as_str());
                if !bad_word && (min_mm..=max_mm).contains(&val) {
                    return Some(val);
                }
            }
            i = end;
            continue;
        }
        i += 1;
    }

    None
}

fn parse_section_dims_from_name(name: &str, min_mm: f64, max_mm: f64) -> Option<(f64, f64)> {
    let chars: Vec<char> = name.chars().collect();
    let len = chars.len();

    let mut i = 0;
    while i < len {
        if let Some((w, end_w)) = parse_number_at(&chars, i) {
            let bad_prev = i > 0 && matches!(chars[i - 1], '/' | ':' | '#' | '№' | '.');
            if !bad_prev {
                let mut j = end_w;
                while j < len && chars[j].is_whitespace() {
                    j += 1;
                }
                if j < len && is_cross_sep(chars[j]) {
                    j += 1;
                    while j < len && chars[j].is_whitespace() {
                        j += 1;
                    }
                    if let Some((d, end_d)) = parse_number_at(&chars, j) {
                        let bad_next =
                            end_d < len && matches!(chars[end_d], '%' | '/' | ':' | '.');
                        let next_word = word_after(&chars, end_d);
                        let bad_unit = matches!(
                            next_word.as_str(),
                            "m" | "cm" | "см" | "м" | "m2" | "m3" | "kg" | "кг"
                        );
                        if !bad_next
                            && !bad_unit
                            && (min_mm..=max_mm).contains(&w)
                            && (min_mm..=max_mm).contains(&d)
                        {
                            return Some((w, d));
                        }
                    }
                }
            }
            i = end_w;
            continue;
        }
        i += 1;
    }

    parse_single_dim_from_name(name, min_mm, max_mm).map(|d| (d, d))
}

fn unit_to_mm_factor(unit: &str) -> Option<f64> {
    match unit.trim().to_lowercase().as_str() {
        "mm" | "мм" | "millimeters" | "millimetres" => Some(1.0),
        "cm" | "см" | "centimeters" | "centimetres" => Some(10.0),
        "m" | "м" | "meters" | "metres" => Some(1000.0),
        "ft" | "feet" | "foot" => Some(304.8),
        "in" | "inch" | "inches" => Some(25.4),
        _ => None,
    }
}

fn parse_param_value_mm(val: &Value, doc_scale: f64) -> Option<f64> {
    match val {
        Value::Number(n) => {
            let v = n.as_f64()?;
            if !v.is_finite() || v <= 0.0 {
                return None;
            }
            if doc_scale > 10.0 && v < 10.0 {
                Some(v * 1000.0)
            } else {
                Some(v)
            }
        }
        Value::Object(map) => {
            let v = map.get("value").and_then(Value::as_f64)?;
            if !v.is_finite() || v <= 0.0 {
                return None;
            }
            let factor = map
                .get("unit")
                .and_then(Value::as_str)
                .and_then(unit_to_mm_factor)
                .unwrap_or(1.0);
            Some(v * factor)
        }
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return None;
            }
            let chars: Vec<char> = trimmed.chars().collect();
            let (v, end) = parse_number_at(&chars, 0)?;
            if v <= 0.0 {
                return None;
            }
            let rest: String = chars[end..].iter().collect();
            let rest_t = rest.trim();
            if rest_t.is_empty() {
                if doc_scale > 10.0 && v < 10.0 {
                    Some(v * 1000.0)
                } else {
                    Some(v)
                }
            } else {
                unit_to_mm_factor(rest_t).map(|f| v * f)
            }
        }
        _ => None,
    }
}

fn first_bounded_f64(obj: &Value, keys: &[&str], bounds: (f64, f64)) -> Option<f64> {
    for &k in keys {
        if let Some(v) = obj
            .get(k)
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && (bounds.0..=bounds.1).contains(v))
        {
            return Some(v);
        }
    }
    None
}

pub fn positive_f64(val: Option<&Value>) -> Option<f64> {
    val.and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0)
}

pub fn non_neg_f64(val: Option<&Value>) -> Option<f64> {
    val.and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v >= 0.0)
}

/// Extract wall/slab/column/beam dimension hints from a `bimmux pull --catalog` JSON value.
pub fn parse_catalog_dimensions(doc: &Value) -> DimensionHints {
    let root = doc.get("result").filter(|v| v.is_object()).unwrap_or(doc);
    let mut hints = DimensionHints::default();

    if let Some(arr) = root.get("wall_types").and_then(Value::as_array) {
        for item in arr {
            let name = item
                .get("name")
                .or_else(|| item.get("type_name"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if name.is_empty() {
                continue;
            }
            let thick = first_bounded_f64(
                item,
                &["thickness_mm", "width_mm", "thickness", "width"],
                EXPLICIT_THICK_BOUNDS,
            )
            .or_else(|| parse_single_dim_from_name(name, WALL_THICK_BOUNDS.0, WALL_THICK_BOUNDS.1));

            if let Some(t) = thick {
                let key = name.to_lowercase();
                hints.wall_thickness_mm.insert(key.clone(), t);
                let fam = item
                    .get("family")
                    .or_else(|| item.get("family_name"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_lowercase();
                if !fam.is_empty() {
                    hints.wall_thickness_mm.insert(format!("{}:{}", fam, key), t);
                }
            }
        }
    }

    for slab_key in [
        "floor_types",
        "roof_types",
        "ceiling_types",
        "toposolid_types",
    ] {
        if let Some(arr) = root.get(slab_key).and_then(Value::as_array) {
            for item in arr {
                let name = item
                    .get("name")
                    .or_else(|| item.get("type_name"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                if name.is_empty() {
                    continue;
                }
                let thick = first_bounded_f64(
                    item,
                    &["thickness_mm", "depth_mm", "height_mm", "thickness"],
                    EXPLICIT_THICK_BOUNDS,
                )
                .or_else(|| {
                    parse_single_dim_from_name(name, SLAB_THICK_BOUNDS.0, SLAB_THICK_BOUNDS.1)
                });

                if let Some(t) = thick {
                    let key = name.to_lowercase();
                    hints.slab_thickness_mm.insert(key.clone(), t);
                    let fam = item
                        .get("family")
                        .or_else(|| item.get("family_name"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_lowercase();
                    if !fam.is_empty() {
                        hints.slab_thickness_mm.insert(format!("{}:{}", fam, key), t);
                    }
                }
            }
        }
    }

    if let Some(arr) = root.get("family_symbols").and_then(Value::as_array) {
        for item in arr {
            let name = item
                .get("name")
                .or_else(|| item.get("type_name"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if name.is_empty() {
                continue;
            }
            let w = first_bounded_f64(
                item,
                &["width_mm", "b_mm", "diameter_mm", "width"],
                EXPLICIT_SECTION_DIM_BOUNDS,
            );
            let d = first_bounded_f64(
                item,
                &[
                    "depth_mm",
                    "height_mm",
                    "h_mm",
                    "thickness_mm",
                    "diameter_mm",
                    "depth",
                    "height",
                ],
                EXPLICIT_SECTION_DIM_BOUNDS,
            );
            let dims = match (w, d) {
                (Some(wv), Some(dv)) => Some((wv, dv)),
                (Some(wv), None) => Some((wv, wv)),
                (None, Some(dv)) => Some((dv, dv)),
                (None, None) => {
                    parse_section_dims_from_name(name, SECTION_DIM_BOUNDS.0, SECTION_DIM_BOUNDS.1)
                }
            };
            if let Some(pair) = dims {
                let key = name.to_lowercase();
                hints.section_dims_mm.insert(key.clone(), pair);
                let fam = item
                    .get("family")
                    .or_else(|| item.get("family_name"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_lowercase();
                if !fam.is_empty() {
                    hints.section_dims_mm.insert(format!("{}:{}", fam, key), pair);
                }
            }
        }
    }

    hints
}

/// Load a `bimmux pull --catalog` JSON file (or custom catalog JSON) into `DimensionHints`.
pub fn load_catalog_dimensions(path: &Path) -> Result<DimensionHints, CliError> {
    let raw = fs::read_to_string(path).map_err(|e| {
        CliError::validation(
            "CLASH_CATALOG_READ_ERROR",
            format!("Failed reading catalog file '{}': {}", path.display(), e),
            "Check that --catalog points to a valid JSON file produced by 'bimmux pull --catalog'.",
            None,
        )
    })?;
    let val: Value = serde_json::from_str(&raw).map_err(|e| {
        CliError::validation(
            "CLASH_CATALOG_PARSE_ERROR",
            format!("Invalid catalog JSON '{}': {}", path.display(), e),
            "Ensure --catalog is valid UTF-8 JSON (from 'bimmux pull --catalog --out catalog.json').",
            None,
        )
    })?;
    Ok(parse_catalog_dimensions(&val))
}

fn lookup_element_dim_mm(
    el: &Value,
    top_mm_keys: &[&str],
    top_scaled_keys: &[&str],
    param_keys: &[&str],
    doc_scale: f64,
    bounds: (f64, f64),
) -> Option<f64> {
    if let Some(v) = first_bounded_f64(el, top_mm_keys, bounds) {
        return Some(v);
    }
    for &k in top_scaled_keys {
        if let Some(v) = el.get(k).and_then(Value::as_f64) {
            let mm = v * doc_scale;
            if mm.is_finite() && (bounds.0..=bounds.1).contains(&mm) {
                return Some(mm);
            }
        }
    }
    if let Some(params) = el.get("parameters").and_then(Value::as_object) {
        for &target in param_keys {
            for (pk, pv) in params {
                if pk.trim().to_lowercase() == target {
                    if let Some(mm) = parse_param_value_mm(pv, doc_scale)
                        .filter(|mm| (bounds.0..=bounds.1).contains(mm))
                    {
                        return Some(mm);
                    }
                }
            }
        }
    }
    None
}

/// Unified wall thickness resolver shared by clash, audit, and viewer.
/// Priority: element -> `system_types[]` -> catalog (`hints`) -> parsed `type_name` -> default.
/// Explicit element, `system_types[]`, and catalog thicknesses accept any positive value (`> 0`).
pub fn resolve_wall_thickness_with_source(
    el: &Value,
    scale: f64,
    system_types_mm: Option<&HashMap<(String, String), f64>>,
    hints: Option<&DimensionHints>,
) -> ResolvedThickness {
    if let Some(v) = lookup_element_dim_mm(
        el,
        &["thickness_mm", "width_mm"],
        &["thickness", "width"],
        &["thickness_mm", "width_mm", "thickness", "width", "толщина", "ширина"],
        scale,
        EXPLICIT_THICK_BOUNDS,
    ) {
        return ResolvedThickness {
            mm: v,
            used_default: false,
        };
    }
    let fam = el.get("family_name").and_then(Value::as_str).unwrap_or("");
    let typ = el.get("type_name").and_then(Value::as_str).unwrap_or("").trim();
    if !typ.is_empty() {
        if let Some(&v) = system_types_mm
            .and_then(|st| st.get(&("wall".to_string(), typ.to_lowercase())))
            .filter(|v| v.is_finite() && **v > 0.0)
        {
            return ResolvedThickness {
                mm: v,
                used_default: false,
            };
        }
    }
    if let Some(v) = hints
        .and_then(|h| h.lookup_wall_thickness(fam, typ))
        .filter(|v| v.is_finite() && *v > 0.0)
    {
        return ResolvedThickness {
            mm: v,
            used_default: false,
        };
    }
    if let Some(v) = parse_single_dim_from_name(typ, WALL_THICK_BOUNDS.0, WALL_THICK_BOUNDS.1) {
        return ResolvedThickness {
            mm: v,
            used_default: false,
        };
    }
    ResolvedThickness {
        mm: geometry_defaults().wall_thickness_mm,
        used_default: true,
    }
}

pub fn resolve_wall_thickness_mm(el: &Value, scale: f64, hints: Option<&DimensionHints>) -> f64 {
    resolve_wall_thickness_with_source(el, scale, None, hints).mm
}

/// Unified slab (`floor`, `roof`, `ceiling`, `toposolid`) thickness resolver shared by clash, audit, and viewer.
/// Priority: element -> `system_types[]` -> catalog (`hints`) -> parsed `type_name` -> default.
/// Explicit element, `system_types[]`, and catalog thicknesses accept any positive value (`> 0`).
pub fn resolve_slab_thickness_with_source(
    el: &Value,
    kind: &str,
    scale: f64,
    system_types_mm: Option<&HashMap<(String, String), f64>>,
    hints: Option<&DimensionHints>,
) -> ResolvedThickness {
    if let Some(v) = lookup_element_dim_mm(
        el,
        &["thickness_mm", "depth_mm"],
        &["thickness", "depth"],
        &[
            "thickness_mm",
            "thickness",
            "default thickness",
            "толщина",
            "толщина по умолчанию",
        ],
        scale,
        EXPLICIT_THICK_BOUNDS,
    ) {
        return ResolvedThickness {
            mm: v,
            used_default: false,
        };
    }
    let fam = el.get("family_name").and_then(Value::as_str).unwrap_or("");
    let typ = el.get("type_name").and_then(Value::as_str).unwrap_or("").trim();
    if !typ.is_empty() {
        if let Some(&v) = system_types_mm
            .and_then(|st| st.get(&(kind.to_lowercase(), typ.to_lowercase())))
            .filter(|v| v.is_finite() && **v > 0.0)
        {
            return ResolvedThickness {
                mm: v,
                used_default: false,
            };
        }
    }
    if let Some(v) = hints
        .and_then(|h| h.lookup_slab_thickness(fam, typ))
        .filter(|v| v.is_finite() && *v > 0.0)
    {
        return ResolvedThickness {
            mm: v,
            used_default: false,
        };
    }
    if let Some(v) = parse_single_dim_from_name(typ, SLAB_THICK_BOUNDS.0, SLAB_THICK_BOUNDS.1) {
        return ResolvedThickness {
            mm: v,
            used_default: false,
        };
    }
    let defs = geometry_defaults();
    let mm = match kind {
        "toposolid" => 600.0,
        "roof" => defs.roof_thickness_mm,
        "ceiling" => defs.ceiling_thickness_mm,
        _ => defs.floor_thickness_mm,
    };
    ResolvedThickness {
        mm,
        used_default: true,
    }
}

pub fn resolve_slab_thickness_mm(
    el: &Value,
    kind: &str,
    scale: f64,
    hints: Option<&DimensionHints>,
) -> f64 {
    resolve_slab_thickness_with_source(el, kind, scale, None, hints).mm
}

pub fn resolve_column_dims_with_source(
    el: &Value,
    scale: f64,
    hints: Option<&DimensionHints>,
) -> ResolvedSectionDims {
    let explicit_w = lookup_element_dim_mm(
        el,
        &["width_mm", "diameter_mm"],
        &["width", "diameter"],
        &["width_mm", "width", "diameter", "b", "ширина", "диаметр"],
        scale,
        EXPLICIT_SECTION_DIM_BOUNDS,
    );
    let explicit_d = lookup_element_dim_mm(
        el,
        &["depth_mm", "thickness_mm", "diameter_mm"],
        &["depth", "thickness", "diameter"],
        &["depth_mm", "depth", "thickness", "h", "толщина", "глубина"],
        scale,
        EXPLICIT_SECTION_DIM_BOUNDS,
    );
    if let (Some(w), Some(d)) = (explicit_w, explicit_d) {
        return ResolvedSectionDims {
            width_mm: w,
            depth_mm: d,
            used_default: false,
        };
    }

    let fam = el.get("family_name").and_then(Value::as_str).unwrap_or("");
    let typ = el.get("type_name").and_then(Value::as_str).unwrap_or("");
    let fallback = hints
        .and_then(|h| h.lookup_section_dims(fam, typ))
        .or_else(|| parse_section_dims_from_name(typ, SECTION_DIM_BOUNDS.0, SECTION_DIM_BOUNDS.1));

    let defs = geometry_defaults();
    match (explicit_w, explicit_d, fallback) {
        (Some(w), None, Some((_, d))) => ResolvedSectionDims {
            width_mm: w,
            depth_mm: d,
            used_default: false,
        },
        (Some(w), None, None) => ResolvedSectionDims {
            width_mm: w,
            depth_mm: w,
            used_default: false,
        },
        (None, Some(d), Some((w, _))) => ResolvedSectionDims {
            width_mm: w,
            depth_mm: d,
            used_default: false,
        },
        (None, Some(d), None) => ResolvedSectionDims {
            width_mm: d,
            depth_mm: d,
            used_default: false,
        },
        (None, None, Some((w, d))) => ResolvedSectionDims {
            width_mm: w,
            depth_mm: d,
            used_default: false,
        },
        _ => ResolvedSectionDims {
            width_mm: defs.column_width_mm,
            depth_mm: defs.column_depth_mm,
            used_default: true,
        },
    }
}

pub fn resolve_column_dims_mm(
    el: &Value,
    scale: f64,
    hints: Option<&DimensionHints>,
) -> (f64, f64) {
    let r = resolve_column_dims_with_source(el, scale, hints);
    (r.width_mm, r.depth_mm)
}

/// BIMCraft marks a round column with `extensions.bimcraft_round`; its `width_mm` is the diameter.
pub fn is_round_column(el: &Value) -> bool {
    el.get("extensions")
        .and_then(|x| x.get("bimcraft_round"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// Body of a vertical column with the section `col_w` x `col_d` (mm) between `z0` and `z0 + h`.
pub fn column_prism(el: &Value, base: [f64; 3], col_w: f64, col_d: f64, z0: f64, h: f64) -> Option<RawMesh> {
    if is_round_column(el) {
        // The vertices on the axes keep the bounding box exact; the area is 0.16 % below the circle.
        const SEGMENTS: usize = 64;
        let r = col_w * 0.5;
        let ring: Vec<[f64; 2]> = (0..SEGMENTS)
            .map(|i| {
                let (sn, cs) = (std::f64::consts::TAU * i as f64 / SEGMENTS as f64).sin_cos();
                [base[0] + r * cs, base[1] + r * sn]
            })
            .collect();
        return extruded_polygon_prism_with_holes(&ring, &[], z0, z0 + h);
    }
    let (hw, hd) = (col_w * 0.5, col_d * 0.5);
    let rot_deg = el.get("rotation_deg").and_then(Value::as_f64).unwrap_or(0.0);
    if rot_deg.abs() > 1e-4 {
        let (sr, cr) = rot_deg.to_radians().sin_cos();
        let ring = [[-hw, -hd], [hw, -hd], [hw, hd], [-hw, hd]]
            .map(|[lx, ly]| [base[0] + lx * cr - ly * sr, base[1] + lx * sr + ly * cr]);
        return extruded_polygon_prism_with_holes(&ring, &[], z0, z0 + h);
    }
    // min/max: a column authored downward (h < 0) must not turn inside-out
    Some(axis_box(
        [base[0] - hw, base[1] - hd, z0.min(z0 + h)],
        [base[0] + hw, base[1] + hd, z0.max(z0 + h)],
    ))
}

pub fn resolve_beam_dims_mm(el: &Value, scale: f64, hints: Option<&DimensionHints>) -> (f64, f64) {
    let explicit_w = lookup_element_dim_mm(
        el,
        &["width_mm", "thickness_mm"],
        &["width", "thickness"],
        &["width_mm", "width", "b", "ширина"],
        scale,
        EXPLICIT_SECTION_DIM_BOUNDS,
    );
    let explicit_d = lookup_element_dim_mm(
        el,
        &["depth_mm", "height_mm"],
        &["depth"],
        &["depth_mm", "depth", "height", "h", "высота", "толщина"],
        scale,
        EXPLICIT_SECTION_DIM_BOUNDS,
    );
    if let (Some(w), Some(d)) = (explicit_w, explicit_d) {
        return (w, d);
    }

    let fam = el.get("family_name").and_then(Value::as_str).unwrap_or("");
    let typ = el.get("type_name").and_then(Value::as_str).unwrap_or("");
    let fallback = hints
        .and_then(|h| h.lookup_section_dims(fam, typ))
        .or_else(|| parse_section_dims_from_name(typ, SECTION_DIM_BOUNDS.0, SECTION_DIM_BOUNDS.1));

    let defs = geometry_defaults();
    let (fw, fd) = fallback.unwrap_or((defs.beam_width_mm, defs.beam_height_mm));
    (explicit_w.unwrap_or(fw), explicit_d.unwrap_or(fd))
}

#[derive(Debug, Clone, Copy)]
pub struct ArcParams2d {
    pub center: [f64; 2],
    pub radius: f64,
    pub start_ang: f64,
    pub sweep: f64,
}

impl ArcParams2d {
    pub fn arc_length(&self) -> f64 {
        self.radius * self.sweep.abs()
    }

    pub fn point_at_t(&self, t: f64) -> [f64; 2] {
        let ang = self.start_ang + self.sweep * t;
        [
            self.center[0] + self.radius * ang.cos(),
            self.center[1] + self.radius * ang.sin(),
        ]
    }

    pub fn tangent_at_t(&self, t: f64) -> [f64; 2] {
        let ang = self.start_ang + self.sweep * t;
        let s = self.sweep.signum();
        [-s * ang.sin(), s * ang.cos()]
    }

    pub fn parameter_for_point(&self, pt: [f64; 2]) -> f64 {
        let ang = (pt[1] - self.center[1]).atan2(pt[0] - self.center[0]);
        let tau = std::f64::consts::TAU;
        let delta = if self.sweep >= 0.0 {
            (ang - self.start_ang).rem_euclid(tau)
        } else {
            -((self.start_ang - ang).rem_euclid(tau))
        };
        if self.sweep.abs() > 1e-9 {
            (delta / self.sweep).clamp(0.0, 1.0)
        } else {
            0.5
        }
    }
}

pub fn fit_arc_2d(a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> Option<ArcParams2d> {
    let bx = b[0] - a[0];
    let by = b[1] - a[1];
    let cx = c[0] - a[0];
    let cy = c[1] - a[1];
    let denom = 2.0 * (bx * cy - by * cx);
    if denom.abs() < 1e-6 {
        return None;
    }
    let b2 = bx * bx + by * by;
    let c2 = cx * cx + cy * cy;
    let ux = (cy * b2 - by * c2) / denom;
    let uy = (bx * c2 - cx * b2) / denom;
    let center = [a[0] + ux, a[1] + uy];
    let radius = (ux * ux + uy * uy).sqrt();
    if !radius.is_finite() || !(1e-3..=1e8).contains(&radius) {
        return None;
    }
    let tau = std::f64::consts::TAU;
    let ang_a = (a[1] - center[1]).atan2(a[0] - center[0]);
    let ang_b = (b[1] - center[1]).atan2(b[0] - center[0]);
    let ang_c = (c[1] - center[1]).atan2(c[0] - center[0]);
    let db = (ang_b - ang_a).rem_euclid(tau);
    let dc = (ang_c - ang_a).rem_euclid(tau);
    let sweep = if db < dc { dc } else { -(tau - dc) };
    if sweep.abs() < 1e-6 {
        return None;
    }
    Some(ArcParams2d {
        center,
        radius,
        start_ang: ang_a,
        sweep,
    })
}

pub fn arc_wall_subsegment_prism(
    arc: &ArcParams2d,
    z_base: f64,
    t0: f64,
    t1: f64,
    thickness: f64,
    z_min_off: f64,
    z_max_off: f64,
) -> Option<RawMesh> {
    let ta = t0.clamp(0.0, 1.0);
    let tb = t1.clamp(0.0, 1.0);
    let sub_sweep = arc.sweep * (tb - ta);
    if sub_sweep.abs() * arc.radius < 1.0 {
        return None;
    }
    // Degeneracy guard only: preserve thin positive wall thicknesses, keep inner radius positive.
    let half_t = (thickness.max(1e-3)) * 0.5;
    let r_out = arc.radius + half_t;
    let r_in = (arc.radius - half_t).max(1.0);
    let n = ((sub_sweep.abs().to_degrees() / 5.0).ceil() as usize).clamp(6, 64);
    let start_ang = arc.start_ang + arc.sweep * ta;

    let mut footprint: Vec<[f64; 2]> = Vec::with_capacity((n + 1) * 2);
    for i in 0..=n {
        let ang = start_ang + sub_sweep * (i as f64 / n as f64);
        footprint.push([
            arc.center[0] + r_out * ang.cos(),
            arc.center[1] + r_out * ang.sin(),
        ]);
    }
    for i in (0..=n).rev() {
        let ang = start_ang + sub_sweep * (i as f64 / n as f64);
        footprint.push([
            arc.center[0] + r_in * ang.cos(),
            arc.center[1] + r_in * ang.sin(),
        ]);
    }
    extruded_polygon_prism_with_holes(&footprint, &[], z_base + z_min_off, z_base + z_max_off)
}

pub fn arc_wall_prism(
    p0: [f64; 3],
    pm: [f64; 3],
    p1: [f64; 3],
    thickness: f64,
    z_min_off: f64,
    z_max_off: f64,
) -> Option<RawMesh> {
    if let Some(arc) = fit_arc_2d([p0[0], p0[1]], [pm[0], pm[1]], [p1[0], p1[1]]) {
        arc_wall_subsegment_prism(&arc, p0[2], 0.0, 1.0, thickness, z_min_off, z_max_off)
    } else {
        box_prism_along_segment(p0, p1, thickness, z_min_off, z_max_off)
    }
}

pub fn parse_arc_mid(c: &Value, scale: f64) -> Option<[f64; 3]> {
    if c.get("type").and_then(Value::as_str)? != "arc" {
        return None;
    }
    parse_pt3(c.get("mid")?, scale)
}

pub fn wall_curve_mesh(
    curve: &Value,
    p0: [f64; 3],
    p1: [f64; 3],
    scale: f64,
    thickness: f64,
    z_min_off: f64,
    z_max_off: f64,
) -> Option<RawMesh> {
    if let Some(mut pm) = parse_arc_mid(curve, scale) {
        pm[2] = p0[2];
        arc_wall_prism(p0, pm, p1, thickness, z_min_off, z_max_off)
    } else {
        box_prism_along_segment(p0, p1, thickness, z_min_off, z_max_off)
    }
}

pub fn wall_curve_length_mm(curve: &Value, scale: f64) -> Option<f64> {
    let (p0, p1) = parse_curve_endpoints(curve, scale)?;
    if let Some(pm) = parse_arc_mid(curve, scale) {
        if let Some(arc) = fit_arc_2d([p0[0], p0[1]], [pm[0], pm[1]], [p1[0], p1[1]]) {
            return Some(arc.arc_length());
        }
    }
    Some((p1[0] - p0[0]).hypot(p1[1] - p0[1]))
}

/// Resolve vertical element height (mm) with uniform priority:
/// 1) `top_level` (+ optional `top_offset`) minus `base_z_mm` when > 1e-3 mm
/// 2) explicit `height` (preserving negative sign for downward columns when |h| > 1e-3 mm)
/// 3) `default_height_mm`
pub fn resolve_constrained_height_mm(
    el: &Value,
    base_z_mm: f64,
    level_z: &HashMap<String, f64>,
    scale: f64,
    default_height_mm: f64,
) -> f64 {
    if let Some(top_lvl) = el.get("top_level").and_then(Value::as_str) {
        if let Some(&tz) = level_z.get(&top_lvl.trim().to_lowercase()) {
            let top_off = el
                .get("top_offset")
                .and_then(Value::as_f64)
                .unwrap_or(0.0)
                * scale;
            let dh = (tz + top_off) - base_z_mm;
            if dh.is_finite() && dh > 1e-3 {
                return dh;
            }
        }
    }
    el.get("height")
        .and_then(Value::as_f64)
        .map(|v| v * scale)
        .filter(|v| v.is_finite() && v.abs() > 1e-3)
        .unwrap_or(default_height_mm)
}

fn tessellate_arc_2d(
    a: [f64; 2],
    b: [f64; 2],
    c: [f64; 2],
    segments: usize,
    out: &mut Vec<[f64; 2]>,
) {
    let Some(arc) = fit_arc_2d(a, b, c) else {
        out.push(a);
        return;
    };
    if segments < 2 {
        out.push(a);
        return;
    }
    out.push(a);
    for step in 1..segments {
        out.push(arc.point_at_t(step as f64 / segments as f64));
    }
}

pub fn extract_curve_loop_xy(segs: &[Value], scale: f64) -> (Vec<[f64; 2]>, Option<f64>) {
    let mut pts_xy = Vec::new();
    let mut first_z = None;
    for seg in segs {
        let ct = seg.get("type").and_then(Value::as_str).unwrap_or("");
        match ct {
            "line" => {
                if let Some(s) = seg.get("start").and_then(|v| parse_pt3(v, scale)) {
                    if first_z.is_none() {
                        first_z = Some(s[2]);
                    }
                    pts_xy.push([s[0], s[1]]);
                }
            }
            "arc" => {
                if let (Some(s), Some(e)) = (
                    seg.get("start").and_then(|v| parse_pt3(v, scale)),
                    seg.get("end").and_then(|v| parse_pt3(v, scale)),
                ) {
                    if first_z.is_none() {
                        first_z = Some(s[2]);
                    }
                    if let Some(m) = seg.get("mid").and_then(|v| parse_pt3(v, scale)) {
                        tessellate_arc_2d(
                            [s[0], s[1]],
                            [m[0], m[1]],
                            [e[0], e[1]],
                            8,
                            &mut pts_xy,
                        );
                    } else {
                        pts_xy.push([s[0], s[1]]);
                    }
                }
            }
            "nurbs" => {
                if let Some(cps) = seg.get("control_points").and_then(Value::as_array) {
                    let take_n = if segs.len() == 1 {
                        cps.len()
                    } else {
                        cps.len().saturating_sub(1)
                    };
                    for cp in cps.iter().take(take_n) {
                        if let Some(p) = parse_pt3(cp, scale) {
                            if first_z.is_none() {
                                first_z = Some(p[2]);
                            }
                            pts_xy.push([p[0], p[1]]);
                        }
                    }
                }
            }
            _ => {
                if let Some((s, _)) = parse_curve_endpoints(seg, scale) {
                    if first_z.is_none() {
                        first_z = Some(s[2]);
                    }
                    pts_xy.push([s[0], s[1]]);
                }
            }
        }
    }
    (pts_xy, first_z)
}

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

/// Parsed 2D local-plane representation of a `wall.profile` 3D closed curve loop.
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
        len_mm,
        height_mm,
        is_vertical,
    })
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

/// Returns true iff rectangle `[u0, u1] x [v0, v1]` lies strictly inside `outer` with at least
/// `margin` clearance from every edge of `outer` (safe for 2D bridge-cutting triangulation).
fn rect_strictly_inside_polygon_2d(rect: [f64; 4], outer: &[[f64; 2]], margin: f64) -> bool {
    let [u0, u1, v0, v1] = rect;
    let corners = [[u0, v0], [u1, v0], [u1, v1], [u0, v1]];
    for c in corners {
        if !point_in_polygon_2d(c, outer) {
            return false;
        }
    }
    let margin_sq = margin * margin;
    let n = outer.len();
    for &v in outer {
        if v[0] >= u0 - margin && v[0] <= u1 + margin && v[1] >= v0 - margin && v[1] <= v1 + margin
        {
            return false;
        }
    }
    for e in 0..4 {
        let ra = corners[e];
        let rb = corners[(e + 1) % 4];
        for i in 0..n {
            let oa = outer[i];
            let ob = outer[(i + 1) % n];
            if seg_seg_dist_sq_2d(ra, rb, oa, ob) <= margin_sq {
                return false;
            }
        }
    }
    true
}

/// Extrude a parsed `WallProfile2d` symmetrically along `±w_axis * (thickness_mm / 2)` into a
/// closed, watertight, outward-oriented 3D triangle mesh, cutting any rectangular openings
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

    let valid_ops: Vec<[f64; 4]> = openings_uv
        .iter()
        .copied()
        .filter(|&[u0, u1, v0, v1]| {
            u0.is_finite()
                && u1.is_finite()
                && v0.is_finite()
                && v1.is_finite()
                && (u1 - u0) > 1.0
                && (v1 - v0) > 1.0
        })
        .collect();

    let mut interior_holes: Vec<Vec<[f64; 2]>> = Vec::new();
    let mut csg_openings: Vec<[f64; 4]> = Vec::new();

    for (i, &op) in valid_ops.iter().enumerate() {
        let overlaps_other = valid_ops.iter().enumerate().any(|(j, &other)| {
            i != j
                && op[0] <= other[1] + HOLE_MARGIN_MM
                && other[0] <= op[1] + HOLE_MARGIN_MM
                && op[2] <= other[3] + HOLE_MARGIN_MM
                && other[2] <= op[3] + HOLE_MARGIN_MM
        });
        if !overlaps_other && rect_strictly_inside_polygon_2d(op, &profile.outer_uv, HOLE_MARGIN_MM)
        {
            interior_holes.push(vec![
                [op[0], op[2]],
                [op[1], op[2]],
                [op[1], op[3]],
                [op[0], op[3]],
            ]);
        } else {
            csg_openings.push(op);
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
    for [u0, u1, v0, v1] in csg_openings {
        let pad_w = half_t + 50.0;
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
        let void_mesh: RawMesh = (v_verts.into_iter().map(map_pt).collect(), v_tris);
        mesh = crate::csg::subtract_mesh(&mesh, &void_mesh)?;
    }

    Some(mesh)
}

pub fn parse_pt3(v: &Value, scale: f64) -> Option<[f64; 3]> {
    let arr = v.as_array()?;
    if arr.len() < 3 {
        return None;
    }
    Some([
        arr[0].as_f64()? * scale,
        arr[1].as_f64()? * scale,
        arr[2].as_f64()? * scale,
    ])
}

pub fn parse_curve_endpoints(c: &Value, scale: f64) -> Option<([f64; 3], [f64; 3])> {
    let ct = c.get("type").and_then(Value::as_str)?;
    match ct {
        "line" | "arc" => Some((
            parse_pt3(c.get("start")?, scale)?,
            parse_pt3(c.get("end")?, scale)?,
        )),
        "nurbs" => {
            let cps = c.get("control_points")?.as_array()?;
            if cps.len() < 2 {
                return None;
            }
            Some((
                parse_pt3(cps.first()?, scale)?,
                parse_pt3(cps.last()?, scale)?,
            ))
        }
        _ => None,
    }
}

pub fn parse_inline_mesh(m: &Value, scale: f64) -> Option<RawMesh> {
    let raw_v = m.get("vertices")?.as_array()?;
    let raw_f = m.get("faces")?.as_array()?;
    let mut verts = Vec::with_capacity(raw_v.len());
    for v in raw_v {
        verts.push(parse_pt3(v, scale)?);
    }
    let mut idx = Vec::with_capacity(raw_f.len());
    for f in raw_f {
        let fa = f.as_array()?;
        if fa.len() >= 3 {
            let i0 = fa[0].as_u64()? as u32;
            for k in 1..(fa.len() - 1) {
                idx.push([i0, fa[k].as_u64()? as u32, fa[k + 1].as_u64()? as u32]);
            }
        }
    }
    Some((verts, idx))
}

/// Parse an out-of-band Wavefront `.obj` mesh blob (`v` and `f` lines, fan-triangulating quads/n-gons
/// and supporting negative indices) into a `RawMesh` scaled by `scale`.
pub fn parse_obj_file_to_raw_mesh(path: &Path, scale: f64) -> Option<RawMesh> {
    let raw = fs::read_to_string(path).ok()?;
    let mut verts: Vec<[f64; 3]> = Vec::new();
    let mut idx: Vec<[u32; 3]> = Vec::new();
    for line in raw.lines() {
        let s = line.trim();
        if s.is_empty() || s.starts_with('#') {
            continue;
        }
        let mut parts = s.split_whitespace();
        let Some(tag) = parts.next() else { continue };
        match tag {
            "v" => {
                let x = parts.next()?.parse::<f64>().ok()?;
                let y = parts.next()?.parse::<f64>().ok()?;
                let z = parts.next()?.parse::<f64>().ok()?;
                if x.is_finite() && y.is_finite() && z.is_finite() {
                    verts.push([x * scale, y * scale, z * scale]);
                }
            }
            "f" => {
                let n_v = verts.len() as i64;
                if n_v < 3 {
                    continue;
                }
                let mut f_idxs: Vec<u32> = Vec::with_capacity(4);
                for tok in parts {
                    let vi_str = tok.split('/').next().unwrap_or("");
                    if let Ok(raw_vi) = vi_str.parse::<i64>() {
                        let vi = if raw_vi > 0 { raw_vi - 1 } else { n_v + raw_vi };
                        if vi >= 0 && vi < n_v {
                            f_idxs.push(vi as u32);
                        }
                    }
                }
                if f_idxs.len() >= 3 {
                    let i0 = f_idxs[0];
                    for k in 1..(f_idxs.len() - 1) {
                        let (i1, i2) = (f_idxs[k], f_idxs[k + 1]);
                        if i0 != i1 && i1 != i2 && i0 != i2 {
                            idx.push([i0, i1, i2]);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    if verts.len() >= 3 && !idx.is_empty() {
        Some((verts, idx))
    } else {
        None
    }
}

/// Resolve a `RawMesh` for a mesh-bearing IR element (`direct_shape`, `component_family`, etc.)
/// by checking inline `mesh`, out-of-band `geometry_ref` (`format == "obj"` -> `path`), and
/// `geometry_ref.fallback_mesh` in order.
pub fn resolve_element_mesh(el: &Value, scale: f64) -> Option<RawMesh> {
    if let Some(m) = el.get("mesh").and_then(|m| parse_inline_mesh(m, scale)) {
        return Some(m);
    }
    if let Some(gref) = el.get("geometry_ref") {
        let fmt = gref
            .get("format")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if fmt.eq_ignore_ascii_case("obj") {
            if let Some(p) = gref.get("path").and_then(Value::as_str) {
                let path = Path::new(p);
                if path.is_file() {
                    if let Some(m) = parse_obj_file_to_raw_mesh(path, scale) {
                        return Some(m);
                    }
                }
            }
        }
        if let Some(m) = gref
            .get("fallback_mesh")
            .and_then(|fm| parse_inline_mesh(fm, scale))
        {
            return Some(m);
        }
    }
    None
}

pub fn extract_connected_keys(el: &Value) -> Vec<String> {
    let mut keys = Vec::new();
    if let Some(conns) = el.get("connectors").and_then(Value::as_array) {
        for c in conns {
            if let Some(peer) = c.get("connected_to").and_then(Value::as_str) {
                let trimmed = peer.trim();
                if !trimmed.is_empty()
                    && !keys
                        .iter()
                        .any(|k: &String| k.eq_ignore_ascii_case(trimmed))
                {
                    keys.push(trimmed.to_string());
                }
            }
        }
    }
    keys
}

pub fn default_category_for_kind(kind: &str) -> &'static str {
    match kind {
        "wall" => "OST_Walls",
        "floor" => "OST_Floors",
        "roof" => "OST_Roofs",
        "ceiling" => "OST_Ceilings",
        "toposolid" => "OST_Toposolid",
        "property_line" => "OST_Site",
        "column" => "OST_StructuralColumns",
        "beam" => "OST_StructuralFraming",
        "stair" => "OST_Stairs",
        "ramp" => "OST_Ramps",
        "railing" => "OST_StairsRailing",
        "door" => "OST_Doors",
        "window" => "OST_Windows",
        "pipe" => "OST_PipeCurves",
        "duct" => "OST_DuctCurves",
        "cable_tray" => "OST_CableTray",
        "conduit" => "OST_Conduit",
        "mep_equipment" => "OST_MechanicalEquipment",
        _ => "OST_GenericModel",
    }
}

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

/// Merge multiple independently closed, outward-oriented `RawMesh` pieces into one `RawMesh`.
pub fn merge_raw_meshes(meshes: impl IntoIterator<Item = RawMesh>) -> Option<RawMesh> {
    let mut verts: Vec<[f64; 3]> = Vec::new();
    let mut tris: Vec<[u32; 3]> = Vec::new();
    for (v, t) in meshes {
        if v.len() < 3 || t.is_empty() {
            continue;
        }
        let base = verts.len() as u32;
        verts.extend(v);
        tris.extend(t.into_iter().map(|[a, b, c]| [a + base, b + base, c + base]));
    }
    if verts.len() >= 3 && !tris.is_empty() {
        Some((verts, tris))
    } else {
        None
    }
}

/// Extrude a 2D `(s, z)` side-profile polygon across lateral offset `q in [q_min, q_max]`
/// along a horizontal run starting at `origin_xy` with unit direction `dir_xy`.
///
/// The basis `(e_s, e_z, -e_n)` has determinant `+1`, so the output inherits the exact
/// watertight, outward-oriented winding of `extruded_polygon_prism_with_holes`.
fn extrude_sz_profile_along_run(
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
fn sloped_extruded_polygon_with_base(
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

fn parse_pt2_or_pt3_xy(v: &Value, scale: f64) -> Option<([f64; 2], Option<f64>)> {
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

fn resolve_element_base_z_mm(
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

fn resolve_ramp_parts(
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

/// Build a watertight, outward-oriented 3D mesh for a `ramp` element (sloped runs/boundary + landings).
pub fn build_ramp_mesh(
    el: &Value,
    scale: f64,
    level_z: &HashMap<String, f64>,
) -> Option<RawMesh> {
    let (meshes, _) = resolve_ramp_parts(el, scale, level_z);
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

#[cfg(test)]
mod stair_ramp_railing_tests {
    use super::*;
    use crate::csg::{mesh_is_closed, mesh_signed_volume};
    use serde_json::json;

    #[test]
    fn stair_mesh_is_watertight_and_positive_volume() {
        let mut lvl_z = HashMap::new();
        lvl_z.insert("level 1".to_string(), 0.0);
        lvl_z.insert("level 2".to_string(), 3000.0);

        // Straight shorthand stair
        let stair = json!({
            "sync_key": "stair/main",
            "kind": "stair",
            "level": "Level 1",
            "top_level": "Level 2",
            "start": [0.0, 0.0, 0.0],
            "end": [4500.0, 0.0, 0.0],
            "width": 1200.0,
            "riser_count": 18,
            "waist_thickness": 150.0
        });
        let m = build_stair_mesh(&stair, 1.0, &lvl_z).expect("stair mesh");
        assert!(mesh_is_closed(&m), "stair mesh must be watertight");
        let vol = mesh_signed_volume(&m);
        assert!(vol > 1e8, "expected positive volume > 0.1 m3, got {}", vol);

        // Multi-run stair with landing
        let u_stair = json!({
            "sync_key": "stair/u",
            "kind": "stair",
            "level": "Level 1",
            "top_level": "Level 2",
            "width": 1200.0,
            "runs": [
                { "type": "straight", "start": [0.0, 600.0, 0.0], "end": [2500.0, 600.0, 0.0], "riser_count": 9 },
                { "type": "straight", "start": [2500.0, 2000.0, 0.0], "end": [0.0, 2000.0, 0.0], "riser_count": 9 }
            ],
            "landings": [{
                "elevation": 1500.0,
                "thickness": 180.0,
                "boundary": [
                    { "type": "line", "start": [2500.0, 0.0, 1500.0], "end": [3700.0, 0.0, 1500.0] },
                    { "type": "line", "start": [3700.0, 0.0, 1500.0], "end": [3700.0, 2600.0, 1500.0] },
                    { "type": "line", "start": [3700.0, 2600.0, 1500.0], "end": [2500.0, 2600.0, 1500.0] },
                    { "type": "line", "start": [2500.0, 2600.0, 1500.0], "end": [2500.0, 0.0, 1500.0] }
                ]
            }]
        });
        let um = build_stair_mesh(&u_stair, 1.0, &lvl_z).expect("u-stair mesh");
        assert!(mesh_is_closed(&um), "multi-run stair mesh must be watertight");
        assert!(mesh_signed_volume(&um) > 2e8);
    }

    #[test]
    fn ramp_mesh_curve_and_boundary_are_watertight() {
        let mut lvl_z = HashMap::new();
        lvl_z.insert("level 1".to_string(), 0.0);

        let ramp_curve = json!({
            "sync_key": "ramp/entry",
            "kind": "ramp",
            "level": "Level 1",
            "width": 1500.0,
            "thickness": 150.0,
            "height": 600.0,
            "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [7200.0, 0.0, 600.0] }
        });
        let rm = build_ramp_mesh(&ramp_curve, 1.0, &lvl_z).expect("ramp curve mesh");
        assert!(mesh_is_closed(&rm), "ramp curve mesh must be watertight");
        let expected_vol = 7200.0 * 1500.0 * 150.0;
        let got_vol = mesh_signed_volume(&rm);
        assert!(
            (got_vol - expected_vol).abs() / expected_vol < 0.02,
            "ramp volume mismatch: got {} vs {}",
            got_vol,
            expected_vol
        );

        let ramp_bnd = json!({
            "sync_key": "ramp/bnd",
            "kind": "ramp",
            "level": "Level 1",
            "thickness": 200.0,
            "height": 500.0,
            "boundary": [
                { "type": "line", "start": [0.0, 0.0, 0.0], "end": [6000.0, 0.0, 0.0] },
                { "type": "line", "start": [6000.0, 0.0, 0.0], "end": [6000.0, 1200.0, 0.0] },
                { "type": "line", "start": [6000.0, 1200.0, 0.0], "end": [0.0, 1200.0, 0.0] },
                { "type": "line", "start": [0.0, 1200.0, 0.0], "end": [0.0, 0.0, 0.0] }
            ],
            "slope_arrow": { "type": "line", "start": [0.0, 600.0, 0.0], "end": [6000.0, 600.0, 500.0] }
        });
        let rbm = build_ramp_mesh(&ramp_bnd, 1.0, &lvl_z).expect("ramp boundary mesh");
        assert!(mesh_is_closed(&rbm), "ramp boundary mesh must be watertight");
        assert!(mesh_signed_volume(&rbm) > 1e9);
    }

    #[test]
    fn railing_mesh_explicit_path_and_hosted_on_stair() {
        let mut lvl_z = HashMap::new();
        lvl_z.insert("level 1".to_string(), 0.0);
        lvl_z.insert("level 2".to_string(), 3000.0);

        let rail_path = json!({
            "sync_key": "rail/balcony",
            "kind": "railing",
            "level": "Level 1",
            "height": 1100.0,
            "thickness_mm": 50.0,
            "path": [
                { "type": "line", "start": [0.0, 0.0, 0.0], "end": [3600.0, 0.0, 0.0] }
            ]
        });
        let pm = build_railing_mesh(&rail_path, 1.0, &lvl_z, None).expect("railing path mesh");
        assert!(mesh_is_closed(&pm), "explicit path railing must be watertight");
        assert!(mesh_signed_volume(&pm) > 1e6);

        let stair = json!({
            "sync_key": "stair/main",
            "kind": "stair",
            "level": "Level 1",
            "top_level": "Level 2",
            "start": [0.0, 0.0, 0.0],
            "end": [4500.0, 0.0, 0.0],
            "width": 1200.0
        });
        let flights = extract_stair_or_ramp_flights(&stair, 1.0, &lvl_z);
        assert_eq!(flights.len(), 1);

        let hosted_rail = json!({
            "sync_key": "rail/stair_left",
            "kind": "railing",
            "level": "Level 1",
            "host_sync_key": "stair/main",
            "side": "left",
            "height": 1100.0
        });
        let hm = build_railing_mesh(&hosted_rail, 1.0, &lvl_z, Some(&flights))
            .expect("hosted railing mesh");
        assert!(mesh_is_closed(&hm), "hosted railing mesh must be watertight");
        assert!(mesh_signed_volume(&hm) > 1e6);
        let max_z = hm.0.iter().map(|v| v[2]).fold(f64::NEG_INFINITY, f64::max);
        assert!(
            (max_z - 4100.0).abs() < 5.0,
            "hosted railing should climb to 3000 + 1100 = 4100 mm, got {}",
            max_z
        );
    }

    #[test]
    fn arc161_stair_flight_body_omits_top_riser_and_matches_waist_volume() {
        let mut lvl_z = HashMap::new();
        lvl_z.insert("l1".to_string(), 0.0);

        // 11 risers @ 150 mm = 1650 mm full rise, 10 treads @ 300 mm = 3000 mm run length, waist 180 mm
        let stair = json!({
            "sync_key": "stair/s0",
            "kind": "stair",
            "level": "L1",
            "base_offset": 1650.0,
            "height": 1650.0,
            "width": 1150.0,
            "riser_count": 11,
            "tread_depth": 300.0,
            "waist_thickness": 180.0,
            "runs": [{
                "type": "straight",
                "start": [0.0, 2000.0, 1650.0],
                "end": [3000.0, 2000.0, 1650.0],
                "width": 1150.0,
                "riser_count": 11,
                "base_elevation": 1650.0
            }]
        });

        let m = build_stair_mesh(&stair, 1.0, &lvl_z).expect("stair mesh");
        assert!(mesh_is_closed(&m), "stair mesh must be watertight");
        let min_z = m.0.iter().map(|v| v[2]).fold(f64::INFINITY, f64::min);
        let max_z = m.0.iter().map(|v| v[2]).fold(f64::NEG_INFINITY, f64::max);
        assert!((min_z - 1650.0).abs() < 1e-6, "min_z={min_z}");
        // Top tread sits one riser (150 mm) below full rise (1650 + 1650 - 150 = 3150)
        assert!((max_z - 3150.0).abs() < 1e-6, "max_z={max_z}");

        // Exact analytical volume for 10 treads (300x150) over 180 mm waist, width 1150 mm
        let down = 180.0 * (1.0_f64 + 0.5 * 0.5).sqrt();
        let s_cross = down / 0.5;
        let expected_area = 300.0 * 150.0 * 55.0 - 0.5 * (3000.0 - s_cross) * (1500.0 - down);
        let expected_vol = expected_area * 1150.0;
        let got_vol = mesh_signed_volume(&m);
        assert!(
            (got_vol - expected_vol).abs() / expected_vol < 1e-4,
            "volume mismatch: got {got_vol} vs expected {expected_vol}"
        );

        // Hosted flight walk line still climbs the full rise (1650 -> 3300) for railings
        let flights = extract_stair_or_ramp_flights(&stair, 1.0, &lvl_z);
        assert_eq!(flights.len(), 1);
        assert!((flights[0].p0[2] - 1650.0).abs() < 1e-6);
        assert!((flights[0].p1[2] - 3300.0).abs() < 1e-6);
    }

    #[test]
    fn arc162_low_heights_are_not_silently_clamped_to_100mm() {
        let mut lvl_z = HashMap::new();
        lvl_z.insert("l1".to_string(), 0.0);

        // Walls below 10 mm and below 100 mm resolve to exact height
        let wall_5 = json!({ "kind": "wall", "level": "L1", "height": 5.0 });
        assert!(
            (resolve_constrained_height_mm(&wall_5, 0.0, &lvl_z, 1.0, 3000.0) - 5.0).abs() < 1e-6
        );
        let wall_14 = json!({ "kind": "wall", "level": "L1", "height": 14.2 });
        assert!(
            (resolve_constrained_height_mm(&wall_14, 3000.0, &lvl_z, 1.0, 3000.0) - 14.2).abs()
                < 1e-6
        );

        // Low single-step stair (< 100 mm) keeps its exact height
        let low_stair = json!({
            "sync_key": "stair/low",
            "kind": "stair",
            "level": "L1",
            "height": 60.0,
            "width": 1000.0,
            "riser_count": 1,
            "start": [0.0, 0.0, 0.0],
            "end": [300.0, 0.0, 0.0],
            "waist_thickness": 20.0
        });
        let sm = build_stair_mesh(&low_stair, 1.0, &lvl_z).expect("low stair mesh");
        let sm_max_z = sm.0.iter().map(|v| v[2]).fold(f64::NEG_INFINITY, f64::max);
        assert!((sm_max_z - 60.0).abs() < 1e-6, "sm_max_z={sm_max_z}");

        // Low railing (< 100 mm) keeps its exact height and stays watertight
        let low_rail = json!({
            "sync_key": "rail/low",
            "kind": "railing",
            "level": "L1",
            "height": 60.0,
            "thickness_mm": 40.0,
            "path": [{ "type": "line", "start": [0.0, 0.0, 0.0], "end": [2000.0, 0.0, 0.0] }]
        });
        let rm = build_railing_mesh(&low_rail, 1.0, &lvl_z, None).expect("low rail mesh");
        assert!(mesh_is_closed(&rm), "low railing mesh must be watertight");
        let rm_min_z = rm.0.iter().map(|v| v[2]).fold(f64::INFINITY, f64::min);
        let rm_max_z = rm.0.iter().map(|v| v[2]).fold(f64::NEG_INFINITY, f64::max);
        assert!((rm_min_z - 0.0).abs() < 1e-6, "rm_min_z={rm_min_z}");
        assert!((rm_max_z - 60.0).abs() < 1e-6, "rm_max_z={rm_max_z}");
    }

    #[test]
    fn arc159_explicit_column_dims_exceeding_2500mm_ignore_type_name() {
        let pylon = json!({
            "kind": "column",
            "type_name": "Pylon_400x400",
            "width_mm": 250.0,
            "depth_mm": 5000.0
        });
        let res = resolve_column_dims_with_source(&pylon, 1.0, None);
        assert_eq!(res.width_mm, 250.0);
        assert_eq!(res.depth_mm, 5000.0);
        assert!(!res.used_default);

        let very_long = json!({
            "kind": "column",
            "type_name": "UnrelatedName",
            "width_mm": 300.0,
            "depth_mm": 12000.0
        });
        assert_eq!(resolve_column_dims_mm(&very_long, 1.0, None), (300.0, 12000.0));

        let unknown = json!({
            "kind": "column",
            "type_name": "Pylon_0"
        });
        let res_u = resolve_column_dims_with_source(&unknown, 1.0, None);
        assert!(res_u.used_default);
        assert_eq!((res_u.width_mm, res_u.depth_mm), (400.0, 400.0));
    }

    #[test]
    fn arc184_ramp_solid_per_run_slope_arc_and_sketched_runs() {
        let mut lvl_z = HashMap::new();
        lvl_z.insert("l1".to_string(), 0.0);
        lvl_z.insert("l2".to_string(), 3600.0);

        // 1. Solid-to-base wedge ramp: base_z = 0, top = 500, length = 5000, width = 1200
        let solid_ramp = json!({
            "sync_key": "ramp/solid",
            "kind": "ramp",
            "level": "L1",
            "width": 1200.0,
            "thickness": 200.0,
            "solid": true,
            "height": 500.0,
            "slope": 0.1,
            "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [5000.0, 0.0, 500.0] }
        });
        let sm = build_ramp_mesh(&solid_ramp, 1.0, &lvl_z).expect("solid ramp mesh");
        assert!(mesh_is_closed(&sm), "solid ramp must be watertight");
        let min_z = sm.0.iter().map(|v| v[2]).fold(f64::INFINITY, f64::min);
        let max_z = sm.0.iter().map(|v| v[2]).fold(f64::NEG_INFINITY, f64::max);
        assert!((min_z - 0.0).abs() < 1e-6, "min_z={min_z}");
        assert!((max_z - 500.0).abs() < 1e-6, "max_z={max_z}");
        let expected_wedge_vol = 0.5 * 5000.0 * 500.0 * 1200.0;
        let got_wedge_vol = mesh_signed_volume(&sm);
        assert!(
            (got_wedge_vol - expected_wedge_vol).abs() / expected_wedge_vol < 1e-4,
            "wedge volume {got_wedge_vol} vs {expected_wedge_vol}"
        );

        // 2. Multi-run ramp with different per-run slopes must NOT override run Z with proportional split
        let multi_slope = json!({
            "sync_key": "ramp/multi",
            "kind": "ramp",
            "level": "L2",
            "width": 1500.0,
            "thickness": 200.0,
            "height": 780.0,
            "slope": 0.05,
            "runs": [
                {
                    "type": "straight",
                    "start": [0.0, 0.0, 3600.0],
                    "end": [6000.0, 0.0, 3900.0],
                    "width": 1500.0,
                    "base_elevation": 3600.0,
                    "height": 300.0,
                    "slope": 0.05
                },
                {
                    "type": "straight",
                    "start": [7500.0, 0.0, 3900.0],
                    "end": [13500.0, 0.0, 4380.0],
                    "width": 1500.0,
                    "base_elevation": 3900.0,
                    "height": 480.0,
                    "slope": 0.08
                }
            ]
        });
        let mm = build_ramp_mesh(&multi_slope, 1.0, &lvl_z).expect("multi-slope ramp");
        assert!(mesh_is_closed(&mm));
        let mm_max_z = mm.0.iter().map(|v| v[2]).fold(f64::NEG_INFINITY, f64::max);
        assert!((mm_max_z - 4380.0).abs() < 1e-3, "mm_max_z={mm_max_z}");

        // 3. Curved 90 deg arc ramp (both slab and solid-to-base)
        let r = 3000.0_f64;
        let mid_pt = [r * (1.0 - std::f64::consts::FRAC_1_SQRT_2), r * std::f64::consts::FRAC_1_SQRT_2, 117.8];
        let arc_slab = json!({
            "sync_key": "ramp/arc_slab",
            "kind": "ramp",
            "level": "L1",
            "width": 1200.0,
            "thickness": 200.0,
            "height": 235.6,
            "slope": 0.05,
            "curve": { "type": "arc", "start": [0.0, 0.0, 0.0], "mid": mid_pt, "end": [r, r, 235.6] }
        });
        let am = build_ramp_mesh(&arc_slab, 1.0, &lvl_z).expect("arc slab ramp");
        assert!(mesh_is_closed(&am), "curved slab ramp must be watertight");
        let expected_arc_vol = (std::f64::consts::FRAC_PI_2 * r) * 1200.0 * 200.0;
        let got_arc_vol = mesh_signed_volume(&am);
        assert!(
            (got_arc_vol - expected_arc_vol).abs() / expected_arc_vol < 0.01,
            "arc slab volume {got_arc_vol} vs {expected_arc_vol}"
        );

        let mut arc_solid = arc_slab.clone();
        arc_solid["solid"] = json!(true);
        let asm = build_ramp_mesh(&arc_solid, 1.0, &lvl_z).expect("arc solid ramp");
        assert!(mesh_is_closed(&asm), "curved solid ramp must be watertight");
        let asm_min_z = asm.0.iter().map(|v| v[2]).fold(f64::INFINITY, f64::min);
        assert!((asm_min_z - 0.0).abs() < 1e-6);

        // 4. Sketched run boundary (trapezoidal mitred flight)
        let sketched_run = json!({
            "sync_key": "ramp/sketched",
            "kind": "ramp",
            "level": "L1",
            "width": 1200.0,
            "thickness": 200.0,
            "height": 250.0,
            "runs": [{
                "type": "sketched",
                "start": [0.0, 0.0, 0.0],
                "end": [5000.0, 0.0, 250.0],
                "width": 1200.0,
                "base_elevation": 0.0,
                "height": 250.0,
                "boundary": [
                    { "type": "line", "start": [0.0, -600.0, 0.0], "end": [5600.0, -600.0, 0.0] },
                    { "type": "line", "start": [5600.0, -600.0, 0.0], "end": [4400.0, 600.0, 0.0] },
                    { "type": "line", "start": [4400.0, 600.0, 0.0], "end": [0.0, 600.0, 0.0] },
                    { "type": "line", "start": [0.0, 600.0, 0.0], "end": [0.0, -600.0, 0.0] }
                ]
            }]
        });
        let skm = build_ramp_mesh(&sketched_run, 1.0, &lvl_z).expect("sketched run ramp");
        assert!(mesh_is_closed(&skm), "sketched run ramp must be watertight");
        assert!(mesh_signed_volume(&skm) > 1e9);
    }
}

#[cfg(test)]
mod wall_profile_tests {
    use super::*;
    use crate::bpv1::{pack_ir_to_bpv1, PackOptions};
    use crate::csg::{mesh_is_closed, mesh_signed_volume};
    use crate::scene::{ir_to_viewer_scene, SceneOptions};
    use crate::v03::IrV03Context;
    use crate::wall_joins::build_plain_wall_meshes;
    use serde_json::json;

    fn gable_profile_ccw() -> Value {
        json!([
            { "type": "line", "start": [0.0, 0.0, 0.0], "end": [6000.0, 0.0, 0.0] },
            { "type": "line", "start": [6000.0, 0.0, 0.0], "end": [3000.0, 0.0, 3000.0] },
            { "type": "line", "start": [3000.0, 0.0, 3000.0], "end": [0.0, 0.0, 0.0] }
        ])
    }

    fn gable_profile_cw() -> Value {
        json!([
            { "type": "line", "start": [0.0, 0.0, 0.0], "end": [3000.0, 0.0, 3000.0] },
            { "type": "line", "start": [3000.0, 0.0, 3000.0], "end": [6000.0, 0.0, 0.0] },
            { "type": "line", "start": [6000.0, 0.0, 0.0], "end": [0.0, 0.0, 0.0] }
        ])
    }

    #[test]
    fn arc225_gable_wall_axis_aligned_volume_and_profile_precedence_over_curve() {
        let expected_vol = 0.5 * 6000.0 * 3000.0 * 200.0;

        for (label, profile_val, with_curve) in [
            ("ccw_profile_only", gable_profile_ccw(), false),
            ("cw_profile_only", gable_profile_cw(), false),
            ("ccw_profile_and_curve", gable_profile_ccw(), true),
            ("cw_profile_and_curve", gable_profile_cw(), true),
        ] {
            let mut wall = json!({
                "sync_key": "wall/gable",
                "kind": "wall",
                "level": "Level 1",
                "thickness_mm": 200.0,
                "height": 3000.0,
                "profile": profile_val
            });
            if with_curve {
                wall["curve"] = json!({
                    "type": "line",
                    "start": [0.0, 0.0, 0.0],
                    "end": [6000.0, 0.0, 0.0]
                });
            }
            let doc = json!({
                "schema_version": "0.4",
                "units": "mm",
                "elements": [
                    { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
                    wall
                ]
            });

            let mut lvl_z = HashMap::new();
            lvl_z.insert("level 1".to_string(), 0.0);
            let ctx = IrV03Context::from_doc(&doc, 1.0, &lvl_z);
            let hw = ctx.host_walls.get("wall/gable").expect("host wall present");
            assert!(hw.profile.is_some(), "{label}: profile must be populated");

            let meshes = build_plain_wall_meshes("wall/gable", hw, &ctx);
            assert_eq!(meshes.len(), 1, "{label}: expected 1 mesh");
            assert!(mesh_is_closed(&meshes[0]), "{label}: mesh must be closed");
            let vol = mesh_signed_volume(&meshes[0]);
            assert!(
                (vol - expected_vol).abs() / expected_vol < 1e-6,
                "{label}: vol={vol} expected={expected_vol}"
            );

            // Check tight AABB: X in [0, 6000], Y in [-100, 100], Z in [0, 3000]
            let mut mn = [f64::INFINITY; 3];
            let mut mx = [f64::NEG_INFINITY; 3];
            for v in &meshes[0].0 {
                for k in 0..3 {
                    mn[k] = mn[k].min(v[k]);
                    mx[k] = mx[k].max(v[k]);
                }
            }
            assert!((mn[0] - 0.0).abs() < 1e-3 && (mx[0] - 6000.0).abs() < 1e-3);
            assert!((mn[1] - (-100.0)).abs() < 1e-3 && (mx[1] - 100.0).abs() < 1e-3);
            assert!((mn[2] - 0.0).abs() < 1e-3 && (mx[2] - 3000.0).abs() < 1e-3);

            // Verify BPV1 pack + ViewerScenePayload also emit the exact triangular gable mesh
            let (bpv1_bytes, stats) = pack_ir_to_bpv1(&doc, &PackOptions::default()).expect("bpv1");
            assert!(!bpv1_bytes.is_empty());
            assert_eq!(stats.elements, 1);

            let scene = ir_to_viewer_scene(&doc, None, None, &SceneOptions::default());
            let els = scene["elements"].as_array().expect("scene elements");
            let w_el = els
                .iter()
                .find(|e| e["sync_key"] == "wall/gable")
                .expect("wall in viewer scene");
            let m0 = &w_el["meshes"].as_array().expect("meshes")[0];
            let flat_v = m0["vertices"].as_array().expect("verts");
            let flat_i = m0["indices"].as_array().expect("indices");
            let verts_mm: Vec<[f64; 3]> = flat_v
                .as_chunks::<3>()
                .0
                .iter()
                .map(|c| {
                    [
                        c[0].as_f64().unwrap_or(0.0) * 1000.0,
                        c[1].as_f64().unwrap_or(0.0) * 1000.0,
                        c[2].as_f64().unwrap_or(0.0) * 1000.0,
                    ]
                })
                .collect();
            let tris: Vec<[u32; 3]> = flat_i
                .as_chunks::<3>()
                .0
                .iter()
                .map(|c| {
                    [
                        c[0].as_u64().unwrap_or(0) as u32,
                        c[1].as_u64().unwrap_or(0) as u32,
                        c[2].as_u64().unwrap_or(0) as u32,
                    ]
                })
                .collect();
            let scene_vol = mesh_signed_volume(&(verts_mm, tris));
            assert!(
                (scene_vol - expected_vol).abs() / expected_vol < 1e-4,
                "{label}: viewer scene vol={scene_vol} expected={expected_vol}"
            );
            assert_eq!(w_el["dimensions"]["length_mm"], json!(6000.0));
            assert_eq!(w_el["dimensions"]["height_mm"], json!(3000.0));
        }
    }

    #[test]
    fn arc225_rotated_37_deg_gable_wall_exact_volume_and_tight_bounds() {
        let angle = 37.0_f64.to_radians();
        let (sin_a, cos_a) = angle.sin_cos();
        let rot = |u: f64, z: f64| -> [f64; 3] { [1000.0 + u * cos_a, 2000.0 + u * sin_a, z] };

        let p0 = rot(0.0, 0.0);
        let p1 = rot(6000.0, 0.0);
        let apex = rot(3000.0, 3000.0);

        let prof_segs = vec![
            json!({ "type": "line", "start": p0, "end": p1 }),
            json!({ "type": "line", "start": p1, "end": apex }),
            json!({ "type": "line", "start": apex, "end": p0 }),
        ];

        let prof = parse_wall_profile_2d(&prof_segs, None, 1.0).expect("parsed rotated profile");
        let mesh = extrude_wall_profile_mesh(&prof, 200.0, &[]).expect("extruded rotated mesh");
        assert!(mesh_is_closed(&mesh), "rotated gable mesh must be closed");

        let expected_vol = 0.5 * 6000.0 * 3000.0 * 200.0;
        let vol = mesh_signed_volume(&mesh);
        assert!(
            (vol - expected_vol).abs() / expected_vol < 1e-6,
            "rotated vol={vol} expected={expected_vol}"
        );

        // Verify tight rotated geometry: every vertex must lie within ±100 mm perpendicular to wall plane
        // (an axis_box would bloat perpendicular thickness to thousands of mm!).
        let wall_normal_xy = [-sin_a, cos_a];
        let mut max_perp = 0.0_f64;
        for v in &mesh.0 {
            let perp = ((v[0] - 1000.0) * wall_normal_xy[0] + (v[1] - 2000.0) * wall_normal_xy[1]).abs();
            max_perp = max_perp.max(perp);
            // Also verify no vertex exists above the triangular gable roof slope!
            let along = (v[0] - 1000.0) * cos_a + (v[1] - 2000.0) * sin_a;
            let slope_z = 3000.0 - (along - 3000.0).abs();
            assert!(
                v[2] <= slope_z + 1e-3,
                "vertex {:?} exceeds gable slope_z={slope_z}",
                v
            );
        }
        assert!(
            (max_perp - 100.0).abs() < 1e-3,
            "max perpendicular offset must be 100 mm, got {max_perp}"
        );
    }

    #[test]
    fn arc225_gable_wall_with_hosted_window_door_and_neighbor_join_guard() {
        let doc = json!({
            "schema_version": "0.4",
            "units": "mm",
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
                {
                    "sync_key": "wall/gable_win",
                    "kind": "wall",
                    "level": "Level 1",
                    "thickness_mm": 200.0,
                    "join_ends": true,
                    "profile": gable_profile_ccw(),
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [6000.0, 0.0, 0.0] }
                },
                // Orthogonal wall with join_ends=true meeting at [0,0,0]: must NOT corrupt the gable profile wall!
                {
                    "sync_key": "wall/orth",
                    "kind": "wall",
                    "level": "Level 1",
                    "thickness_mm": 200.0,
                    "height": 3000.0,
                    "join_ends": true,
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [0.0, 4000.0, 0.0] }
                },
                // Strictly interior 1200x1000 window opening centered in the gable triangle
                {
                    "sync_key": "op/win_1",
                    "kind": "opening",
                    "host_sync_key": "wall/gable_win",
                    "boundary": [
                        { "type": "line", "start": [2400.0, 0.0, 600.0], "end": [3600.0, 0.0, 600.0] },
                        { "type": "line", "start": [3600.0, 0.0, 600.0], "end": [3600.0, 0.0, 1600.0] },
                        { "type": "line", "start": [3600.0, 0.0, 1600.0], "end": [2400.0, 0.0, 1600.0] },
                        { "type": "line", "start": [2400.0, 0.0, 1600.0], "end": [2400.0, 0.0, 600.0] }
                    ]
                },
                // Second gable wall with a floor-touching hosted door (sill_height = 0)
                {
                    "sync_key": "wall/gable_door",
                    "kind": "wall",
                    "level": "Level 1",
                    "thickness_mm": 200.0,
                    "profile": [
                        { "type": "line", "start": [10000.0, 0.0, 0.0], "end": [16000.0, 0.0, 0.0] },
                        { "type": "line", "start": [16000.0, 0.0, 0.0], "end": [13000.0, 0.0, 3000.0] },
                        { "type": "line", "start": [13000.0, 0.0, 3000.0], "end": [10000.0, 0.0, 0.0] }
                    ]
                },
                {
                    "sync_key": "door/d1",
                    "kind": "door",
                    "host_sync_key": "wall/gable_door",
                    "level": "Level 1",
                    "location": [13000.0, 0.0, 0.0],
                    "sill_height": 0.0,
                    "width_mm": 1000.0,
                    "height_mm": 2000.0
                }
            ]
        });

        let mut lvl_z = HashMap::new();
        lvl_z.insert("level 1".to_string(), 0.0);
        let ctx = IrV03Context::from_doc(&doc, 1.0, &lvl_z);

        // 1. Gable with interior window opening
        let hw_win = &ctx.host_walls["wall/gable_win"];
        let meshes_win = build_plain_wall_meshes("wall/gable_win", hw_win, &ctx);
        assert_eq!(meshes_win.len(), 1);
        assert!(mesh_is_closed(&meshes_win[0]));
        let vol_win = mesh_signed_volume(&meshes_win[0]);
        let exp_win = (0.5 * 6000.0 * 3000.0 - 1200.0 * 1000.0) * 200.0;
        assert!(
            (vol_win - exp_win).abs() / exp_win < 1e-6,
            "gable+window vol={vol_win} expected={exp_win}"
        );
        // Must not be extended past x=0 by wall_joins
        let min_x = meshes_win[0]
            .0
            .iter()
            .map(|v| v[0])
            .fold(f64::INFINITY, f64::min);
        assert!((min_x - 0.0).abs() < 1e-3, "profile wall extended to min_x={min_x}");

        // 2. Gable with floor-touching door opening (CSG boundary-cut path)
        let hw_door = &ctx.host_walls["wall/gable_door"];
        let meshes_door = build_plain_wall_meshes("wall/gable_door", hw_door, &ctx);
        assert_eq!(meshes_door.len(), 1);
        assert!(mesh_is_closed(&meshes_door[0]));
        let vol_door = mesh_signed_volume(&meshes_door[0]);
        let exp_door = (0.5 * 6000.0 * 3000.0 - 1000.0 * 2000.0) * 200.0;
        assert!(
            (vol_door - exp_door).abs() / exp_door < 1e-4,
            "gable+door vol={vol_door} expected={exp_door}"
        );
    }

    #[test]
    fn arc225_concave_stepped_and_arched_nurbs_wall_profiles() {
        // 1. Concave L-shaped stepped wall profile: 4000x3000 minus upper-right 2000x1500 notch
        let stepped = vec![
            json!({ "type": "line", "start": [0.0, 0.0, 0.0], "end": [4000.0, 0.0, 0.0] }),
            json!({ "type": "line", "start": [4000.0, 0.0, 0.0], "end": [4000.0, 0.0, 1500.0] }),
            json!({ "type": "line", "start": [4000.0, 0.0, 1500.0], "end": [2000.0, 0.0, 1500.0] }),
            json!({ "type": "line", "start": [2000.0, 0.0, 1500.0], "end": [2000.0, 0.0, 3000.0] }),
            json!({ "type": "line", "start": [2000.0, 0.0, 3000.0], "end": [0.0, 0.0, 3000.0] }),
            json!({ "type": "line", "start": [0.0, 0.0, 3000.0], "end": [0.0, 0.0, 0.0] }),
        ];
        let prof_s = parse_wall_profile_2d(&stepped, None, 1.0).expect("stepped profile");
        let mesh_s = extrude_wall_profile_mesh(&prof_s, 250.0, &[]).expect("stepped mesh");
        assert!(mesh_is_closed(&mesh_s));
        let exp_s = (4000.0 * 3000.0 - 2000.0 * 1500.0) * 250.0;
        let vol_s = mesh_signed_volume(&mesh_s);
        assert!(
            (vol_s - exp_s).abs() / exp_s < 1e-6,
            "stepped vol={vol_s} exp={exp_s}"
        );

        // 2. Arched-top wall profile: 2000x2000 base + semicircular arch of radius 1000
        let arched = vec![
            json!({ "type": "line", "start": [0.0, 0.0, 0.0], "end": [2000.0, 0.0, 0.0] }),
            json!({ "type": "line", "start": [2000.0, 0.0, 0.0], "end": [2000.0, 0.0, 2000.0] }),
            json!({ "type": "arc", "start": [2000.0, 0.0, 2000.0], "mid": [1000.0, 0.0, 3000.0], "end": [0.0, 0.0, 2000.0] }),
            json!({ "type": "line", "start": [0.0, 0.0, 2000.0], "end": [0.0, 0.0, 0.0] }),
        ];
        let prof_a = parse_wall_profile_2d(&arched, None, 1.0).expect("arched profile");
        let mesh_a = extrude_wall_profile_mesh(&prof_a, 200.0, &[]).expect("arched mesh");
        assert!(mesh_is_closed(&mesh_a));
        let exp_a = (2000.0 * 2000.0 + 0.5 * std::f64::consts::PI * 1000.0 * 1000.0) * 200.0;
        let vol_a = mesh_signed_volume(&mesh_a);
        assert!(
            (vol_a - exp_a).abs() / exp_a < 0.01,
            "arched vol={vol_a} exp={exp_a}"
        );

        // 3. Parabolic quadratic NURBS-top wall profile: z(x) = 2000 + 4*1000*(t*(1-t)) over x in [0, 4000]
        // Quadratic Bezier with control points (0,0,2000), (2000,0,4000), (4000,0,2000):
        // area under parabola above z=2000 is (2/3) * 4000 * 1000 (apex at z=3000)
        let nurbs_top = vec![
            json!({ "type": "line", "start": [0.0, 0.0, 0.0], "end": [4000.0, 0.0, 0.0] }),
            json!({ "type": "line", "start": [4000.0, 0.0, 0.0], "end": [4000.0, 0.0, 2000.0] }),
            json!({
                "type": "nurbs",
                "degree": 2,
                "control_points": [[4000.0, 0.0, 2000.0], [2000.0, 0.0, 4000.0], [0.0, 0.0, 2000.0]],
                "knots": [0.0, 0.0, 0.0, 1.0, 1.0, 1.0]
            }),
            json!({ "type": "line", "start": [0.0, 0.0, 2000.0], "end": [0.0, 0.0, 0.0] }),
        ];
        let prof_n = parse_wall_profile_2d(&nurbs_top, None, 1.0).expect("nurbs profile");
        let mesh_n = extrude_wall_profile_mesh(&prof_n, 200.0, &[]).expect("nurbs mesh");
        assert!(mesh_is_closed(&mesh_n));
        let exp_n = (4000.0 * 2000.0 + (2.0 / 3.0) * 4000.0 * 1000.0) * 200.0;
        let vol_n = mesh_signed_volume(&mesh_n);
        assert!(
            (vol_n - exp_n).abs() / exp_n < 0.01,
            "nurbs vol={vol_n} exp={exp_n}"
        );
    }
}
