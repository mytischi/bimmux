//! Scene/BIM IR v0.1 & v0.2 -> closed f64 `TriMesh` geometry builders (in mm),
//! 2D ear-clipping triangulation with holes, catalog dimension hints, and
//! Revit `pull_clash_geometry` cache loading.

use super::geometry_defaults;
use super::types::{ClashBody, DimensionHints};
use crate::errors::{CliError, EXIT_INTERNAL};
use parry3d_f64::math::Vector;
use parry3d_f64::shape::TriMesh;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

pub(crate) type RawMesh = (Vec<[f64; 3]>, Vec<[u32; 3]>);

pub(crate) struct BuiltMesh {
    pub mesh: TriMesh,
    pub min: [f64; 3],
    pub max: [f64; 3],
    pub centroid: [f64; 3],
}

pub(crate) fn build_trimesh(verts: Vec<[f64; 3]>, indices: Vec<[u32; 3]>) -> Option<BuiltMesh> {
    if verts.len() < 3 || indices.is_empty() {
        return None;
    }
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    let mut pverts = Vec::with_capacity(verts.len());
    for v in &verts {
        if !v[0].is_finite() || !v[1].is_finite() || !v[2].is_finite() {
            return None;
        }
        for k in 0..3 {
            if v[k] < min[k] {
                min[k] = v[k];
            }
            if v[k] > max[k] {
                max[k] = v[k];
            }
        }
        pverts.push(Vector::new(v[0], v[1], v[2]));
    }
    let clean_idx: Vec<[u32; 3]> = indices
        .into_iter()
        .filter(|t| {
            let n = pverts.len() as u32;
            t[0] < n && t[1] < n && t[2] < n && t[0] != t[1] && t[1] != t[2] && t[0] != t[2]
        })
        .collect();
    if clean_idx.is_empty() {
        return None;
    }
    let mesh = TriMesh::new(pverts, clean_idx).ok()?;
    let centroid = [
        (min[0] + max[0]) * 0.5,
        (min[1] + max[1]) * 0.5,
        (min[2] + max[2]) * 0.5,
    ];
    Some(BuiltMesh {
        mesh,
        min,
        max,
        centroid,
    })
}

