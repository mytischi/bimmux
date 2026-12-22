//! ARC-145: Exact geometric half-space section & plan-cut clipper with solid planar caps.
//!
//! Clips closed outward-oriented 3D meshes against an axis-aligned cut plane (`x=<mm>`,
//! `y=<mm>`, or horizontal `z=<mm>` plan cut) and generates exact triangulated planar cap
//! meshes (including interior holes) on the cut plane so cut bodies appear solid rather than
//! hollow while keeping distinct materials distinguishable.

use crate::bpv1::orient_closed_shells_outward;
use crate::primitives::{triangulate_polygon_2d_with_holes, RawMesh};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SectionAxis {
    X,
    Y,
    Z,
}

/// Axis-aligned section or plan cut plane in model millimeters.
///
/// Look direction convention:
/// - `--plan-cut <z_mm>`: `axis = Z`, `look_sign = -1.0` (looks straight down `-Z`, keeps `z <= z_mm`).
/// - `--section y=<y_mm>`: `axis = Y`, `look_sign = +1.0` (looks toward `+Y` / North, keeps `y >= y_mm`, `+X` right, `+Z` up).
/// - `--section y=<y_mm>:-`: `axis = Y`, `look_sign = -1.0` (looks toward `-Y` / South, keeps `y <= y_mm`, `-X` right, `+Z` up).
/// - `--section x=<x_mm>`: `axis = X`, `look_sign = +1.0` (looks toward `+X` / East, keeps `x >= x_mm`, `-Y` right, `+Z` up).
/// - `--section x=<x_mm>:-`: `axis = X`, `look_sign = -1.0` (looks toward `-X` / West, keeps `x <= x_mm`, `+Y` right, `+Z` up).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SectionCutPlane {
    pub axis: SectionAxis,
    pub coord_mm: f64,
    /// `+1.0` looks along `+axis` (keeps `coord >= coord_mm`);
    /// `-1.0` looks along `-axis` (keeps `coord <= coord_mm`).
    pub look_sign: f64,
}

impl SectionCutPlane {
    pub fn plan_cut(z_mm: f64) -> Self {
        Self {
            axis: SectionAxis::Z,
            coord_mm: z_mm,
            look_sign: -1.0,
        }
    }

    /// Parse `--section` value: `x=<mm>`, `y=<mm>`, optionally suffixed with `:+` or `:-`
    /// to choose the look direction (defaults to `+` = looking toward `+X` or `+Y`).
    pub fn parse_section_spec(raw: &str) -> Result<Self, String> {
        let s = raw.trim();
        let (axis_part, rest) = s
            .split_once('=')
            .ok_or_else(|| format!("Invalid --section {:?}; expected 'x=<mm>' or 'y=<mm>' (optional ':+' or ':-' look direction).", raw))?;
        let axis = match axis_part.trim().to_ascii_lowercase().as_str() {
            "x" => SectionAxis::X,
            "y" => SectionAxis::Y,
            other => {
                return Err(format!(
                    "Invalid --section axis {:?}; expected 'x' or 'y' (use --plan-cut <mm> for horizontal Z cuts).",
                    other
                ));
            }
        };
        let (num_str, look_sign) = if let Some(stripped) = rest.trim().strip_suffix(":-") {
            (stripped.trim(), -1.0)
        } else if let Some(stripped) = rest.trim().strip_suffix(":+") {
            (stripped.trim(), 1.0)
        } else {
            (rest.trim(), 1.0)
        };
        let coord_mm: f64 = num_str.parse().map_err(|_| {
            format!(
                "Invalid --section coordinate {:?}; expected a number in millimeters (e.g. x=3000 or y=1500:-).",
                raw
            )
        })?;
        if !coord_mm.is_finite() {
            return Err(format!("Invalid --section coordinate {:?}; must be finite.", raw));
        }
        Ok(Self {
            axis,
            coord_mm,
            look_sign,
        })
    }

