//! Pure-Rust closed-mesh 3D boolean subtraction (BSP CSG + T-junction resolution).
//!
//! Used by `v03.rs` and `bimmux-bimcraft` to subtract arbitrary void forms (`box_extrusion`,
//! `polygon_extrusion`, `blend`, `fallback_mesh`) from solid forms of any kind while preserving
//! watertight closed shells and exact volumes.

use crate::bpv1::orient_closed_shells_outward;
use crate::primitives::RawMesh;
use std::cmp::Ordering;
use std::collections::HashMap;

const PLANE_EPS: f64 = 1e-5;
const WELD_EPS: f64 = 1e-3;
const AREA_EPS_SQ: f64 = 1e-10;
const MAX_BSP_DEPTH: usize = 64;

#[derive(Clone, Copy, Debug)]
struct Plane {
    n: [f64; 3],
    w: f64,
}

#[derive(Clone, Debug)]
struct Poly {
    verts: Vec<[f64; 3]>,
    plane: Plane,
}

#[derive(Default)]
struct BspNode {
    plane: Option<Plane>,
    front: Option<Box<BspNode>>,
    back: Option<Box<BspNode>>,
}

#[inline]
fn sub3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn add3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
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

#[inline]
fn cmp_pt3(a: [f64; 3], b: [f64; 3]) -> Ordering {
    a[0].total_cmp(&b[0])
        .then_with(|| a[1].total_cmp(&b[1]))
        .then_with(|| a[2].total_cmp(&b[2]))
}

fn plane_from_tri(a: [f64; 3], b: [f64; 3], c: [f64; 3]) -> Option<Plane> {
    let cr = cross3(sub3(b, a), sub3(c, a));
    let len_sq = dot3(cr, cr);
    if !len_sq.is_finite() || len_sq <= AREA_EPS_SQ {
        return None;
    }
    let inv = 1.0 / len_sq.sqrt();
    let n = [cr[0] * inv, cr[1] * inv, cr[2] * inv];
    Some(Plane { n, w: dot3(n, a) })
}

fn poly_area_sq(verts: &[[f64; 3]]) -> f64 {
    if verts.len() < 3 {
        return 0.0;
    }
    let o = verts[0];
    let mut acc = [0.0; 3];
    for i in 1..(verts.len() - 1) {
        let cr = cross3(sub3(verts[i], o), sub3(verts[i + 1], o));
        acc[0] += cr[0];
        acc[1] += cr[1];
        acc[2] += cr[2];
    }
    0.25 * dot3(acc, acc)
}

fn clean_poly_verts(mut verts: Vec<[f64; 3]>) -> Vec<[f64; 3]> {
    let mut out: Vec<[f64; 3]> = Vec::with_capacity(verts.len());
    for v in verts.drain(..) {
        if out.last().is_some_and(|&prev| dist_sq3(prev, v) < 1e-12) {
            continue;
        }
        out.push(v);
    }
    while out.len() >= 2 && dist_sq3(out[0], *out.last().unwrap()) < 1e-12 {
        out.pop();
    }
    out
}

impl Poly {
    fn flipped(mut self) -> Self {
        self.verts.reverse();
        self.plane.n = [-self.plane.n[0], -self.plane.n[1], -self.plane.n[2]];
        self.plane.w = -self.plane.w;
        self
    }
}

const COPLANAR: u8 = 0;
const FRONT: u8 = 1;
const BACK: u8 = 2;
const SPANNING: u8 = 3;

impl Plane {
    #[inline]
    fn classify_point(&self, p: [f64; 3]) -> u8 {
        let t = dot3(self.n, p) - self.w;
        if t < -PLANE_EPS {
            BACK
        } else if t > PLANE_EPS {
            FRONT
        } else {
            COPLANAR
        }
    }

