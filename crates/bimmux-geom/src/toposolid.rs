//! Constrained Delaunay triangulation (CDT) and watertight solid prism extrusion
//! for `toposolid` elements with non-convex boundaries, holes, elevation points,
//! and split lines (ARC-165).
//!
//! Matches BIMCraft's `Model::toposolid_solid` / `shape_mesh` semantics:
//! - Boundary and hole rings are triangulated in XY with `spade` CDT so concave
//!   outlines (e.g. L/U shapes) and interior holes are respected exactly.
//! - Elevation points at boundary corners, along boundary edges, or in the interior
//!   lift the top surface (`TOL = 1.0 mm` snap); corners without an elevation point
//!   stay at `z_flat = level_z + offset`.
//! - Thickness extrudes plumb downward (`z_bottom(x, y) = z_top(x, y) - thickness_mm`),
//!   forming a closed watertight manifold with outward-facing normals.

use crate::primitives::{extruded_polygon_prism_with_holes, parse_pt3, RawMesh};
use serde_json::Value;
use spade::{ConstrainedDelaunayTriangulation, Point2, Triangulation};
use std::collections::{HashMap, HashSet};

/// Vertex snap tolerance matching BIMCraft `crate::model::TOL` (1.0 mm).
const SNAP_TOL_MM: f64 = 1.0;

/// Minimum signed area (mm^2) for a valid outer or hole ring.
const MIN_RING_AREA_MM2: f64 = 1.0;

fn signed_area_2d(pts: &[[f64; 2]]) -> f64 {
    if pts.len() < 3 {
        return 0.0;
    }
    let mut acc = 0.0;
    for i in 0..pts.len() {
        let a = pts[i];
        let b = pts[(i + 1) % pts.len()];
        acc += a[0] * b[1] - b[0] * a[1];
    }
    0.5 * acc
}

fn clean_ring(pts: &[[f64; 2]], want_ccw: bool) -> Vec<[f64; 2]> {
    let mut out: Vec<[f64; 2]> = Vec::with_capacity(pts.len());
    for &p in pts {
        if !(p[0].is_finite() && p[1].is_finite()) {
            continue;
        }
        if let Some(&prev) = out.last() {
            if (p[0] - prev[0]).hypot(p[1] - prev[1]) < 1e-4 {
                continue;
            }
        }
        out.push(p);
    }
    while out.len() >= 2 {
        let f = out[0];
        let l = *out.last().unwrap();
        if (f[0] - l[0]).hypot(f[1] - l[1]) < 1e-4 {
            out.pop();
        } else {
            break;
        }
    }
    if out.len() < 3 {
        return Vec::new();
    }
    let area = signed_area_2d(&out);
    if (want_ccw && area < 0.0) || (!want_ccw && area > 0.0) {
        out.reverse();
    }
    out
}

fn point_in_ring(p: [f64; 2], ring: &[[f64; 2]]) -> bool {
    let mut inside = false;
    let n = ring.len();
    if n < 3 {
        return false;
    }
    let mut j = n - 1;
    for i in 0..n {
        let pi = ring[i];
        let pj = ring[j];
        let intersect = ((pi[1] > p[1]) != (pj[1] > p[1]))
            && (p[0] < (pj[0] - pi[0]) * (p[1] - pi[1]) / (pj[1] - pi[1]) + pi[0]);
        if intersect {
            inside = !inside;
        }
        j = i;
    }
    inside
}