    /// Outward unit normal of the cut cap pointing toward the camera (opposite the look direction).
    pub fn cap_normal(&self) -> [f64; 3] {
        let n = -self.look_sign.signum();
        match self.axis {
            SectionAxis::X => [n, 0.0, 0.0],
            SectionAxis::Y => [0.0, n, 0.0],
            SectionAxis::Z => [0.0, 0.0, n],
        }
    }

    /// Unit vector pointing from camera into the scene (behind the cut plane).
    pub fn look_dir(&self) -> [f64; 3] {
        let s = self.look_sign.signum();
        match self.axis {
            SectionAxis::X => [s, 0.0, 0.0],
            SectionAxis::Y => [0.0, s, 0.0],
            SectionAxis::Z => [0.0, 0.0, s],
        }
    }

    pub fn look_direction_label(&self) -> &'static str {
        match (self.axis, self.look_sign >= 0.0) {
            (SectionAxis::X, true) => "+X",
            (SectionAxis::X, false) => "-X",
            (SectionAxis::Y, true) => "+Y",
            (SectionAxis::Y, false) => "-Y",
            (SectionAxis::Z, true) => "+Z",
            (SectionAxis::Z, false) => "-Z",
        }
    }

    pub fn view_preset(&self) -> &'static str {
        match (self.axis, self.look_sign >= 0.0) {
            (SectionAxis::X, true) => "left",
            (SectionAxis::X, false) => "right",
            (SectionAxis::Y, true) => "front",
            (SectionAxis::Y, false) => "back",
            (SectionAxis::Z, true) => "bottom",
            (SectionAxis::Z, false) => "top",
        }
    }

    /// Signed distance toward the discarded (camera) side in mm.
    /// Points with `signed_distance_mm(p) <= 0` are KEPT (behind or on the cut plane).
    #[inline]
    pub fn signed_distance_mm(&self, p: [f64; 3]) -> f64 {
        let coord = match self.axis {
            SectionAxis::X => p[0],
            SectionAxis::Y => p[1],
            SectionAxis::Z => p[2],
        };
        // If look_sign > 0, keep coord >= coord_mm -> discarded side is coord < coord_mm -> sd = coord_mm - coord.
        // If look_sign < 0, keep coord <= coord_mm -> discarded side is coord > coord_mm -> sd = coord - coord_mm.
        if self.look_sign >= 0.0 {
            self.coord_mm - coord
        } else {
            coord - self.coord_mm
        }
    }

    /// Orthonormal 2D basis `(u_axis, v_axis)` on the cut plane such that `u × v == cap_normal`,
    /// plus a point on the plane.
    fn plane_frame(&self) -> ([f64; 3], [f64; 3], [f64; 3]) {
        match (self.axis, self.look_sign >= 0.0) {
            // Plan cut looking -Z (cap_normal = +Z): u = +X, v = +Y -> u x v = +Z
            (SectionAxis::Z, false) => ([0.0, 0.0, self.coord_mm], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
            // Plan cut looking +Z (cap_normal = -Z): u = +X, v = -Y -> u x v = -Z
            (SectionAxis::Z, true) => ([0.0, 0.0, self.coord_mm], [1.0, 0.0, 0.0], [0.0, -1.0, 0.0]),
            // Section Y looking +Y (cap_normal = -Y): u = +X, v = +Z -> u x v = -Y
            (SectionAxis::Y, true) => ([0.0, self.coord_mm, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
            // Section Y looking -Y (cap_normal = +Y): u = -X, v = +Z -> u x v = +Y
            (SectionAxis::Y, false) => ([0.0, self.coord_mm, 0.0], [-1.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
            // Section X looking +X (cap_normal = -X): u = -Y, v = +Z -> u x v = -X
            (SectionAxis::X, true) => ([self.coord_mm, 0.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, 1.0]),
            // Section X looking -X (cap_normal = +X): u = +Y, v = +Z -> u x v = +X
            (SectionAxis::X, false) => ([self.coord_mm, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]),
        }
    }

    /// Screen right and up unit vectors matching the camera looking along `look_dir`.
    pub fn camera_basis(&self) -> ([f64; 3], [f64; 3]) {
        let (_, u, v) = self.plane_frame();
        (u, v)
    }

    fn project_2d(&self, p: [f64; 3]) -> [f64; 2] {
        let (orig, u, v) = self.plane_frame();
        let d = [p[0] - orig[0], p[1] - orig[1], p[2] - orig[2]];
        [
            d[0] * u[0] + d[1] * u[1] + d[2] * u[2],
            d[0] * v[0] + d[1] * v[1] + d[2] * v[2],
        ]
    }

    fn unproject_2d(&self, uv: [f64; 2], plane_coord_mm: f64) -> [f64; 3] {
        let (_, u, v) = self.plane_frame();
        let orig = match self.axis {
            SectionAxis::X => [plane_coord_mm, 0.0, 0.0],
            SectionAxis::Y => [0.0, plane_coord_mm, 0.0],
            SectionAxis::Z => [0.0, 0.0, plane_coord_mm],
        };
        [
            orig[0] + uv[0] * u[0] + uv[1] * v[0],
            orig[1] + uv[0] * u[1] + uv[1] * v[1],
            orig[2] + uv[0] * u[2] + uv[1] * v[2],
        ]
    }
}

/// Distinct solid-fill cut-cap color derived from the element's material RGBA.
/// Keeps material hue unmistakable while visually separating cut faces from uncut elevation surfaces.
pub fn section_cap_rgba(rgba: [f32; 4]) -> [f32; 4] {
    let scale = 0.72f32;
    [
        (rgba[0] * scale).clamp(0.06, 0.96),
        (rgba[1] * scale).clamp(0.06, 0.96),
        (rgba[2] * scale).clamp(0.06, 0.96),
        if rgba[3] < 0.75 { 0.88 } else { 1.0 },
    ]
}

#[derive(Debug, Clone)]
pub struct ClippedMeshResult {
    pub body: Option<RawMesh>,
    pub cap: Option<RawMesh>,
}

fn signed_area_2d(ring: &[[f64; 2]]) -> f64 {
    let n = ring.len();
    if n < 3 {
        return 0.0;
    }
    let o = ring[0];
    let mut sum = 0.0;
    for i in 0..n {
        let a = ring[i];
        let b = ring[(i + 1) % n];
        sum += (a[0] - o[0]) * (b[1] - o[1]) - (b[0] - o[0]) * (a[1] - o[1]);
    }
    0.5 * sum
}

fn point_in_poly_2d(pt: [f64; 2], ring: &[[f64; 2]]) -> bool {
    let n = ring.len();
    if n < 3 {
        return false;
    }
    let mut inside = false;
    for i in 0..n {
        let a = ring[i];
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

/// Chain directed 2D cut segments into closed polygon loops, handling multi-component and
/// figure-8 vertices cleanly.
fn chain_cut_segments_2d(segments: &[([f64; 2], [f64; 2])]) -> Vec<Vec<[f64; 2]>> {
    if segments.is_empty() {
        return Vec::new();
    }
    // Weld endpoints at 0.01 mm
    let quant = |p: [f64; 2]| -> (i64, i64) {
        ((p[0] * 100.0).round() as i64, (p[1] * 100.0).round() as i64)
    };
    let mut pt_map: HashMap<(i64, i64), usize> = HashMap::new();
    let mut pts: Vec<[f64; 2]> = Vec::new();
    let mut get_id = |p: [f64; 2]| -> usize {
        let k = quant(p);
        if let Some(&id) = pt_map.get(&k) {
            return id;
        }
        // Check 8-neighborhood for near-coincident boundary welds
        for dx in -1..=1 {
            for dy in -1..=1 {
                if dx == 0 && dy == 0 {
                    continue;
                }
                if let Some(&id) = pt_map.get(&(k.0 + dx, k.1 + dy)) {
                    let existing = pts[id];
                    if (existing[0] - p[0]).hypot(existing[1] - p[1]) <= 0.02 {
                        return id;
                    }
                }
            }
        }
        let id = pts.len();
        pts.push(p);
        pt_map.insert(k, id);
        id
    };

    // Cancel exact opposite coincident half-edges (can arise when two closed prisms touch along a seam)
    let mut edge_counts: HashMap<(usize, usize), usize> = HashMap::new();
    for &(a, b) in segments {
        let ia = get_id(a);
        let ib = get_id(b);
        if ia == ib {
            continue;
        }
        if let Some(rev) = edge_counts.get_mut(&(ib, ia)) {
            if *rev > 0 {
                *rev -= 1;
                if *rev == 0 {
                    edge_counts.remove(&(ib, ia));
                }
                continue;
            }
        }
        *edge_counts.entry((ia, ib)).or_insert(0) += 1;
    }

    let mut edges: Vec<(usize, usize)> = Vec::new();
    let mut adj: HashMap<usize, Vec<usize>> = HashMap::new();
    for ((u, v), cnt) in edge_counts {
        for _ in 0..cnt {
            let eidx = edges.len();
            edges.push((u, v));
            adj.entry(u).or_default().push(eidx);
        }
    }

    let mut used = vec![false; edges.len()];
    let mut loops: Vec<Vec<[f64; 2]>> = Vec::new();

    for start_e in 0..edges.len() {
        if used[start_e] {
            continue;
        }
        used[start_e] = true;
        let (start_v, mut curr_v) = edges[start_e];
        let mut prev_v = start_v;
        let mut ring_ids = vec![start_v, curr_v];

        let max_steps = edges.len() + 2;
        for _ in 0..max_steps {
            if curr_v == start_v {
                break;
            }
            let Some(cands) = adj.get(&curr_v) else {
                break;
            };
            let avail: Vec<usize> = cands.iter().copied().filter(|&ei| !used[ei]).collect();
            if avail.is_empty() {
                break;
            }
            let next_e = if avail.len() == 1 {
                avail[0]
            } else {
                // Pick the outgoing edge that turns most gently / keeps minimal-area loop consistent
                let pa = pts[prev_v];
                let pb = pts[curr_v];
                let in_ang = (pb[1] - pa[1]).atan2(pb[0] - pa[0]);
                *avail
                    .iter()
                    .min_by(|&&e1, &&e2| {
                        let p1 = pts[edges[e1].1];
                        let p2 = pts[edges[e2].1];
                        let a1 = ((p1[1] - pb[1]).atan2(p1[0] - pb[0]) - in_ang)
                            .rem_euclid(std::f64::consts::TAU);
                        let a2 = ((p2[1] - pb[1]).atan2(p2[0] - pb[0]) - in_ang)
                            .rem_euclid(std::f64::consts::TAU);
                        a1.total_cmp(&a2)
                    })
                    .unwrap()
            };
            used[next_e] = true;
            prev_v = curr_v;
            curr_v = edges[next_e].1;
            ring_ids.push(curr_v);
        }

        if ring_ids.len() >= 4 && ring_ids.first() == ring_ids.last() {
            ring_ids.pop();
            let ring_pts: Vec<[f64; 2]> = ring_ids.into_iter().map(|id| pts[id]).collect();
            if signed_area_2d(&ring_pts).abs() > 1e-2 {
                loops.push(ring_pts);
            }
        }
    }

    loops
}

fn build_cap_mesh_from_segments(
    segments: &[([f64; 2], [f64; 2])],
    plane: SectionCutPlane,
    eff_coord_mm: f64,
) -> Option<RawMesh> {
    let loops = chain_cut_segments_2d(segments);
    if loops.is_empty() {
        return None;
    }

    let mut outers: Vec<(Vec<[f64; 2]>, f64)> = Vec::new();
    let mut holes: Vec<Vec<[f64; 2]>> = Vec::new();
    for lp in loops {
        let area = signed_area_2d(&lp);
        if area > 1e-2 {
            outers.push((lp, area));
        } else if area < -1e-2 {
            holes.push(lp);
        }
    }
    if outers.is_empty() {
        return None;
    }

    let mut holes_by_outer: Vec<Vec<Vec<[f64; 2]>>> = vec![Vec::new(); outers.len()];
    for hole in holes {
        let probe = hole[0];
        let mut best_outer: Option<(usize, f64)> = None;
        for (oi, (outer, area)) in outers.iter().enumerate() {
            if point_in_poly_2d(probe, outer)
                && best_outer.is_none_or(|(_, best_a)| *area < best_a)
            {
                best_outer = Some((oi, *area));
            }
        }
        if let Some((oi, _)) = best_outer {
            holes_by_outer[oi].push(hole);
        }
    }

    let mut verts: Vec<[f64; 3]> = Vec::new();
    let mut tris: Vec<[u32; 3]> = Vec::new();

    for ((outer, _), hlist) in outers.into_iter().zip(holes_by_outer.into_iter()) {
        if let Some((pts_2d, tris_2d)) = triangulate_polygon_2d_with_holes(&outer, &hlist) {
            let base = verts.len() as u32;
            for uv in pts_2d {
                verts.push(plane.unproject_2d(uv, eff_coord_mm));
            }
            for [a, b, c] in tris_2d {
                tris.push([base + a, base + b, base + c]);
            }
        }
    }

    if verts.len() >= 3 && !tris.is_empty() {
        Some((verts, tris))
    } else {
        None
    }
}

/// Clip a closed 3D mesh against `plane`, keeping the half-space behind `plane` (`sd <= 0`)
/// and generating a solid triangulated cap mesh on `plane` for all sliced shells.
pub fn clip_and_cap_mesh(mesh: &RawMesh, plane: SectionCutPlane) -> ClippedMeshResult {
    if mesh.0.len() < 3 || mesh.1.is_empty() {
        return ClippedMeshResult {
            body: None,
            cap: None,
        };
    }

    // Offset cut coordinate by 0.001 mm into the kept side so faces strictly sitting in front of
    // the cut plane (touching it at 0) are cleanly discarded without leaving coplanar phantom sheets.
    let eff_coord = plane.coord_mm + plane.look_sign.signum() * 1e-3;
    let eff_plane = SectionCutPlane {
        coord_mm: eff_coord,
        ..plane
    };

    // Fast AABB classification before cloning / orienting
    let mut min_sd = f64::INFINITY;
    let mut max_sd = f64::NEG_INFINITY;
    for v in &mesh.0 {
        let sd = eff_plane.signed_distance_mm(*v);
        min_sd = min_sd.min(sd);
        max_sd = max_sd.max(sd);
    }
    if min_sd > 0.0 {
        // Completely in front of cut plane -> discard
        return ClippedMeshResult {
            body: None,
            cap: None,
        };
    }
    if max_sd <= 0.0 {
        // Completely behind cut plane -> keep intact, no cap needed
        return ClippedMeshResult {
            body: Some(mesh.clone()),
            cap: None,
        };
    }

    let mut oriented = mesh.clone();
    orient_closed_shells_outward(&mut oriented);
    let (in_verts, in_tris) = oriented;

    // Symbolic perturbation: ensure no vertex has sd == 0.0
    let sds: Vec<f64> = in_verts
        .iter()
        .map(|&v| {
            let d = eff_plane.signed_distance_mm(v);
            if d.abs() < 1e-7 {
                -1e-7
            } else {
                d
            }
        })
        .collect();

    let mut out_verts: Vec<[f64; 3]> = Vec::with_capacity(in_verts.len());
    let mut out_tris: Vec<[u32; 3]> = Vec::with_capacity(in_tris.len());
    let mut vert_remap: Vec<u32> = vec![u32::MAX; in_verts.len()];
    let mut cut_segments_2d: Vec<([f64; 2], [f64; 2])> = Vec::new();

    let mut get_kept_vert = |idx: u32, out_verts: &mut Vec<[f64; 3]>| -> u32 {
        let mapped = vert_remap[idx as usize];
        if mapped != u32::MAX {
            return mapped;
        }
        let new_id = out_verts.len() as u32;
        out_verts.push(in_verts[idx as usize]);
        vert_remap[idx as usize] = new_id;
        new_id
    };

    let lerp_plane = |ia: u32, ib: u32| -> [f64; 3] {
        let pa = in_verts[ia as usize];
        let pb = in_verts[ib as usize];
        let da = sds[ia as usize];
        let db = sds[ib as usize];
        let t = (da / (da - db)).clamp(0.0, 1.0);
        [
            pa[0] + (pb[0] - pa[0]) * t,
            pa[1] + (pb[1] - pa[1]) * t,
            pa[2] + (pb[2] - pa[2]) * t,
        ]
    };

    for [i0, i1, i2] in in_tris {
        if i0 as usize >= in_verts.len()
            || i1 as usize >= in_verts.len()
            || i2 as usize >= in_verts.len()
        {
            continue;
        }
        let k0 = sds[i0 as usize] < 0.0;
        let k1 = sds[i1 as usize] < 0.0;
        let k2 = sds[i2 as usize] < 0.0;
        let kept_cnt = (k0 as u8) + (k1 as u8) + (k2 as u8);
        match kept_cnt {
            0 => continue,
            3 => {
                let a = get_kept_vert(i0, &mut out_verts);
                let b = get_kept_vert(i1, &mut out_verts);
                let c = get_kept_vert(i2, &mut out_verts);
                out_tris.push([a, b, c]);
            }
            1 => {
                // Rotate so `a` is the single kept vertex
                let (ia, ib, ic) = if k0 {
                    (i0, i1, i2)
                } else if k1 {
                    (i1, i2, i0)
                } else {
                    (i2, i0, i1)
                };
                let p_ab = lerp_plane(ia, ib);
                let p_ca = lerp_plane(ic, ia);
                let va = get_kept_vert(ia, &mut out_verts);
                let vab = out_verts.len() as u32;
                out_verts.push(p_ab);
                let vca = out_verts.len() as u32;
                out_verts.push(p_ca);
                out_tris.push([va, vab, vca]);
                cut_segments_2d.push((eff_plane.project_2d(p_ca), eff_plane.project_2d(p_ab)));
            }
            2 => {
                // Rotate so `a, b` are kept and `c` is clipped
                let (ia, ib, ic) = if !k2 {
                    (i0, i1, i2)
                } else if !k0 {
                    (i1, i2, i0)
                } else {
                    (i2, i0, i1)
                };
                let p_bc = lerp_plane(ib, ic);
                let p_ca = lerp_plane(ic, ia);
                let va = get_kept_vert(ia, &mut out_verts);
                let vb = get_kept_vert(ib, &mut out_verts);
                let vbc = out_verts.len() as u32;
                out_verts.push(p_bc);
                let vca = out_verts.len() as u32;
                out_verts.push(p_ca);
                out_tris.push([va, vb, vbc]);
                out_tris.push([va, vbc, vca]);
                cut_segments_2d.push((eff_plane.project_2d(p_ca), eff_plane.project_2d(p_bc)));
            }
            _ => unreachable!(),
        }
    }

    let body = if out_verts.len() >= 3 && !out_tris.is_empty() {
        Some((out_verts, out_tris))
    } else {
        None
    };
    let cap = build_cap_mesh_from_segments(&cut_segments_2d, eff_plane, eff_coord);

    ClippedMeshResult { body, cap }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::csg::mesh_signed_volume;
    use crate::primitives::{axis_box, extruded_polygon_prism_with_holes};

    fn cap_area_and_normal_dot(cap: &RawMesh, expected_n: [f64; 3]) -> (f64, bool) {
        let mut area = 0.0;
        let mut all_aligned = true;
        for &[a, b, c] in &cap.1 {
            let pa = cap.0[a as usize];
            let pb = cap.0[b as usize];
            let pc = cap.0[c as usize];
            let ab = [pb[0] - pa[0], pb[1] - pa[1], pb[2] - pa[2]];
            let ac = [pc[0] - pa[0], pc[1] - pa[1], pc[2] - pa[2]];
            let cr = [
                ab[1] * ac[2] - ab[2] * ac[1],
                ab[2] * ac[0] - ab[0] * ac[2],
                ab[0] * ac[1] - ab[1] * ac[0],
            ];
            let len = (cr[0] * cr[0] + cr[1] * cr[1] + cr[2] * cr[2]).sqrt();
            if len > 1e-9 {
                let d = (cr[0] * expected_n[0] + cr[1] * expected_n[1] + cr[2] * expected_n[2]) / len;
                if d < 0.99 {
                    all_aligned = false;
                }
                area += 0.5 * len;
            }
        }
        (area, all_aligned)
    }

    #[test]
    fn arc145_clip_and_cap_box_along_x_y_z_produces_closed_half_and_exact_cap() {
        let bx = axis_box([0.0, 0.0, 0.0], [2000.0, 1000.0, 3000.0]);
        for (plane, exp_area, exp_vol) in [
            (SectionCutPlane::parse_section_spec("x=800").unwrap(), 1000.0 * 3000.0, 1200.0 * 1000.0 * 3000.0),
            (SectionCutPlane::parse_section_spec("y=400").unwrap(), 2000.0 * 3000.0, 2000.0 * 600.0 * 3000.0),
            (SectionCutPlane::plan_cut(1500.0), 2000.0 * 1000.0, 2000.0 * 1000.0 * 1500.0),
        ] {
            let res = clip_and_cap_mesh(&bx, plane);
            let body = res.body.expect("clipped body");
            let cap = res.cap.expect("solid cap");
            let (area, aligned) = cap_area_and_normal_dot(&cap, plane.cap_normal());
            assert!(aligned, "cap normal must face camera for {:?}", plane);
            assert!((area - exp_area).abs() / exp_area < 1e-4, "area={area} exp={exp_area}");

            // Merging body + cap must enclose the exact clipped volume (divergence theorem)
            let mut merged_v = body.0.clone();
            let base = merged_v.len() as u32;
            merged_v.extend(cap.0.iter().copied());
            let mut merged_t = body.1.clone();
            merged_t.extend(cap.1.iter().map(|&[a, b, c]| [base + a, base + b, base + c]));
            let merged = (merged_v, merged_t);
            let vol = mesh_signed_volume(&merged);
            assert!((vol - exp_vol).abs() / exp_vol < 1e-4, "vol={vol} exp={exp_vol}");
        }
    }

    #[test]
    fn arc145_plan_cut_preserves_interior_hole_in_cap() {
        let outer = vec![[0.0, 0.0], [2000.0, 0.0], [2000.0, 2000.0], [0.0, 2000.0]];
        let hole = vec![[600.0, 600.0], [1400.0, 600.0], [1400.0, 1400.0], [600.0, 1400.0]];
        let shaft = extruded_polygon_prism_with_holes(&outer, &[hole], 0.0, 3000.0).unwrap();
        let plane = SectionCutPlane::plan_cut(1200.0);
        let res = clip_and_cap_mesh(&shaft, plane);
        let cap = res.cap.expect("hollow cap");
        let (area, aligned) = cap_area_and_normal_dot(&cap, plane.cap_normal());
        assert!(aligned);
        let exp = 2000.0 * 2000.0 - 800.0 * 800.0;
        assert!((area - exp).abs() / exp < 1e-4, "cap area={area} exp={exp}");
    }

    #[test]
    fn arc145_parse_section_spec_supports_directions_and_rejects_invalid() {
        let sx = SectionCutPlane::parse_section_spec("x=3000").unwrap();
        assert_eq!(sx.axis, SectionAxis::X);
        assert_eq!(sx.coord_mm, 3000.0);
        assert_eq!(sx.look_direction_label(), "+X");

        let sy_neg = SectionCutPlane::parse_section_spec("y=1500:-").unwrap();
        assert_eq!(sy_neg.axis, SectionAxis::Y);
        assert_eq!(sy_neg.coord_mm, 1500.0);
        assert_eq!(sy_neg.look_direction_label(), "-Y");

        assert!(SectionCutPlane::parse_section_spec("z=1200").is_err());
        assert!(SectionCutPlane::parse_section_spec("bad").is_err());
    }
}