    #[inline]
    fn intersect_segment_symmetric(&self, a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
        let (p0, p1) = if cmp_pt3(a, b) == Ordering::Less {
            (a, b)
        } else {
            (b, a)
        };
        let d0 = dot3(self.n, p0) - self.w;
        let d1 = dot3(self.n, p1) - self.w;
        let denom = d0 - d1;
        let frac = if denom.abs() > 1e-18 {
            (d0 / denom).clamp(0.0, 1.0)
        } else {
            0.5
        };
        [
            p0[0] + (p1[0] - p0[0]) * frac,
            p0[1] + (p1[1] - p0[1]) * frac,
            p0[2] + (p1[2] - p0[2]) * frac,
        ]
    }

    fn split_polygon(
        &self,
        poly: Poly,
        coplanar_front_to_front: Option<bool>,
        coplanar_back_to_front: Option<bool>,
        front: &mut Vec<Poly>,
        back: &mut Vec<Poly>,
    ) {
        let mut poly_type = 0u8;
        let mut types: Vec<u8> = Vec::with_capacity(poly.verts.len());
        for &v in &poly.verts {
            let t = self.classify_point(v);
            poly_type |= t;
            types.push(t);
        }

        match poly_type {
            COPLANAR => {
                let target = if dot3(self.n, poly.plane.n) > 0.0 {
                    coplanar_front_to_front
                } else {
                    coplanar_back_to_front
                };
                match target {
                    Some(true) => front.push(poly),
                    Some(false) => back.push(poly),
                    None => {}
                }
            }
            FRONT => front.push(poly),
            BACK => back.push(poly),
            _ => {
                let n = poly.verts.len();
                let mut f_verts: Vec<[f64; 3]> = Vec::with_capacity(n + 1);
                let mut b_verts: Vec<[f64; 3]> = Vec::with_capacity(n + 1);
                for i in 0..n {
                    let j = (i + 1) % n;
                    let ti = types[i];
                    let tj = types[j];
                    let vi = poly.verts[i];
                    let vj = poly.verts[j];
                    if ti != BACK {
                        f_verts.push(vi);
                    }
                    if ti != FRONT {
                        b_verts.push(vi);
                    }
                    if (ti | tj) == SPANNING {
                        let hit = self.intersect_segment_symmetric(vi, vj);
                        f_verts.push(hit);
                        b_verts.push(hit);
                    }
                }
                let f_clean = clean_poly_verts(f_verts);
                if f_clean.len() >= 3 && poly_area_sq(&f_clean) > AREA_EPS_SQ {
                    front.push(Poly {
                        verts: f_clean,
                        plane: poly.plane,
                    });
                }
                let b_clean = clean_poly_verts(b_verts);
                if b_clean.len() >= 3 && poly_area_sq(&b_clean) > AREA_EPS_SQ {
                    back.push(Poly {
                        verts: b_clean,
                        plane: poly.plane,
                    });
                }
            }
        }
    }
}

fn choose_split_plane(polys: &[Poly]) -> Plane {
    let n = polys.len();
    if n <= 4 {
        return polys[0].plane;
    }
    // Sample up to 12 candidate planes to balance the tree and minimize splits.
    let stride = (n / 12).max(1);
    let mut best_plane = polys[0].plane;
    let mut best_score = usize::MAX;
    let eval_stride = (n / 64).max(1);

    for idx in (0..n).step_by(stride).take(12) {
        let cand = polys[idx].plane;
        let mut f_cnt = 0usize;
        let mut b_cnt = 0usize;
        let mut splits = 0usize;
        for p in polys.iter().step_by(eval_stride) {
            let mut pt = 0u8;
            for &v in &p.verts {
                pt |= cand.classify_point(v);
                if pt == SPANNING {
                    break;
                }
            }
            match pt {
                FRONT => f_cnt += 1,
                BACK => b_cnt += 1,
                SPANNING => splits += 1,
                _ => {}
            }
        }
        let imbalance = f_cnt.abs_diff(b_cnt);
        let score = splits * 3 + imbalance;
        if score < best_score {
            best_score = score;
            best_plane = cand;
            if score == 0 {
                break;
            }
        }
    }
    best_plane
}