fn dist_to_segment(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> (f64, f64) {
    let abx = b[0] - a[0];
    let aby = b[1] - a[1];
    let len_sq = abx * abx + aby * aby;
    if len_sq < 1e-12 {
        return ((p[0] - a[0]).hypot(p[1] - a[1]), 0.0);
    }
    let t = (((p[0] - a[0]) * abx + (p[1] - a[1]) * aby) / len_sq).clamp(0.0, 1.0);
    let qx = a[0] + t * abx;
    let qy = a[1] + t * aby;
    ((p[0] - qx).hypot(p[1] - qy), t)
}

fn near_ring_edge(p: [f64; 2], ring: &[[f64; 2]], tol: f64) -> bool {
    for i in 0..ring.len() {
        let a = ring[i];
        let b = ring[(i + 1) % ring.len()];
        if dist_to_segment(p, a, b).0 <= tol {
            return true;
        }
    }
    false
}

/// Split segment `(a -> b)` at any vertex in `verts` that lies strictly between `a` and `b`
/// within `SNAP_TOL_MM` of the segment, returning ordered sub-segments `(u, v)`.
fn split_segment_by_vertices(a: usize, b: usize, verts: &[[f64; 2]]) -> Vec<(usize, usize)> {
    if a == b {
        return Vec::new();
    }
    let pa = verts[a];
    let pb = verts[b];
    let mut mids: Vec<(f64, usize)> = Vec::new();
    for (idx, &q) in verts.iter().enumerate() {
        if idx == a || idx == b {
            continue;
        }
        if (q[0] - pa[0]).hypot(q[1] - pa[1]) <= SNAP_TOL_MM
            || (q[0] - pb[0]).hypot(q[1] - pb[1]) <= SNAP_TOL_MM
        {
            continue;
        }
        let (d, t) = dist_to_segment(q, pa, pb);
        if d <= SNAP_TOL_MM && t > 0.0 && t < 1.0 {
            mids.push((t, idx));
        }
    }
    if mids.is_empty() {
        return vec![(a, b)];
    }
    mids.sort_by(|x, y| x.0.total_cmp(&y.0));
    let mut out = Vec::with_capacity(mids.len() + 1);
    let mut cur = a;
    for (_, m) in mids {
        if m != cur {
            out.push((cur, m));
            cur = m;
        }
    }
    if cur != b {
        out.push((cur, b));
    }
    out
}

struct SnappedVertices {
    pts: Vec<[f64; 2]>,
}

impl SnappedVertices {
    fn new() -> Self {
        Self { pts: Vec::new() }
    }

    fn add_or_find(&mut self, p: [f64; 2]) -> usize {
        for (i, &q) in self.pts.iter().enumerate() {
            if (p[0] - q[0]).hypot(p[1] - q[1]) <= SNAP_TOL_MM {
                return i;
            }
        }
        let idx = self.pts.len();
        self.pts.push(p);
        idx
    }
}

pub(crate) struct TriangulatedSurface {
    pub(crate) verts_2d: Vec<[f64; 2]>,
    pub(crate) verts_z: Vec<f64>,
    pub(crate) tris: Vec<[usize; 3]>,
}

pub(crate) fn triangulate_toposolid_surface(
    outer_xy: &[[f64; 2]],
    holes_xy: &[Vec<[f64; 2]>],
    points_3d: &[[f64; 3]],
    split_lines: &[([f64; 2], [f64; 2])],
    z_flat: f64,
) -> Option<TriangulatedSurface> {
    let outer = clean_ring(outer_xy, true);
    if outer.len() < 3 || signed_area_2d(&outer).abs() < MIN_RING_AREA_MM2 {
        return None;
    }

    let mut holes: Vec<Vec<[f64; 2]>> = Vec::new();
    for raw_h in holes_xy {
        let h = clean_ring(raw_h, false);
        if h.len() >= 3 && signed_area_2d(&h).abs() >= MIN_RING_AREA_MM2 {
            // Keep holes that lie inside or touch the outer boundary
            let any_inside = h
                .iter()
                .any(|&p| point_in_ring(p, &outer) || near_ring_edge(p, &outer, SNAP_TOL_MM));
            if any_inside {
                holes.push(h);
            }
        }
    }

    let in_domain = |p: [f64; 2]| -> bool {
        let inside_outer = point_in_ring(p, &outer) || near_ring_edge(p, &outer, SNAP_TOL_MM);
        if !inside_outer {
            return false;
        }
        for h in &holes {
            if point_in_ring(p, h) && !near_ring_edge(p, h, SNAP_TOL_MM) {
                return false;
            }
        }
        true
    };

    // 1. Collect snapped vertices: outer corners first, then holes, then elevation points & split lines.
    let mut sv = SnappedVertices::new();
    let outer_idx: Vec<usize> = outer.iter().map(|&p| sv.add_or_find(p)).collect();
    let hole_idx_lists: Vec<Vec<usize>> = holes
        .iter()
        .map(|h| h.iter().map(|&p| sv.add_or_find(p)).collect())
        .collect();

    for &pt in points_3d {
        let p2 = [pt[0], pt[1]];
        if pt[2].is_finite() && p2[0].is_finite() && p2[1].is_finite() && in_domain(p2) {
            sv.add_or_find(p2);
        }
    }

    let mut split_idx_pairs: Vec<(usize, usize)> = Vec::new();
    for &(a, b) in split_lines {
        if a[0].is_finite()
            && a[1].is_finite()
            && b[0].is_finite()
            && b[1].is_finite()
            && in_domain(a)
            && in_domain(b)
            && (a[0] - b[0]).hypot(a[1] - b[1]) > SNAP_TOL_MM
        {
            let ia = sv.add_or_find(a);
            let ib = sv.add_or_find(b);
            if ia != ib {
                split_idx_pairs.push((ia, ib));
            }
        }
    }

    // 2. Assign Z to each vertex: nearest elevation point within SNAP_TOL_MM, else z_flat.
    let verts_z: Vec<f64> = sv
        .pts
        .iter()
        .map(|&q| {
            points_3d
                .iter()
                .filter(|p| p[2].is_finite() && (p[0] - q[0]).hypot(p[1] - q[1]) <= SNAP_TOL_MM)
                .min_by(|a, b| {
                    let da = (a[0] - q[0]).hypot(a[1] - q[1]);
                    let db = (b[0] - q[0]).hypot(b[1] - q[1]);
                    da.total_cmp(&db)
                })
                .map_or(z_flat, |p| p[2])
        })
        .collect();

    // 3. Build spade CDT and insert all vertices + split constraint edges.
    let mut cdt: ConstrainedDelaunayTriangulation<Point2<f64>> =
        ConstrainedDelaunayTriangulation::new();
    let mut handles = Vec::with_capacity(sv.pts.len());
    let mut handle_to_idx: HashMap<spade::handles::FixedVertexHandle, usize> =
        HashMap::with_capacity(sv.pts.len());

    for (i, &[x, y]) in sv.pts.iter().enumerate() {
        let h = cdt.insert(Point2::new(x, y)).ok()?;
        handles.push(h);
        handle_to_idx.entry(h).or_insert(i);
    }

    let add_ring_constraints =
        |cdt: &mut ConstrainedDelaunayTriangulation<Point2<f64>>, ring: &[usize]| {
            let n = ring.len();
            for i in 0..n {
                let a = ring[i];
                let b = ring[(i + 1) % n];
                for (u, v) in split_segment_by_vertices(a, b, &sv.pts) {
                    let hu = handles[u];
                    let hv = handles[v];
                    if hu != hv && cdt.can_add_constraint(hu, hv) {
                        cdt.add_constraint(hu, hv);
                    }
                }
            }
        };

    add_ring_constraints(&mut cdt, &outer_idx);
    for h_ring in &hole_idx_lists {
        add_ring_constraints(&mut cdt, h_ring);
    }
    for (a, b) in split_idx_pairs {
        for (u, v) in split_segment_by_vertices(a, b, &sv.pts) {
            let hu = handles[u];
            let hv = handles[v];
            if hu != hv && cdt.can_add_constraint(hu, hv) {
                cdt.add_constraint(hu, hv);
            }
        }
    }

    // 4. Filter triangles whose centroid lies inside `outer` and outside all `holes`.
    let mut tris: Vec<[usize; 3]> = Vec::new();
    for face in cdt.inner_faces() {
        let [va, vb, vc] = face.vertices();
        let (Some(&ia), Some(&ib), Some(&ic)) = (
            handle_to_idx.get(&va.fix()),
            handle_to_idx.get(&vb.fix()),
            handle_to_idx.get(&vc.fix()),
        ) else {
            continue;
        };
        let pa = sv.pts[ia];
        let pb = sv.pts[ib];
        let pc = sv.pts[ic];
        let cross = (pb[0] - pa[0]) * (pc[1] - pa[1]) - (pb[1] - pa[1]) * (pc[0] - pa[0]);
        if cross.abs() < 1e-6 {
            continue;
        }
        let centroid = [
            (pa[0] + pb[0] + pc[0]) / 3.0,
            (pa[1] + pb[1] + pc[1]) / 3.0,
        ];
        if !point_in_ring(centroid, &outer) {
            continue;
        }
        if holes.iter().any(|h| point_in_ring(centroid, h)) {
            continue;
        }
        if cross > 0.0 {
            tris.push([ia, ib, ic]);
        } else {
            tris.push([ia, ic, ib]);
        }
    }

    if tris.is_empty() {
        return None;
    }

    Some(TriangulatedSurface {
        verts_2d: sv.pts,
        verts_z,
        tris,
    })
}

/// Extrude a toposolid (flat or sloped, convex or non-convex, with optional holes and split lines)
/// downward by `thickness_mm` (plumb thickness) into a watertight closed `RawMesh`.
pub fn extruded_toposolid_prism_with_holes(
    outer_xy: &[[f64; 2]],
    holes_xy: &[Vec<[f64; 2]>],
    points_3d: &[[f64; 3]],
    split_lines: &[([f64; 2], [f64; 2])],
    z_flat: f64,
    thickness_mm: f64,
) -> Option<RawMesh> {
    if !thickness_mm.is_finite() || thickness_mm <= 1e-4 {
        return None;
    }
    if points_3d.is_empty() && split_lines.is_empty() {
        return extruded_polygon_prism_with_holes(
            outer_xy,
            holes_xy,
            z_flat - thickness_mm,
            z_flat,
        );
    }

    let surf = triangulate_toposolid_surface(outer_xy, holes_xy, points_3d, split_lines, z_flat)?;
    let n = surf.verts_2d.len();
    let nu = n as u32;

    let mut verts: Vec<[f64; 3]> = Vec::with_capacity(n * 2);
    for i in 0..n {
        verts.push([surf.verts_2d[i][0], surf.verts_2d[i][1], surf.verts_z[i]]);
    }
    for i in 0..n {
        verts.push([
            surf.verts_2d[i][0],
            surf.verts_2d[i][1],
            surf.verts_z[i] - thickness_mm,
        ]);
    }

    // Derive boundary edges directly from unpaired half-edges of kept triangles
    // so side walls conform 1:1 with top and bottom caps (zero T-junctions).
    let half_edges: HashSet<(usize, usize)> = surf
        .tris
        .iter()
        .flat_map(|&[a, b, c]| [(a, b), (b, c), (c, a)])
        .collect();
    let boundary_edges: Vec<(usize, usize)> = half_edges
        .iter()
        .copied()
        .filter(|&(a, b)| !half_edges.contains(&(b, a)))
        .collect();

    let mut idx: Vec<[u32; 3]> = Vec::with_capacity(surf.tris.len() * 2 + boundary_edges.len() * 2);
    for &[a, b, c] in &surf.tris {
        let (au, bu, cu) = (a as u32, b as u32, c as u32);
        // Top cap (outward normal +Z)
        idx.push([au, bu, cu]);
        // Bottom cap (outward normal -Z)
        idx.push([nu + au, nu + cu, nu + bu]);
    }
    for (a, b) in boundary_edges {
        let (au, bu) = (a as u32, b as u32);
        // Plumb side wall quad [a_bot, b_bot, b_top, a_top]
        idx.push([nu + au, nu + bu, bu]);
        idx.push([nu + au, bu, au]);
    }

    Some((verts, idx))
}

/// Evaluate the interpolated top surface Z at `query_xy` over a triangulated toposolid surface.
/// Falls back to `z_flat` if triangulation fails or `query_xy` is outside all triangles.
pub fn sample_toposolid_surface_z(
    outer_xy: &[[f64; 2]],
    points_3d: &[[f64; 3]],
    split_lines: &[([f64; 2], [f64; 2])],
    z_flat: f64,
    query_xy: [f64; 2],
) -> f64 {
    if points_3d.is_empty() {
        return z_flat;
    }
    let Some(surf) = triangulate_toposolid_surface(outer_xy, &[], points_3d, split_lines, z_flat)
    else {
        return z_flat;
    };

    // Exact snap to a triangulated vertex first
    for (i, &p) in surf.verts_2d.iter().enumerate() {
        if (p[0] - query_xy[0]).hypot(p[1] - query_xy[1]) <= SNAP_TOL_MM {
            return surf.verts_z[i];
        }
    }

    // Barycentric lookup across kept triangles
    let mut best_outside: Option<(f64, f64)> = None;
    for &[ia, ib, ic] in &surf.tris {
        let a = surf.verts_2d[ia];
        let b = surf.verts_2d[ib];
        let c = surf.verts_2d[ic];
        let denom = (b[1] - c[1]) * (a[0] - c[0]) + (c[0] - b[0]) * (a[1] - c[1]);
        if denom.abs() < 1e-9 {
            continue;
        }
        let w0 = ((b[1] - c[1]) * (query_xy[0] - c[0]) + (c[0] - b[0]) * (query_xy[1] - c[1])) / denom;
        let w1 = ((c[1] - a[1]) * (query_xy[0] - c[0]) + (a[0] - c[0]) * (query_xy[1] - c[1])) / denom;
        let w2 = 1.0 - w0 - w1;
        let z = w0 * surf.verts_z[ia] + w1 * surf.verts_z[ib] + w2 * surf.verts_z[ic];
        let min_w = w0.min(w1).min(w2);
        if min_w >= -1e-6 {
            return z;
        }
        let penalty = -min_w;
        if best_outside.is_none_or(|(best_p, _)| penalty < best_p) {
            best_outside = Some((penalty, z));
        }
    }
    best_outside.map_or(z_flat, |(_, z)| z)
}

/// Extract IR `points: [[x, y, z], ...]` from a `toposolid` element, scaled to mm.
pub fn parse_toposolid_points(el: &Value, scale: f64) -> Vec<[f64; 3]> {
    el.get("points")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(|p| parse_pt3(p, scale)).collect())
        .unwrap_or_default()
}

