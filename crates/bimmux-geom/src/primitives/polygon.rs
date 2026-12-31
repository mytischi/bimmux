//! 3D solid prism primitives, 2D ear-clipping triangulation with holes, and mesh merging.

use serde_json::Value;

use super::dimensions::is_round_column;
use super::RawMesh;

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

// ---------------------------------------------------------------------------
// 2D Ear-Clipping Triangulation with Holes (David Eberly Bridge-Cutting)
// ---------------------------------------------------------------------------

const POLY_DEDUP_EPS: f64 = 1e-4; // mm
pub(super) const POLY_DEDUP_EPS_SQ: f64 = POLY_DEDUP_EPS * POLY_DEDUP_EPS;

pub(super) fn cross2d(a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

pub(super) fn dist_sq_2d(a: [f64; 2], b: [f64; 2]) -> f64 {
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

pub(super) fn clean_ring_2d(pts: &[[f64; 2]], want_ccw: bool) -> Vec<[f64; 2]> {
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

pub(super) fn point_in_polygon_2d(pt: [f64; 2], ring: &[[f64; 2]]) -> bool {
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

pub(super) fn triangulate_polygon_2d(pts: &[[f64; 2]], mut poly: Vec<usize>) -> Vec<[u32; 3]> {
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