impl BspNode {
    fn build(polys: Vec<Poly>, depth: usize) -> Option<Box<Self>> {
        if polys.is_empty() {
            return None;
        }
        let plane = choose_split_plane(&polys);
        if depth >= MAX_BSP_DEPTH {
            return Some(Box::new(Self {
                plane: Some(plane),
                front: None,
                back: None,
            }));
        }
        let mut front = Vec::new();
        let mut back = Vec::new();
        for p in polys {
            plane.split_polygon(p, None, None, &mut front, &mut back);
        }
        Some(Box::new(Self {
            plane: Some(plane),
            front: Self::build(front, depth + 1),
            back: Self::build(back, depth + 1),
        }))
    }

    /// Keep parts of `polys` that lie OUTSIDE the solid represented by `self`.
    /// Coplanar-same-normal faces go to `back` (cut away where covered by `self`);
    /// coplanar-opposite-normal faces go to `front` (kept where externally touching `self`).
    fn clip_outside(&self, polys: Vec<Poly>) -> Vec<Poly> {
        let Some(plane) = self.plane else {
            return polys;
        };
        if polys.is_empty() {
            return Vec::new();
        }
        let mut front = Vec::new();
        let mut back = Vec::new();
        for p in polys {
            plane.split_polygon(p, Some(false), Some(true), &mut front, &mut back);
        }
        let mut kept = if let Some(ref f_node) = self.front {
            f_node.clip_outside(front)
        } else {
            front
        };
        if let Some(ref b_node) = self.back {
            kept.extend(b_node.clip_outside(back));
        }
        kept
    }

    /// Keep parts of `polys` that lie STRICTLY INSIDE the solid represented by `self`.
    /// Coplanar faces of either orientation go to `front` (not strictly inside `self`).
    fn clip_inside(&self, polys: Vec<Poly>) -> Vec<Poly> {
        let Some(plane) = self.plane else {
            return Vec::new();
        };
        if polys.is_empty() {
            return Vec::new();
        }
        let mut front = Vec::new();
        let mut back = Vec::new();
        for p in polys {
            plane.split_polygon(p, Some(true), Some(true), &mut front, &mut back);
        }
        let mut kept = if let Some(ref f_node) = self.front {
            f_node.clip_inside(front)
        } else {
            Vec::new()
        };
        if let Some(ref b_node) = self.back {
            kept.extend(b_node.clip_inside(back));
        } else {
            kept.extend(back);
        }
        kept
    }
}

fn mesh_aabb(mesh: &RawMesh) -> Option<([f64; 3], [f64; 3])> {
    let mut mn = [f64::INFINITY; 3];
    let mut mx = [f64::NEG_INFINITY; 3];
    let mut any = false;
    for &[a, b, c] in &mesh.1 {
        for idx in [a, b, c] {
            if let Some(&v) = mesh.0.get(idx as usize) {
                if v[0].is_finite() && v[1].is_finite() && v[2].is_finite() {
                    any = true;
                    for k in 0..3 {
                        mn[k] = mn[k].min(v[k]);
                        mx[k] = mx[k].max(v[k]);
                    }
                }
            }
        }
    }
    any.then_some((mn, mx))
}

fn mesh_to_local_polys(mesh: &RawMesh, origin: [f64; 3]) -> Vec<Poly> {
    let mut oriented = mesh.clone();
    orient_closed_shells_outward(&mut oriented);
    let (verts, tris) = oriented;
    let mut out = Vec::with_capacity(tris.len());
    for [i0, i1, i2] in tris {
        let (Some(&a), Some(&b), Some(&c)) = (
            verts.get(i0 as usize),
            verts.get(i1 as usize),
            verts.get(i2 as usize),
        ) else {
            continue;
        };
        let la = sub3(a, origin);
        let lb = sub3(b, origin);
        let lc = sub3(c, origin);
        if let Some(plane) = plane_from_tri(la, lb, lc) {
            out.push(Poly {
                verts: vec![la, lb, lc],
                plane,
            });
        }
    }
    out
}