/// Extract optional split lines (`split_lines` or `extensions.bimcraft_split_lines`), scaled to mm.
pub fn parse_toposolid_split_lines(el: &Value, scale: f64) -> Vec<([f64; 2], [f64; 2])> {
    let raw = el
        .get("split_lines")
        .or_else(|| el.get("extensions").and_then(|x| x.get("bimcraft_split_lines")))
        .and_then(Value::as_array);
    let Some(arr) = raw else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr {
        let Some(pair) = item.as_array() else {
            continue;
        };
        if pair.len() != 2 {
            continue;
        }
        let parse_xy = |v: &Value| -> Option<[f64; 2]> {
            let a = v.as_array()?;
            if a.len() >= 2 {
                let x = a[0].as_f64()? * scale;
                let y = a[1].as_f64()? * scale;
                if x.is_finite() && y.is_finite() {
                    return Some([x, y]);
                }
            }
            None
        };
        if let (Some(a), Some(b)) = (parse_xy(&pair[0]), parse_xy(&pair[1])) {
            out.push((a, b));
        }
    }
    out
}

/// Unified entry point for building a `toposolid` `RawMesh` from an IR element.
pub fn build_toposolid_mesh(
    outer_xy: &[[f64; 2]],
    holes_xy: &[Vec<[f64; 2]>],
    el: &Value,
    scale: f64,
    z_flat: f64,
    thickness_mm: f64,
) -> Option<RawMesh> {
    let points_3d = parse_toposolid_points(el, scale);
    let split_lines = parse_toposolid_split_lines(el, scale);
    extruded_toposolid_prism_with_holes(
        outer_xy,
        holes_xy,
        &points_3d,
        &split_lines,
        z_flat,
        thickness_mm,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::csg::{mesh_is_closed, mesh_signed_volume};

    fn bbox_of(mesh: &RawMesh) -> [f64; 6] {
        let mut b = [
            f64::INFINITY,
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        ];
        for &[x, y, z] in &mesh.0 {
            b[0] = b[0].min(x);
            b[1] = b[1].min(y);
            b[2] = b[2].min(z);
            b[3] = b[3].max(x);
            b[4] = b[4].max(y);
            b[5] = b[5].max(z);
        }
        b
    }

    #[test]
    fn arc165_sloped_non_convex_l_toposolid_matches_bbox_volume_and_watertightness() {
        let l_outline = vec![
            [12000.0, 0.0],
            [20000.0, 0.0],
            [20000.0, 8000.0],
            [16000.0, 8000.0],
            [16000.0, 4000.0],
            [12000.0, 4000.0],
        ];
        let pts = vec![
            [12000.0, 0.0, -600.0],
            [20000.0, 0.0, -300.0],
            [20000.0, 8000.0, 0.0],
            [16000.0, 8000.0, 0.0],
            [16000.0, 4000.0, -200.0],
            [12000.0, 4000.0, -500.0],
        ];
        let mesh = extruded_toposolid_prism_with_holes(&l_outline, &[], &pts, &[], 0.0, 100.0)
            .expect("sloped L toposolid mesh");
        assert!(mesh_is_closed(&mesh), "sloped L toposolid mesh must be watertight");
        let bb = bbox_of(&mesh);
        assert!((bb[0] - 12000.0).abs() < 1e-3);
        assert!((bb[1] - 0.0).abs() < 1e-3);
        assert!((bb[2] - (-700.0)).abs() < 1e-3, "min_z={}", bb[2]);
        assert!((bb[3] - 20000.0).abs() < 1e-3);
        assert!((bb[4] - 8000.0).abs() < 1e-3);
        assert!((bb[5] - 0.0).abs() < 1e-3, "max_z={}", bb[5]);
        // L area = 8000*4000 + 4000*4000 = 48_000_000 mm^2; thickness = 100 mm -> 4.8e9 mm^3
        let vol = mesh_signed_volume(&mesh);
        assert!(
            (vol - 4_800_000_000.0).abs() < 1e5,
            "expected positive volume 4.8e9 mm^3, got {}",
            vol
        );
    }

    #[test]
    fn arc165_sloped_toposolid_with_interior_peak_and_hole_is_watertight_with_exact_volume() {
        let outer = vec![[0.0, 0.0], [10000.0, 0.0], [10000.0, 8000.0], [0.0, 8000.0]];
        let hole = vec![[2000.0, 2000.0], [4000.0, 2000.0], [4000.0, 4000.0], [2000.0, 4000.0]];
        let pts = vec![
            [0.0, 0.0, 0.0],
            [10000.0, 0.0, 0.0],
            [10000.0, 8000.0, 0.0],
            [0.0, 8000.0, 0.0],
            [7000.0, 4000.0, 500.0],
        ];
        let mesh = extruded_toposolid_prism_with_holes(&outer, &[hole], &pts, &[], 0.0, 200.0)
            .expect("sloped toposolid with hole");
        assert!(mesh_is_closed(&mesh), "holed sloped toposolid must be watertight");
        let bb = bbox_of(&mesh);
        assert!((bb[2] - (-200.0)).abs() < 1e-3);
        assert!((bb[5] - 500.0).abs() < 1e-3);
        // Area = 80m^2 - 4m^2 = 76m^2; thickness = 200mm -> 15.2e9 mm^3
        let vol = mesh_signed_volume(&mesh);
        assert!(
            (vol - 15_200_000_000.0).abs() < 1e5,
            "expected 15.2e9 mm^3, got {}",
            vol
        );
    }
}