pub(crate) fn box_prism_along_segment(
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
pub(crate) fn oriented_prism_along_segment_3d(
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

pub(crate) fn axis_box(min: [f64; 3], max: [f64; 3]) -> RawMesh {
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

pub(crate) fn extruded_polygon_prism_with_holes(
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
// Real Element Dimensions & Optional Catalog Hints
// ---------------------------------------------------------------------------

const WALL_THICK_BOUNDS: (f64, f64) = (30.0, 1500.0);
const SLAB_THICK_BOUNDS: (f64, f64) = (40.0, 2000.0);
const SECTION_DIM_BOUNDS: (f64, f64) = (20.0, 2500.0);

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

pub(crate) fn parse_single_dim_from_name(name: &str, min_mm: f64, max_mm: f64) -> Option<f64> {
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

pub(crate) fn positive_f64(val: Option<&Value>) -> Option<f64> {
    val.and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0)
}

pub(crate) fn non_neg_f64(val: Option<&Value>) -> Option<f64> {
    val.and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v >= 0.0)
}

/// Extract wall/slab/column/beam dimension hints from a `bimpipe pull --catalog` JSON value.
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
                WALL_THICK_BOUNDS,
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
                    SLAB_THICK_BOUNDS,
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
                SECTION_DIM_BOUNDS,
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
                SECTION_DIM_BOUNDS,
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

/// Load a `bimpipe pull --catalog` JSON file (or custom catalog JSON) into `DimensionHints`.
pub fn load_catalog_dimensions(path: &Path) -> Result<DimensionHints, CliError> {
    let raw = fs::read_to_string(path).map_err(|e| {
        CliError::validation(
            "CLASH_CATALOG_READ_ERROR",
            format!("Failed reading catalog file '{}': {}", path.display(), e),
            "Check that --catalog points to a valid JSON file produced by 'bimpipe pull --catalog'.",
            None,
        )
    })?;
    let val: Value = serde_json::from_str(&raw).map_err(|e| {
        CliError::validation(
            "CLASH_CATALOG_PARSE_ERROR",
            format!("Invalid catalog JSON '{}': {}", path.display(), e),
            "Ensure --catalog is valid UTF-8 JSON (from 'bimpipe pull --catalog --out catalog.json').",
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

pub(crate) fn resolve_wall_thickness_mm(el: &Value, scale: f64, hints: Option<&DimensionHints>) -> f64 {
    if let Some(v) = lookup_element_dim_mm(
        el,
        &["thickness_mm", "width_mm"],
        &["thickness", "width"],
        &["thickness_mm", "width_mm", "thickness", "width", "толщина", "ширина"],
        scale,
        WALL_THICK_BOUNDS,
    ) {
        return v;
    }
    let fam = el.get("family_name").and_then(Value::as_str).unwrap_or("");
    let typ = el.get("type_name").and_then(Value::as_str).unwrap_or("");
    if let Some(v) = hints.and_then(|h| h.lookup_wall_thickness(fam, typ)) {
        return v;
    }
    if let Some(v) = parse_single_dim_from_name(typ, WALL_THICK_BOUNDS.0, WALL_THICK_BOUNDS.1) {
        return v;
    }
    geometry_defaults().wall_thickness_mm
}

pub(crate) fn resolve_slab_thickness_mm(
    el: &Value,
    kind: &str,
    scale: f64,
    hints: Option<&DimensionHints>,
) -> f64 {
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
        SLAB_THICK_BOUNDS,
    ) {
        return v;
    }
    let fam = el.get("family_name").and_then(Value::as_str).unwrap_or("");
    let typ = el.get("type_name").and_then(Value::as_str).unwrap_or("");
    if let Some(v) = hints.and_then(|h| h.lookup_slab_thickness(fam, typ)) {
        return v;
    }
    if let Some(v) = parse_single_dim_from_name(typ, SLAB_THICK_BOUNDS.0, SLAB_THICK_BOUNDS.1) {
        return v;
    }
    let defs = geometry_defaults();
    match kind {
        "toposolid" => 600.0,
        "roof" => defs.roof_thickness_mm,
        "ceiling" => defs.ceiling_thickness_mm,
        _ => defs.floor_thickness_mm,
    }
}

pub(crate) fn resolve_column_dims_mm(
    el: &Value,
    scale: f64,
    hints: Option<&DimensionHints>,
) -> (f64, f64) {
    let explicit_w = lookup_element_dim_mm(
        el,
        &["width_mm", "diameter_mm"],
        &["width", "diameter"],
        &["width_mm", "width", "diameter", "b", "ширина", "диаметр"],
        scale,
        SECTION_DIM_BOUNDS,
    );
    let explicit_d = lookup_element_dim_mm(
        el,
        &["depth_mm", "thickness_mm", "diameter_mm"],
        &["depth", "thickness", "diameter"],
        &["depth_mm", "depth", "thickness", "h", "толщина", "глубина"],
        scale,
        SECTION_DIM_BOUNDS,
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
    match (explicit_w, explicit_d, fallback) {
        (Some(w), None, Some((_, d))) => (w, d),
        (Some(w), None, None) => (w, w),
        (None, Some(d), Some((w, _))) => (w, d),
        (None, Some(d), None) => (d, d),
        (None, None, Some(pair)) => pair,
        _ => (defs.column_width_mm, defs.column_depth_mm),
    }
}

pub(crate) fn resolve_beam_dims_mm(el: &Value, scale: f64, hints: Option<&DimensionHints>) -> (f64, f64) {
    let explicit_w = lookup_element_dim_mm(
        el,
        &["width_mm", "thickness_mm"],
        &["width", "thickness"],
        &["width_mm", "width", "b", "ширина"],
        scale,
        SECTION_DIM_BOUNDS,
    );
    let explicit_d = lookup_element_dim_mm(
        el,
        &["depth_mm", "height_mm"],
        &["depth"],
        &["depth_mm", "depth", "height", "h", "высота", "толщина"],
        scale,
        SECTION_DIM_BOUNDS,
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

fn tessellate_arc_2d(
    a: [f64; 2],
    b: [f64; 2],
    c: [f64; 2],
    segments: usize,
    out: &mut Vec<[f64; 2]>,
) {
    let bx = b[0] - a[0];
    let by = b[1] - a[1];
    let cx = c[0] - a[0];
    let cy = c[1] - a[1];
    let denom = 2.0 * (bx * cy - by * cx);
    if denom.abs() < 1e-6 || segments < 2 {
        out.push(a);
        return;
    }
    let b2 = bx * bx + by * by;
    let c2 = cx * cx + cy * cy;
    let ux = (cy * b2 - by * c2) / denom;
    let uy = (bx * c2 - cx * b2) / denom;
    let center = [a[0] + ux, a[1] + uy];
    let radius = (ux * ux + uy * uy).sqrt();
    if !radius.is_finite() || !(1e-3..=1e8).contains(&radius) {
        out.push(a);
        return;
    }
    let tau = std::f64::consts::TAU;
    let ang_a = (a[1] - center[1]).atan2(a[0] - center[0]);
    let ang_b = (b[1] - center[1]).atan2(b[0] - center[0]);
    let ang_c = (c[1] - center[1]).atan2(c[0] - center[0]);
    let db = (ang_b - ang_a).rem_euclid(tau);
    let dc = (ang_c - ang_a).rem_euclid(tau);
    let sweep = if db < dc { dc } else { -(tau - dc) };

    out.push(a);
    for step in 1..segments {
        let ang = ang_a + sweep * (step as f64 / segments as f64);
        out.push([
            center[0] + radius * ang.cos(),
            center[1] + radius * ang.sin(),
        ]);
    }
}

pub(crate) fn extract_curve_loop_xy(segs: &[Value], scale: f64) -> (Vec<[f64; 2]>, Option<f64>) {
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

pub(crate) fn parse_pt3(v: &Value, scale: f64) -> Option<[f64; 3]> {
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

pub(crate) fn parse_curve_endpoints(c: &Value, scale: f64) -> Option<([f64; 3], [f64; 3])> {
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

pub(crate) fn parse_inline_mesh(m: &Value, scale: f64) -> Option<RawMesh> {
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

fn extract_connected_keys(el: &Value) -> Vec<String> {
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

fn default_category_for_kind(kind: &str) -> &'static str {
    match kind {
        "wall" => "OST_Walls",
        "floor" => "OST_Floors",
        "roof" => "OST_Roofs",
        "ceiling" => "OST_Ceilings",
        "toposolid" => "OST_Toposolid",
        "column" => "OST_StructuralColumns",
        "beam" => "OST_StructuralFraming",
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

/// Convert a Scene/BIM IR v0.1/v0.2 JSON document into `ClashBody` instances in millimeters.
#[allow(dead_code)]
pub fn bodies_from_ir(doc: &Value, source_set: &str) -> Vec<ClashBody> {
    bodies_from_ir_with_hints(doc, source_set, None)
}

/// Convert a Scene/BIM IR v0.1/v0.2 JSON document into `ClashBody` instances in millimeters,
/// optionally using real element thicknesses/cross-sections from a Revit catalog (`--catalog`).
pub fn bodies_from_ir_with_hints(
    doc: &Value,
    source_set: &str,
    hints: Option<&DimensionHints>,
) -> Vec<ClashBody> {
    let defs = geometry_defaults();
    let units = doc.get("units").and_then(Value::as_str).unwrap_or("mm");
    let scale = if units.eq_ignore_ascii_case("m") {
        1000.0
    } else {
        1.0
    };
    let elements = match doc.get("elements").and_then(Value::as_array) {
        Some(a) => a,
        None => return Vec::new(),
    };

    let mut level_z: HashMap<String, f64> = HashMap::new();
    let mut hosted_openings: HashMap<String, Vec<Vec<[f64; 2]>>> = HashMap::new();
    for el in elements {
        let kind_str = el.get("kind").and_then(Value::as_str).unwrap_or("");
        if kind_str.eq_ignore_ascii_case("level") {
            let z = el.get("elevation").and_then(Value::as_f64).unwrap_or(0.0) * scale;
            if let Some(n) = el.get("name").and_then(Value::as_str) {
                level_z.insert(n.to_lowercase(), z);
            }
            if let Some(sk) = el.get("sync_key").and_then(Value::as_str) {
                level_z.insert(sk.to_lowercase(), z);
            }
        } else if kind_str.eq_ignore_ascii_case("opening") {
            if let (Some(host_sk), Some(bnd)) = (
                el.get("host_sync_key").and_then(Value::as_str),
                el.get("boundary").and_then(Value::as_array),
            ) {
                let (h_pts, _) = extract_curve_loop_xy(bnd, scale);
                if h_pts.len() >= 3 {
                    hosted_openings
                        .entry(host_sk.to_lowercase())
                        .or_default()
                        .push(h_pts);
                }
            }
        }
    }

    let mut bodies = Vec::new();
    for (idx, el) in elements.iter().enumerate() {
        let kind = el
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_lowercase();
        if kind == "level" || kind == "grid" || kind == "room" || kind == "area" || kind == "opening"
        {
            continue;
        }
        let sync_key = el
            .get("sync_key")
            .and_then(Value::as_str)
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("el_{}", idx));
        let name = el
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(&sync_key)
            .to_string();
        let level = el
            .get("level")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let lvl_z = level_z.get(&level.to_lowercase()).copied().unwrap_or(0.0);
        let category = el
            .get("category")
            .or_else(|| el.get("revit").and_then(|r| r.get("category")))
            .and_then(Value::as_str)
            .unwrap_or_else(|| default_category_for_kind(&kind))
            .to_string();
        let unique_id = el
            .get("revit")
            .and_then(|r| r.get("unique_id"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let element_id = el
            .get("revit")
            .and_then(|r| r.get("element_id"))
            .and_then(Value::as_i64);
        let ifc_guid = el
            .get("extensions")
            .and_then(|x| x.get("ifc"))
            .and_then(|i| i.get("global_id"))
            .and_then(Value::as_str)
            .unwrap_or(&unique_id)
            .to_string();
        let link_name = el
            .get("link_source")
            .and_then(|ls| ls.get("link_name"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let host_sync_key = el
            .get("host_sync_key")
            .and_then(Value::as_str)
            .map(|s| s.to_string());
        let host_id = host_sync_key.clone();
        let connected_keys = extract_connected_keys(el);
        let mut axis_endpoints: Option<([f64; 3], [f64; 3])> = None;
        let mut thickness_mm: f64 = 0.0;

        let geom: Option<RawMesh> = match kind.as_str() {
            "wall" => {
                let wall_thick = resolve_wall_thickness_mm(el, scale, hints);
                thickness_mm = wall_thick;
                if let Some(curve) = el.get("curve") {
                    if let Some((mut p0, mut p1)) = parse_curve_endpoints(curve, scale) {
                        let base_off =
                            el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
                        let has_lvl =
                            !level.is_empty() && level_z.contains_key(&level.to_lowercase());
                        if has_lvl {
                            let target_z = lvl_z + base_off;
                            if (p0[2].abs() < 1e-3 && p1[2].abs() < 1e-3)
                                || ((p0[2] - target_z).abs() < 1.0
                                    && (p1[2] - target_z).abs() < 1.0)
                                || base_off.abs() > 1e-3
                            {
                                p0[2] = target_z;
                                p1[2] = target_z;
                            }
                        } else {
                            p0[2] += base_off;
                            p1[2] += base_off;
                        }
                        axis_endpoints = Some((p0, p1));
                        let h = el
                            .get("height")
                            .and_then(Value::as_f64)
                            .map(|v| v * scale)
                            .unwrap_or(defs.wall_default_height_mm);
                        box_prism_along_segment(p0, p1, wall_thick, 0.0, h)
                    } else {
                        None
                    }
                } else if let Some(prof) = el.get("profile").and_then(Value::as_array) {
                    let mut pts = Vec::new();
                    for seg in prof {
                        if let Some((s, e)) = parse_curve_endpoints(seg, scale) {
                            pts.push(s);
                            pts.push(e);
                        }
                    }
                    if pts.len() >= 3 {
                        let mut mn = [f64::INFINITY; 3];
                        let mut mx = [f64::NEG_INFINITY; 3];
                        for p in &pts {
                            for k in 0..3 {
                                mn[k] = mn[k].min(p[k]);
                                mx[k] = mx[k].max(p[k]);
                            }
                        }
                        let half_t = wall_thick * 0.5;
                        for k in 0..2 {
                            if (mx[k] - mn[k]) < 20.0 {
                                mn[k] -= half_t;
                                mx[k] += half_t;
                            }
                        }
                        Some(axis_box(mn, mx))
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
            "floor" | "roof" | "ceiling" | "toposolid" => {
                if let Some(bnd) = el.get("boundary").and_then(Value::as_array) {
                    let (pts_xy, first_z) = extract_curve_loop_xy(bnd, scale);
                    let mut holes_xy: Vec<Vec<[f64; 2]>> = Vec::new();
                    if let Some(openings) = el.get("openings").and_then(Value::as_array) {
                        for op in openings {
                            let loop_arr = op
                                .as_array()
                                .or_else(|| op.get("boundary").and_then(Value::as_array));
                            if let Some(segs) = loop_arr {
                                let (h_pts, _) = extract_curve_loop_xy(segs, scale);
                                if h_pts.len() >= 3 {
                                    holes_xy.push(h_pts);
                                }
                            }
                        }
                    }
                    if let Some(extra) = hosted_openings.get(&sync_key.to_lowercase()) {
                        holes_xy.extend(extra.iter().cloned());
                    }
                    let off = el.get("offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
                    let z_top = if !level.is_empty() && level_z.contains_key(&level.to_lowercase())
                    {
                        lvl_z + off
                    } else {
                        first_z.unwrap_or(0.0) + off
                    };
                    let thick = resolve_slab_thickness_mm(el, &kind, scale, hints);
                    let (z0, z1) = if kind == "roof" {
                        (z_top, z_top + thick)
                    } else {
                        (z_top - thick, z_top)
                    };
                    extruded_polygon_prism_with_holes(&pts_xy, &holes_xy, z0, z1)
                } else {
                    None
                }
            }
            "column" => {
                if let Some(bp) = el.get("base_point").and_then(|p| parse_pt3(p, scale)) {
                    let h = el
                        .get("height")
                        .and_then(Value::as_f64)
                        .map(|v| v * scale)
                        .unwrap_or(defs.column_default_height_mm);
                    let z0 = if bp[2].abs() < 1e-3 && level_z.contains_key(&level.to_lowercase()) {
                        lvl_z
                    } else {
                        bp[2]
                    };
                    let (col_w, col_d) = resolve_column_dims_mm(el, scale, hints);
                    thickness_mm = col_w.max(col_d);
                    let hw = col_w * 0.5;
                    let hd = col_d * 0.5;
                    let rot_deg = el
                        .get("rotation_deg")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0);
                    if rot_deg.abs() > 1e-4 {
                        let (sr, cr) = rot_deg.to_radians().sin_cos();
                        let corners = [[-hw, -hd], [hw, -hd], [hw, hd], [-hw, hd]];
                        let pts_xy: Vec<[f64; 2]> = corners
                            .iter()
                            .map(|&[lx, ly]| [bp[0] + lx * cr - ly * sr, bp[1] + lx * sr + ly * cr])
                            .collect();
                        extruded_polygon_prism_with_holes(&pts_xy, &[], z0, z0 + h)
                    } else {
                        Some(axis_box(
                            [bp[0] - hw, bp[1] - hd, z0],
                            [bp[0] + hw, bp[1] + hd, z0 + h],
                        ))
                    }
                } else {
                    None
                }
            }
            "beam" => {
                if let Some(curve) = el.get("curve") {
                    if let Some((p0, p1)) = parse_curve_endpoints(curve, scale) {
                        let (beam_w, beam_d) = resolve_beam_dims_mm(el, scale, hints);
                        axis_endpoints = Some((p0, p1));
                        thickness_mm = beam_w;
                        box_prism_along_segment(p0, p1, beam_w, -beam_d, 0.0)
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
            "pipe" => {
                if let Some(curve) = el.get("curve") {
                    if let Some((p0, p1)) = parse_curve_endpoints(curve, scale) {
                        let diam =
                            positive_f64(el.get("diameter_mm")).unwrap_or(defs.pipe_diameter_mm);
                        let ins = non_neg_f64(el.get("insulation_mm")).unwrap_or(0.0);
                        let outer = diam + 2.0 * ins;
                        axis_endpoints = Some((p0, p1));
                        thickness_mm = outer;
                        oriented_prism_along_segment_3d(p0, p1, outer, outer)
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
            "duct" => {
                if let Some(curve) = el.get("curve") {
                    if let Some((p0, p1)) = parse_curve_endpoints(curve, scale) {
                        let shape = el
                            .get("shape")
                            .and_then(Value::as_str)
                            .unwrap_or("rectangular");
                        let ins = non_neg_f64(el.get("insulation_mm")).unwrap_or(0.0);
                        let (w, h) = if shape.eq_ignore_ascii_case("round") {
                            let d = positive_f64(el.get("diameter_mm"))
                                .unwrap_or(defs.duct_diameter_mm);
                            (d + 2.0 * ins, d + 2.0 * ins)
                        } else {
                            let bw =
                                positive_f64(el.get("width_mm")).unwrap_or(defs.duct_width_mm);
                            let bh =
                                positive_f64(el.get("height_mm")).unwrap_or(defs.duct_height_mm);
                            (bw + 2.0 * ins, bh + 2.0 * ins)
                        };
                        axis_endpoints = Some((p0, p1));
                        thickness_mm = w.max(h);
                        oriented_prism_along_segment_3d(p0, p1, w, h)
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
            "cable_tray" => {
                if let Some(curve) = el.get("curve") {
                    if let Some((p0, p1)) = parse_curve_endpoints(curve, scale) {
                        let w = positive_f64(el.get("width_mm"))
                            .unwrap_or(defs.cable_tray_width_mm);
                        let h = positive_f64(el.get("height_mm"))
                            .unwrap_or(defs.cable_tray_height_mm);
                        axis_endpoints = Some((p0, p1));
                        thickness_mm = w.max(h);
                        oriented_prism_along_segment_3d(p0, p1, w, h)
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
            "conduit" => {
                if let Some(curve) = el.get("curve") {
                    if let Some((p0, p1)) = parse_curve_endpoints(curve, scale) {
                        let d = positive_f64(el.get("diameter_mm"))
                            .unwrap_or(defs.conduit_diameter_mm);
                        axis_endpoints = Some((p0, p1));
                        thickness_mm = d;
                        oriented_prism_along_segment_3d(p0, p1, d, d)
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
            "mep_equipment" => {
                if let Some(loc) = el.get("location").and_then(|p| parse_pt3(p, scale)) {
                    let w = positive_f64(el.get("width_mm"))
                        .unwrap_or(defs.mep_equipment_size_mm[0]);
                    let d = positive_f64(el.get("depth_mm"))
                        .unwrap_or(defs.mep_equipment_size_mm[1]);
                    let h = positive_f64(el.get("height_mm"))
                        .unwrap_or(defs.mep_equipment_size_mm[2]);
                    thickness_mm = w.max(d);
                    let hw = w * 0.5;
                    let hd = d * 0.5;
                    let z0 = if loc[2].abs() < 1e-3 && level_z.contains_key(&level.to_lowercase()) {
                        lvl_z
                    } else {
                        loc[2]
                    };
                    let z1 = z0 + h;
                    let rot_deg = el
                        .get("rotation_deg")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0);
                    if rot_deg.abs() > 1e-4 {
                        let (sr, cr) = rot_deg.to_radians().sin_cos();
                        let corners = [[-hw, -hd], [hw, -hd], [hw, hd], [-hw, hd]];
                        let pts_xy: Vec<[f64; 2]> = corners
                            .iter()
                            .map(|&[lx, ly]| [loc[0] + lx * cr - ly * sr, loc[1] + lx * sr + ly * cr])
                            .collect();
                        extruded_polygon_prism_with_holes(&pts_xy, &[], z0, z1)
                    } else {
                        Some(axis_box(
                            [loc[0] - hw, loc[1] - hd, z0],
                            [loc[0] + hw, loc[1] + hd, z1],
                        ))
                    }
                } else {
                    None
                }
            }
            "direct_shape" | "component_family" => {
                let m_val = el
                    .get("mesh")
                    .or_else(|| el.get("geometry_ref").and_then(|g| g.get("fallback_mesh")));
                m_val.and_then(|m| parse_inline_mesh(m, scale))
            }
            "family_instance" | "door" | "window" => el
                .get("location")
                .and_then(|p| parse_pt3(p, scale))
                .map(|loc| {
                    axis_box(
                        [loc[0] - 250.0, loc[1] - 250.0, loc[2]],
                        [loc[0] + 250.0, loc[1] + 250.0, loc[2] + 500.0],
                    )
                }),
            _ => None,
        };

        if let Some((verts, indices)) = geom {
            if let Some(bm) = build_trimesh(verts, indices) {
                bodies.push(ClashBody {
                    id: format!("{}:{}", source_set, sync_key),
                    sync_key,
                    element_id,
                    unique_id,
                    ifc_guid,
                    name,
                    kind,
                    category,
                    level,
                    source_set: source_set.to_string(),
                    link_name,
                    host_id,
                    host_sync_key,
                    joined_ids: HashSet::new(),
                    connected_keys,
                    mesh: bm.mesh,
                    aabb_min: bm.min,
                    aabb_max: bm.max,
                    centroid: bm.centroid,
                    axis_endpoints,
                    thickness_mm,
                });
            }
        }
    }
    bodies
}

// ---------------------------------------------------------------------------
// Revit Clash Geometry Cache Loader (`pull_clash_geometry` dump file)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct RevitClashDump {
    elements: Vec<RevitClashElem>,
}

#[derive(Deserialize)]
struct RevitClashElem {
    id: String,
    #[serde(default)]
    sync_key: String,
    element_id: Option<i64>,
    #[serde(default)]
    unique_id: String,
    #[serde(default)]
    ifc_guid: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    category: String,
    #[serde(default)]
    level: String,
    #[serde(default)]
    link_name: String,
    #[serde(default)]
    host_id: Option<String>,
    #[serde(default)]
    joined_ids: Vec<String>,
    vertices: Vec<f64>,
    indices: Vec<u32>,
}

pub fn bodies_from_revit_cache(path: &Path) -> Result<Vec<ClashBody>, CliError> {
    let raw = fs::read_to_string(path).map_err(|e| {
        CliError::new(
            EXIT_INTERNAL,
            "CLASH_CACHE_READ_ERROR",
            format!("Failed reading Revit clash geometry cache '{}': {}", path.display(), e),
        )
    })?;
    let dump: RevitClashDump = serde_json::from_str(&raw).map_err(|e| {
        CliError::new(
            EXIT_INTERNAL,
            "CLASH_CACHE_PARSE_ERROR",
            format!("Failed parsing Revit clash geometry cache: {}", e),
        )
    })?;

    let mut bodies = Vec::with_capacity(dump.elements.len());
    for el in dump.elements {
        if el.vertices.len() < 9 || el.indices.len() < 3 {
            continue;
        }
        let verts: Vec<[f64; 3]> = el.vertices.as_chunks::<3>().0.to_vec();
        let idx: Vec<[u32; 3]> = el.indices.as_chunks::<3>().0.to_vec();
        if let Some(bm) = build_trimesh(verts, idx) {
            let src = if el.link_name.is_empty() {
                "revit:host".to_string()
            } else {
                format!("revit:link:{}", el.link_name)
            };
            bodies.push(ClashBody {
                id: el.id,
                sync_key: el.sync_key,
                element_id: el.element_id,
                unique_id: el.unique_id,
                ifc_guid: el.ifc_guid,
                name: el.name,
                kind: el.kind,
                category: el.category,
                level: el.level,
                source_set: src,
                link_name: el.link_name,
                host_id: el.host_id,
                host_sync_key: None,
                joined_ids: el.joined_ids.into_iter().collect(),
                connected_keys: Vec::new(),
                mesh: bm.mesh,
                aabb_min: bm.min,
                aabb_max: bm.max,
                centroid: bm.centroid,
                axis_endpoints: None,
                thickness_mm: 0.0,
            });
        }
    }
    Ok(bodies)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn wall_with_curve_z_and_base_offset_does_not_double_z() {
        let doc = json!({
            "schema_version": "0.2",
            "units": "mm",
            "elements": [
                { "kind": "level", "sync_key": "lvl/GL", "name": "GL", "elevation": 0.0 },
                {
                    "kind": "wall",
                    "sync_key": "wall/upper",
                    "level": "GL",
                    "base_offset": 2400.0,
                    "height": 2600.0,
                    "thickness_mm": 60.0,
                    "curve": {
                        "type": "line",
                        "start": [0.0, 0.0, 2400.0],
                        "end": [3000.0, 0.0, 2400.0]
                    }
                }
            ]
        });
        let bodies = bodies_from_ir(&doc, "test");
        assert_eq!(bodies.len(), 1);
        let b = &bodies[0];
        assert!((b.aabb_min[2] - 2400.0).abs() < 1e-3, "got min_z={}", b.aabb_min[2]);
        assert!((b.aabb_max[2] - 5000.0).abs() < 1e-3, "got max_z={}", b.aabb_max[2]);
    }

    #[test]
    fn roof_extrudes_up_and_floor_extrudes_down() {
        let doc = json!({
            "schema_version": "0.2",
            "units": "mm",
            "elements": [
                { "kind": "level", "sync_key": "lvl/GL", "name": "GL", "elevation": 0.0 },
                {
                    "kind": "floor",
                    "sync_key": "slab/1f",
                    "level": "GL",
                    "offset": 3000.0,
                    "thickness_mm": 160.0,
                    "boundary": [
                        { "type": "line", "start": [0.0, 0.0, 0.0], "end": [2000.0, 0.0, 0.0] },
                        { "type": "line", "start": [2000.0, 0.0, 0.0], "end": [2000.0, 2000.0, 0.0] },
                        { "type": "line", "start": [2000.0, 2000.0, 0.0], "end": [0.0, 2000.0, 0.0] },
                        { "type": "line", "start": [0.0, 2000.0, 0.0], "end": [0.0, 0.0, 0.0] }
                    ]
                },
                {
                    "kind": "roof",
                    "sync_key": "roof/top",
                    "level": "GL",
                    "offset": 6000.0,
                    "thickness_mm": 160.0,
                    "boundary": [
                        { "type": "line", "start": [0.0, 0.0, 0.0], "end": [2000.0, 0.0, 0.0] },
                        { "type": "line", "start": [2000.0, 0.0, 0.0], "end": [2000.0, 2000.0, 0.0] },
                        { "type": "line", "start": [2000.0, 2000.0, 0.0], "end": [0.0, 2000.0, 0.0] },
                        { "type": "line", "start": [0.0, 2000.0, 0.0], "end": [0.0, 0.0, 0.0] }
                    ]
                }
            ]
        });
        let bodies = bodies_from_ir(&doc, "test");
        let floor = bodies.iter().find(|b| b.sync_key == "slab/1f").unwrap();
        let roof = bodies.iter().find(|b| b.sync_key == "roof/top").unwrap();
        assert!((floor.aabb_min[2] - 2840.0).abs() < 1e-3);
        assert!((floor.aabb_max[2] - 3000.0).abs() < 1e-3);
        assert!((roof.aabb_min[2] - 6000.0).abs() < 1e-3);
        assert!((roof.aabb_max[2] - 6160.0).abs() < 1e-3);
    }

    #[test]
    fn slender_column_40x40_not_inflated_to_400mm() {
        let doc = json!({
            "schema_version": "0.2",
            "units": "mm",
            "elements": [
                { "kind": "level", "sync_key": "lvl/GL", "name": "GL", "elevation": 0.0 },
                {
                    "kind": "column",
                    "sync_key": "col/mullion_explicit",
                    "level": "GL",
                    "base_point": [1000.0, 1000.0, 0.0],
                    "height": 2000.0,
                    "width_mm": 40.0,
                    "depth_mm": 40.0,
                    "type_name": "Steel Mullion 40x40"
                },
                {
                    "kind": "column",
                    "sync_key": "col/mullion_byname",
                    "level": "GL",
                    "base_point": [2000.0, 1000.0, 0.0],
                    "height": 2000.0,
                    "type_name": "SHS 50x50"
                }
            ]
        });
        let bodies = bodies_from_ir(&doc, "test");
        let c1 = bodies.iter().find(|b| b.sync_key == "col/mullion_explicit").unwrap();
        let c2 = bodies.iter().find(|b| b.sync_key == "col/mullion_byname").unwrap();
        assert!(((c1.aabb_max[0] - c1.aabb_min[0]) - 40.0).abs() < 1e-3);
        assert!(((c1.aabb_max[1] - c1.aabb_min[1]) - 40.0).abs() < 1e-3);
        assert!(((c2.aabb_max[0] - c2.aabb_min[0]) - 50.0).abs() < 1e-3);
        assert!(((c2.aabb_max[1] - c2.aabb_min[1]) - 50.0).abs() < 1e-3);
    }
}