/// Spatial-hash vertex welder (tolerance `WELD_EPS` mm) that checks all 27 neighboring cells
/// so vertices near cell boundaries still weld cleanly.
struct VertexWelder {
    verts: Vec<[f64; 3]>,
    grid: HashMap<(i64, i64, i64), Vec<u32>>,
    inv_cell: f64,
    eps_sq: f64,
}

impl VertexWelder {
    fn new(eps: f64) -> Self {
        Self {
            verts: Vec::new(),
            grid: HashMap::new(),
            inv_cell: 1.0 / eps,
            eps_sq: eps * eps,
        }
    }

    fn cell(&self, p: [f64; 3]) -> (i64, i64, i64) {
        (
            (p[0] * self.inv_cell).floor() as i64,
            (p[1] * self.inv_cell).floor() as i64,
            (p[2] * self.inv_cell).floor() as i64,
        )
    }

    fn insert(&mut self, p: [f64; 3]) -> u32 {
        let (cx, cy, cz) = self.cell(p);
        for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    if let Some(bucket) = self.grid.get(&(cx + dx, cy + dy, cz + dz)) {
                        for &idx in bucket {
                            if dist_sq3(self.verts[idx as usize], p) <= self.eps_sq {
                                return idx;
                            }
                        }
                    }
                }
            }
        }
        let idx = self.verts.len() as u32;
        self.verts.push(p);
        self.grid.entry((cx, cy, cz)).or_default().push(idx);
        idx
    }
}

/// Convert BSP polygons into a closed, T-junction-free `RawMesh` translated back by `+origin`.
fn polys_to_watertight_mesh(polys: Vec<Poly>, origin: [f64; 3]) -> Option<RawMesh> {
    if polys.is_empty() {
        return None;
    }

    let mut welder = VertexWelder::new(WELD_EPS);
    let mut indexed_polys: Vec<(Vec<u32>, Plane)> = Vec::with_capacity(polys.len());

    for poly in polys {
        let mut ring: Vec<u32> = Vec::with_capacity(poly.verts.len());
        for v in poly.verts {
            let idx = welder.insert(v);
            if ring.last() != Some(&idx) {
                ring.push(idx);
            }
        }
        while ring.len() >= 2 && ring.first() == ring.last() {
            ring.pop();
        }
        if ring.len() >= 3 {
            indexed_polys.push((ring, poly.plane));
        }
    }

    if indexed_polys.is_empty() {
        return None;
    }

    let mut verts = welder.verts;
    let n_boundary_verts = verts.len();

    // Resolve T-junctions: split any polygon edge that passes through another boundary vertex.
    let tj_eps_sq = (WELD_EPS * 2.0) * (WELD_EPS * 2.0);
    let tj_margin = WELD_EPS * 2.0;

    // Coarse spatial grid over boundary vertices to accelerate T-junction queries on larger meshes.
    let use_grid = n_boundary_verts > 128;
    let grid_cell = if use_grid {
        let mut mn = [f64::INFINITY; 3];
        let mut mx = [f64::NEG_INFINITY; 3];
        for v in &verts {
            for k in 0..3 {
                mn[k] = mn[k].min(v[k]);
                mx[k] = mx[k].max(v[k]);
            }
        }
        let span = (mx[0] - mn[0]).max(mx[1] - mn[1]).max(mx[2] - mn[2]);
        (span / 16.0).max(5.0)
    } else {
        1.0
    };
    let inv_grid = 1.0 / grid_cell;
    let mut v_grid: HashMap<(i64, i64, i64), Vec<u32>> = HashMap::new();
    if use_grid {
        for (vi, v) in verts.iter().enumerate() {
            let key = (
                (v[0] * inv_grid).floor() as i64,
                (v[1] * inv_grid).floor() as i64,
                (v[2] * inv_grid).floor() as i64,
            );
            v_grid.entry(key).or_default().push(vi as u32);
        }
    }

    let mut tris: Vec<[u32; 3]> = Vec::with_capacity(indexed_polys.len() * 2);

    for (ring, plane) in indexed_polys {
        let m = ring.len();
        let mut subdivided: Vec<u32> = Vec::with_capacity(m + 2);
        let mut had_split = false;

        for i in 0..m {
            let u = ring[i];
            let v = ring[(i + 1) % m];
            subdivided.push(u);
            if u == v {
                continue;
            }
            let pu = verts[u as usize];
            let pv = verts[v as usize];
            let d = sub3(pv, pu);
            let len_sq = dot3(d, d);
            if len_sq < tj_eps_sq {
                continue;
            }

            let emin = [
                pu[0].min(pv[0]) - tj_margin,
                pu[1].min(pv[1]) - tj_margin,
                pu[2].min(pv[2]) - tj_margin,
            ];
            let emax = [
                pu[0].max(pv[0]) + tj_margin,
                pu[1].max(pv[1]) + tj_margin,
                pu[2].max(pv[2]) + tj_margin,
            ];

            let mut splits: Vec<(f64, u32)> = Vec::new();
            let mut test_vert = |w: u32| {
                if w == u || w == v {
                    return;
                }
                let pw = verts[w as usize];
                if pw[0] < emin[0]
                    || pw[0] > emax[0]
                    || pw[1] < emin[1]
                    || pw[1] > emax[1]
                    || pw[2] < emin[2]
                    || pw[2] > emax[2]
                {
                    return;
                }
                if dist_sq3(pw, pu) <= tj_eps_sq || dist_sq3(pw, pv) <= tj_eps_sq {
                    return;
                }
                let t = dot3(sub3(pw, pu), d) / len_sq;
                if t <= 1e-6 || t >= 1.0 - 1e-6 {
                    return;
                }
                let proj = [pu[0] + d[0] * t, pu[1] + d[1] * t, pu[2] + d[2] * t];
                if dist_sq3(pw, proj) <= tj_eps_sq {
                    splits.push((t, w));
                }
            };

            if use_grid {
                let c0 = [
                    (emin[0] * inv_grid).floor() as i64,
                    (emin[1] * inv_grid).floor() as i64,
                    (emin[2] * inv_grid).floor() as i64,
                ];
                let c1 = [
                    (emax[0] * inv_grid).floor() as i64,
                    (emax[1] * inv_grid).floor() as i64,
                    (emax[2] * inv_grid).floor() as i64,
                ];
                // Fall back to linear scan if an edge spans too many grid cells.
                let cell_count = (c1[0] - c0[0] + 1)
                    .saturating_mul(c1[1] - c0[1] + 1)
                    .saturating_mul(c1[2] - c0[2] + 1);
                if cell_count <= 256 {
                    for gx in c0[0]..=c1[0] {
                        for gy in c0[1]..=c1[1] {
                            for gz in c0[2]..=c1[2] {
                                if let Some(bucket) = v_grid.get(&(gx, gy, gz)) {
                                    for &w in bucket {
                                        test_vert(w);
                                    }
                                }
                            }
                        }
                    }
                } else {
                    for w in 0..(n_boundary_verts as u32) {
                        test_vert(w);
                    }
                }
            } else {
                for w in 0..(n_boundary_verts as u32) {
                    test_vert(w);
                }
            }

            if !splits.is_empty() {
                had_split = true;
                splits.sort_by(|a, b| a.0.total_cmp(&b.0));
                for (_, w) in splits {
                    if subdivided.last() != Some(&w) {
                        subdivided.push(w);
                    }
                }
            }
        }

        // Remove any duplicate consecutive indices
        let mut clean_ring: Vec<u32> = Vec::with_capacity(subdivided.len());
        for idx in subdivided {
            if clean_ring.last() != Some(&idx) {
                clean_ring.push(idx);
            }
        }
        while clean_ring.len() >= 2 && clean_ring.first() == clean_ring.last() {
            clean_ring.pop();
        }
        let k = clean_ring.len();
        if k < 3 {
            continue;
        }

        if k == 3 {
            let (a, b, c) = (clean_ring[0], clean_ring[1], clean_ring[2]);
            let cr = cross3(
                sub3(verts[b as usize], verts[a as usize]),
                sub3(verts[c as usize], verts[a as usize]),
            );
            if dot3(cr, plane.n) > 1e-7 {
                tris.push([a, b, c]);
            }
            continue;
        }

        // If no T-junction splits occurred and fanning from vertex 0 produces strictly positive
        // oriented triangles, fan directly without introducing an interior centroid vertex.
        let mut simple_fan_ok = !had_split;
        if simple_fan_ok {
            let v0 = verts[clean_ring[0] as usize];
            for i in 1..(k - 1) {
                let va = verts[clean_ring[i] as usize];
                let vb = verts[clean_ring[i + 1] as usize];
                let cr = cross3(sub3(va, v0), sub3(vb, v0));
                if dot3(cr, plane.n) <= 1e-6 {
                    simple_fan_ok = false;
                    break;
                }
            }
        }

        if simple_fan_ok {
            let v0 = clean_ring[0];
            for i in 1..(k - 1) {
                tris.push([v0, clean_ring[i], clean_ring[i + 1]]);
            }
        } else {
            // Compute strict interior centroid from strictly convex corners of the polygon,
            // then fan from centroid to every boundary edge so every subdivided collinear edge
            // produces a non-degenerate triangle with balanced interior half-edges.
            let mut sum = [0.0; 3];
            let mut corner_cnt = 0usize;
            for i in 0..k {
                let vp = verts[clean_ring[(i + k - 1) % k] as usize];
                let vc = verts[clean_ring[i] as usize];
                let vn = verts[clean_ring[(i + 1) % k] as usize];
                let cr = cross3(sub3(vc, vp), sub3(vn, vc));
                if dot3(cr, plane.n) > 1e-6 {
                    sum = add3(sum, vc);
                    corner_cnt += 1;
                }
            }
            if corner_cnt < 3 {
                // Degenerate zero-area polygon
                continue;
            }
            let centroid = [
                sum[0] / corner_cnt as f64,
                sum[1] / corner_cnt as f64,
                sum[2] / corner_cnt as f64,
            ];
            let c_idx = verts.len() as u32;
            verts.push(centroid);
            for i in 0..k {
                let a = clean_ring[i];
                let b = clean_ring[(i + 1) % k];
                if a != b {
                    tris.push([c_idx, a, b]);
                }
            }
        }
    }

    if tris.is_empty() {
        return None;
    }

    let world_verts: Vec<[f64; 3]> = verts.into_iter().map(|v| add3(v, origin)).collect();
    Some((world_verts, tris))
}

/// Exact 3D signed volume in mm^3 of a triangle mesh (relative to its first vertex).
pub fn mesh_signed_volume(mesh: &RawMesh) -> f64 {
    let (verts, tris) = mesh;
    let Some(&origin) = verts.first() else {
        return 0.0;
    };
    let mut vol6 = 0.0;
    for &[i0, i1, i2] in tris {
        let (Some(&a), Some(&b), Some(&c)) = (
            verts.get(i0 as usize),
            verts.get(i1 as usize),
            verts.get(i2 as usize),
        ) else {
            continue;
        };
        let sa = sub3(a, origin);
        let sb = sub3(b, origin);
        let sc = sub3(c, origin);
        vol6 += dot3(sa, cross3(sb, sc));
    }
    vol6 / 6.0
}

/// Check whether a mesh forms a closed, consistently oriented manifold (balanced half-edges
/// quantized at 0.05 mm, matching `bimmux-bimcraft --verify`).
pub fn mesh_is_closed(mesh: &RawMesh) -> bool {
    let (verts, tris) = mesh;
    if tris.len() < 4 {
        return false;
    }
    type QuantPt = (i64, i64, i64);
    let quant = |p: [f64; 3]| -> QuantPt {
        (
            (p[0] * 20.0).round() as i64,
            (p[1] * 20.0).round() as i64,
            (p[2] * 20.0).round() as i64,
        )
    };
    let mut half_edges: HashMap<(QuantPt, QuantPt), usize> = HashMap::new();
    let mut valid_tris = 0usize;
    for &[i0, i1, i2] in tris {
        let (Some(&a), Some(&b), Some(&c)) = (
            verts.get(i0 as usize),
            verts.get(i1 as usize),
            verts.get(i2 as usize),
        ) else {
            continue;
        };
        let cr = cross3(sub3(b, a), sub3(c, a));
        if dot3(cr, cr) < 1e-8 {
            continue;
        }
        let (qa, qb, qc) = (quant(a), quant(b), quant(c));
        if qa == qb || qb == qc || qc == qa {
            continue;
        }
        valid_tris += 1;
        for (u, v) in [(qa, qb), (qb, qc), (qc, qa)] {
            *half_edges.entry((u, v)).or_insert(0) += 1;
        }
    }
    valid_tris >= 4
        && !half_edges.is_empty()
        && half_edges
            .iter()
            .all(|(&(u, v), &cnt)| half_edges.get(&(v, u)).copied().unwrap_or(0) == cnt)
        && mesh_signed_volume(mesh).abs() > 1.0
}

/// Subtract `void_mesh` from `solid` (`solid \ void_mesh`).
/// Returns `None` if `void_mesh` completely removes `solid`.
pub fn subtract_mesh(solid: &RawMesh, void_mesh: &RawMesh) -> Option<RawMesh> {
    let (s_min, s_max) = mesh_aabb(solid)?;
    let Some((v_min, v_max)) = mesh_aabb(void_mesh) else {
        return Some(solid.clone());
    };
    // Disjoint AABBs -> fast no-op
    if s_max[0] <= v_min[0] + PLANE_EPS
        || v_max[0] <= s_min[0] + PLANE_EPS
        || s_max[1] <= v_min[1] + PLANE_EPS
        || v_max[1] <= s_min[1] + PLANE_EPS
        || s_max[2] <= v_min[2] + PLANE_EPS
        || v_max[2] <= s_min[2] + PLANE_EPS
    {
        return Some(solid.clone());
    }

    let origin = [
        (s_min[0] + s_max[0]) * 0.5,
        (s_min[1] + s_max[1]) * 0.5,
        (s_min[2] + s_max[2]) * 0.5,
    ];

    let polys_a = mesh_to_local_polys(solid, origin);
    if polys_a.is_empty() {
        return None;
    }
    let polys_b = mesh_to_local_polys(void_mesh, origin);
    if polys_b.is_empty() {
        return Some(solid.clone());
    }

    let bsp_a = BspNode::build(polys_a.clone(), 0)?;
    let bsp_b = BspNode::build(polys_b.clone(), 0)?;

    let mut out_polys = bsp_b.clip_outside(polys_a);
    let inside_b = bsp_a.clip_inside(polys_b);
    out_polys.extend(inside_b.into_iter().map(Poly::flipped));

    let res = polys_to_watertight_mesh(out_polys, origin)?;
    if mesh_signed_volume(&res).abs() <= 1.0 {
        return None;
    }
    Some(res)
}

/// Subtract multiple void meshes sequentially from `solid`.
pub fn subtract_meshes(mut solid: RawMesh, voids: &[&RawMesh]) -> Option<RawMesh> {
    for v in voids {
        solid = subtract_mesh(&solid, v)?;
    }
    Some(solid)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::primitives::{
        axis_box, build_blend_prism_mesh, extruded_polygon_prism_with_holes, SketchCurve2dEval,
    };

    #[test]
    fn subtract_box_through_hole_is_closed_with_exact_volume() {
        let solid = axis_box([0.0, 0.0, 0.0], [1000.0, 1000.0, 500.0]);
        let void_m = axis_box([250.0, 250.0, 0.0], [750.0, 750.0, 500.0]);
        let res = subtract_mesh(&solid, &void_m).expect("result non-empty");
        assert!(mesh_is_closed(&res), "result mesh must be closed");
        let vol = mesh_signed_volume(&res);
        let expected = 1000.0 * 1000.0 * 500.0 - 500.0 * 500.0 * 500.0;
        assert!(
            (vol - expected).abs() / expected < 1e-6,
            "vol={vol} expected={expected}"
        );
    }

    #[test]
    fn subtract_polygon_extrusion_by_blend_void_is_closed_and_exact_volume() {
        // L-shaped polygon extrusion: 1000x1000 minus 400x400 corner = 840_000 mm^2 * 1000 mm = 840_000_000 mm^3
        let outer = vec![
            [0.0, 0.0],
            [1000.0, 0.0],
            [1000.0, 600.0],
            [600.0, 600.0],
            [600.0, 1000.0],
            [0.0, 1000.0],
        ];
        let solid = extruded_polygon_prism_with_holes(&outer, &[], 0.0, 1000.0).unwrap();

        // Tapered frustum blend void strictly inside the lower-left 600x600 leg, from z=100 to z=900:
        // bottom 400x200 (area=80_000), top 200x100 (area=20_000), h=800
        // exact frustum vol = 800/3 * (80_000 + 20_000 + sqrt(80_000*20_000)) = 800/3 * 140_000 = 37_333_333.33 mm^3
        let make_rect = |x0: f64, y0: f64, x1: f64, y1: f64| {
            vec![
                SketchCurve2dEval::Line { start: [x0, y0], end: [x1, y0] },
                SketchCurve2dEval::Line { start: [x1, y0], end: [x1, y1] },
                SketchCurve2dEval::Line { start: [x1, y1], end: [x0, y1] },
                SketchCurve2dEval::Line { start: [x0, y1], end: [x0, y0] },
            ]
        };
        let void_blend = build_blend_prism_mesh(
            &make_rect(100.0, 100.0, 500.0, 300.0),
            &make_rect(200.0, 150.0, 400.0, 250.0),
            "xy",
            100.0,
            900.0,
        )
        .unwrap();

        let solid_vol = mesh_signed_volume(&solid);
        let void_vol = mesh_signed_volume(&void_blend);
        let cut = subtract_mesh(&solid, &void_blend).expect("cut mesh non-empty");
        assert!(mesh_is_closed(&cut), "cut mesh must be closed");
        let cut_vol = mesh_signed_volume(&cut);
        let expected = solid_vol - void_vol;
        assert!(
            (cut_vol - expected).abs() / expected < 1e-4,
            "cut_vol={cut_vol} expected={expected} (solid={solid_vol}, void={void_vol})"
        );
    }

    #[test]
    fn subtract_touching_external_box_leaves_solid_unchanged() {
        let solid = axis_box([0.0, 0.0, 0.0], [500.0, 500.0, 500.0]);
        let touching = axis_box([500.0, 0.0, 0.0], [1000.0, 500.0, 500.0]);
        let res = subtract_mesh(&solid, &touching).unwrap();
        assert!(mesh_is_closed(&res));
        assert!((mesh_signed_volume(&res) - 500.0_f64.powi(3)).abs() < 1.0);
    }

    #[test]
    fn subtract_enclosing_void_returns_none() {
        let solid = axis_box([100.0, 100.0, 100.0], [300.0, 300.0, 300.0]);
        let void_m = axis_box([0.0, 0.0, 0.0], [500.0, 500.0, 500.0]);
        assert!(subtract_mesh(&solid, &void_m).is_none());
    }
}
