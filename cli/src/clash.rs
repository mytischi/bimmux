//! Multithreaded 3D BIM clash detection engine powered by `parry3d-f64` + `rstar` + `rayon`.
//!
//! Supports:
//! - Offline Scene/BIM IR v0.1 files (single model or `--set-a` vs `--set-b`, including IFC/OBJ/GLB via `bimpipe-import`)
//! - Live Revit host + linked models (`RevitLinkInstance`) via read-only `pull_clash_geometry` cache
//! - Hard clashes (triangle-triangle pierce + full-volume 3-ray containment), Clearance (soft) clashes, and Duplicates
//! - YAML clash matrix rules, automatic `JoinGeometry` / `HostId` exclusion, and 3D spatial clustering

use crate::errors::{CliError, EXIT_INTERNAL};
use parry3d_f64::math::{Pose, Vector};
use parry3d_f64::query::{self, PointQuery, Ray, RayCast};
use parry3d_f64::shape::TriMesh;
use rayon::prelude::*;
use rstar::{RTree, RTreeObject, AABB};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

#[derive(Debug, Clone)]
pub struct ClashBody {
    pub id: String,
    pub sync_key: String,
    pub element_id: Option<i64>,
    pub unique_id: String,
    pub ifc_guid: String,
    pub name: String,
    pub kind: String,
    pub category: String,
    pub level: String,
    pub source_set: String,
    pub link_name: String,
    pub host_id: Option<String>,
    pub host_sync_key: Option<String>,
    pub joined_ids: HashSet<String>,
    pub mesh: TriMesh,
    pub aabb_min: [f64; 3],
    pub aabb_max: [f64; 3],
    pub centroid: [f64; 3],
    pub axis_endpoints: Option<([f64; 3], [f64; 3])>,
    pub thickness_mm: f64,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct SetFilter {
    #[serde(default)]
    pub kinds: Vec<String>,
    #[serde(default)]
    pub categories: Vec<String>,
    #[serde(default)]
    pub levels: Vec<String>,
    #[serde(default)]
    pub sources: Vec<String>,
    #[serde(default)]
    pub links: Vec<String>,
    #[serde(default)]
    pub name_contains: Vec<String>,
}

impl SetFilter {
    pub fn matches(&self, b: &ClashBody) -> bool {
        if !self.kinds.is_empty() && !matches_any_ci(&self.kinds, &b.kind) {
            // Allow matching via category if both kinds and categories are supplied in a rule
            if self.categories.is_empty() || !matches_any_ci(&self.categories, &b.category) {
                return false;
            }
        } else if !self.categories.is_empty()
            && self.kinds.is_empty()
            && !matches_any_ci(&self.categories, &b.category)
        {
            return false;
        }
        if !self.levels.is_empty() && !matches_any_ci(&self.levels, &b.level) {
            return false;
        }
        if !self.sources.is_empty() && !matches_any_ci(&self.sources, &b.source_set) {
            return false;
        }
        if !self.links.is_empty() && !matches_any_ci(&self.links, &b.link_name) {
            return false;
        }
        if !self.name_contains.is_empty() {
            let nl = b.name.to_lowercase();
            let skl = b.sync_key.to_lowercase();
            if !self
                .name_contains
                .iter()
                .any(|sub| nl.contains(&sub.to_lowercase()) || skl.contains(&sub.to_lowercase()))
            {
                return false;
            }
        }
        true
    }
}

fn matches_any_ci(allowed: &[String], val: &str) -> bool {
    let v = val.trim();
    allowed.iter().any(|a| {
        let a_t = a.trim();
        a_t == "*" || a_t.eq_ignore_ascii_case(v)
    })
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ClashRule {
    pub name: String,
    #[serde(default = "default_mode")]
    pub mode: String, // "hard", "clearance", "duplicate", "all"
    #[serde(default = "default_tol")]
    pub tolerance_mm: f64,
    #[serde(default)]
    pub clearance_mm: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub severity: Option<String>,
    #[serde(default)]
    pub set_a: SetFilter,
    #[serde(default)]
    pub set_b: SetFilter,
}

fn default_mode() -> String {
    "hard".to_string()
}

fn default_tol() -> f64 {
    5.0
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ClashMatrixConfig {
    #[serde(default = "default_cluster_radius")]
    pub cluster_radius_mm: f64,
    #[serde(default = "default_true")]
    pub ignore_joined: bool,
    #[serde(default = "default_true")]
    pub ignore_hosted: bool,
    #[serde(default = "default_true")]
    pub ignore_construction_joints: bool,
    #[serde(default)]
    pub rules: Vec<ClashRule>,
}

fn default_cluster_radius() -> f64 {
    1500.0
}

fn default_true() -> bool {
    true
}

impl Default for ClashMatrixConfig {
    fn default() -> Self {
        Self {
            cluster_radius_mm: 1500.0,
            ignore_joined: true,
            ignore_hosted: true,
            ignore_construction_joints: true,
            rules: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClashElementRef {
    pub id: String,
    pub sync_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub element_id: Option<i64>,
    pub unique_id: String,
    pub ifc_guid: String,
    pub name: String,
    pub kind: String,
    pub category: String,
    pub level: String,
    pub source_set: String,
    pub link_name: String,
}

impl ClashElementRef {
    fn from_body(b: &ClashBody) -> Self {
        Self {
            id: b.id.clone(),
            sync_key: b.sync_key.clone(),
            element_id: b.element_id,
            unique_id: b.unique_id.clone(),
            ifc_guid: b.ifc_guid.clone(),
            name: b.name.clone(),
            kind: b.kind.clone(),
            category: b.category.clone(),
            level: b.level.clone(),
            source_set: b.source_set.clone(),
            link_name: b.link_name.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClashFinding {
    pub id: String,
    pub cluster_id: String,
    pub rule: String,
    pub clash_type: String, // "hard", "containment", "clearance", "duplicate"
    pub severity: String,   // "critical", "major", "minor"
    pub penetration_mm: f64,
    pub clearance_mm: Option<f64>,
    pub required_clearance_mm: Option<f64>,
    pub location_mm: [f64; 3],
    pub bbox_min_mm: [f64; 3],
    pub bbox_max_mm: [f64; 3],
    pub element_a: ClashElementRef,
    pub element_b: ClashElementRef,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot_path: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ClashCluster {
    pub cluster_id: String,
    pub count: usize,
    pub worst_severity: String,
    pub level: String,
    pub center_mm: [f64; 3],
    pub bbox_min_mm: [f64; 3],
    pub bbox_max_mm: [f64; 3],
    pub clash_ids: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot_path: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ClashSummary {
    pub bodies_checked: usize,
    pub broad_phase_pairs: usize,
    pub total_clashes: usize,
    pub clusters: usize,
    pub excluded_joints: usize,
    pub by_type: HashMap<String, usize>,
    pub by_rule: HashMap<String, usize>,
    pub by_severity: HashMap<String, usize>,
    pub engine: String,
    pub elapsed_ms: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ClashReport {
    pub ok: bool,
    pub units: String,
    pub summary: ClashSummary,
    pub clusters: Vec<ClashCluster>,
    pub clashes: Vec<ClashFinding>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IncrementalClashReport {
    pub ok: bool,
    pub status: String, // "ok" | "warn" | "error"
    pub checked_new: usize,
    pub base_bodies: usize,
    pub errors: Vec<ClashFinding>,
    pub warnings: Vec<ClashFinding>,
    pub excluded_joints: usize,
    pub elapsed_ms: f64,
}

// ---------------------------------------------------------------------------
// R*-Tree Spatial Index Entry
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct IndexedBody {
    index: usize,
    envelope: AABB<[f64; 3]>,
}

impl RTreeObject for IndexedBody {
    type Envelope = AABB<[f64; 3]>;
    fn envelope(&self) -> Self::Envelope {
        self.envelope
    }
}

// ---------------------------------------------------------------------------
// Matrix Loading
// ---------------------------------------------------------------------------

pub fn load_matrix_file(path: &Path) -> Result<ClashMatrixConfig, CliError> {
    let raw = fs::read_to_string(path).map_err(|e| {
        CliError::validation(
            "CLASH_MATRIX_READ_ERROR",
            format!("Failed reading clash matrix '{}': {}", path.display(), e),
            "Check that --matrix points to a valid YAML or JSON clash matrix file.",
            None,
        )
    })?;
    if path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.eq_ignore_ascii_case("json"))
        .unwrap_or(false)
    {
        serde_json::from_str(&raw).map_err(|e| {
            CliError::validation(
                "CLASH_MATRIX_PARSE_ERROR",
                format!("Invalid clash matrix JSON: {}", e),
                "See schema/examples/clash-matrix.example.yaml for valid schema.",
                None,
            )
        })
    } else {
        serde_yaml_ng::from_str(&raw).map_err(|e| {
            CliError::validation(
                "CLASH_MATRIX_PARSE_ERROR",
                format!("Invalid clash matrix YAML: {}", e),
                "See schema/examples/clash-matrix.example.yaml for valid schema.",
                None,
            )
        })
    }
}

// ---------------------------------------------------------------------------
// Geometry Builders: Scene/BIM IR v0.1 -> Closed f64 TriMesh (mm)
// ---------------------------------------------------------------------------

fn round2(v: f64) -> f64 {
    let r = (v * 100.0).round() / 100.0;
    if r == 0.0 {
        0.0
    } else {
        r
    }
}

type RawMesh = (Vec<[f64; 3]>, Vec<[u32; 3]>);

struct BuiltMesh {
    mesh: TriMesh,
    min: [f64; 3],
    max: [f64; 3],
    centroid: [f64; 3],
}

fn build_trimesh(verts: Vec<[f64; 3]>, indices: Vec<[u32; 3]>) -> Option<BuiltMesh> {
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

fn box_prism_along_segment(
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
        [0, 2, 1], [0, 3, 2],
        [4, 5, 6], [4, 6, 7],
        [0, 1, 5], [0, 5, 4],
        [2, 3, 7], [2, 7, 6],
        [1, 2, 6], [1, 6, 5],
        [3, 0, 4], [3, 4, 7],
    ];
    Some((verts, idx))
}

fn axis_box(min: [f64; 3], max: [f64; 3]) -> (Vec<[f64; 3]>, Vec<[u32; 3]>) {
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
        [0, 2, 1], [0, 3, 2],
        [4, 5, 6], [4, 6, 7],
        [0, 1, 5], [0, 5, 4],
        [2, 3, 7], [2, 7, 6],
        [1, 2, 6], [1, 6, 5],
        [3, 0, 4], [3, 4, 7],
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
        // Convex corner: target lies inside CCW sector from w (next-curr) to u (prev-curr)
        w_cross_d >= -1e-9 && d_cross_u >= -1e-9
    } else if w_cross_u < -1e-12 {
        // Reflex corner: target lies outside the exterior wedge
        w_cross_d >= -1e-9 || d_cross_u >= -1e-9
    } else {
        // Straight (180 deg) or slit (360 deg)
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

    // 1. Cast +X ray from M against all strictly upward edges (interior lies to -X of upward edge)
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

    // 2. If ray hit a vertex directly, bridge straight to it
    if let Some(exact_pos) = best_exact_pos {
        return Some(select_cone_occurrence(pts, poly, poly[exact_pos], exact_pos, m));
    }

    // 3. Otherwise pick edge endpoint P with max X (tie-break closer in Y)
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

    // 4. Check reflex (or collinear) vertices of `poly` inside triangle (M, I, P);
    //    choose the one minimizing angle from +X ray (tie-break closest to M).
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
        // Ignore coincident bridge endpoints cleanly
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

/// Deterministic 2D ear-clipping triangulation of a CCW simple (or bridge-merged) polygon
/// indexed into `pts`. Includes degeneracy guards so it never infinite-loops on imperfect polygons.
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

        // Pass 1: strict ear test (convex > 1e-9, no other vertex inside or on triangle)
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

        // Pass 2: relaxed ear test (strict interior containment only, smaller cross tolerance)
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

        // Pass 3: degeneracy guard — drop smallest near-collinear vertex, or clip smallest positive ear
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

/// Build a closed, outward-oriented 3D extruded prism from an arbitrary (possibly concave)
/// 2D outer polygon and zero or more 2D opening (hole) rings.
fn extruded_polygon_prism_with_holes(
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

    // Clean, orient CW, and validate each opening ring; retain its rightmost vertex index (max X, tie max Y)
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

    // Sort holes by rightmost vertex (max X, tie-break max Y) descending
    valid_holes.sort_by(|a, b| {
        b.2[0]
            .partial_cmp(&a.2[0])
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.2[1].partial_cmp(&a.2[1]).unwrap_or(std::cmp::Ordering::Equal))
    });

    // Store original-coord 2D vertices (`all_pts`) and origin-shifted coords (`work_pts`) for high numerical precision
    let origin = outer[0];
    let mut all_pts: Vec<[f64; 2]> = Vec::with_capacity(
        outer.len() + valid_holes.iter().map(|(h, _, _)| h.len()).sum::<usize>(),
    );
    let mut work_pts: Vec<[f64; 2]> = Vec::with_capacity(all_pts.capacity());
    for &p in &outer {
        all_pts.push(p);
        work_pts.push([p[0] - origin[0], p[1] - origin[1]]);
    }

    // Track original ring ranges `(start, len)` for clean manifold outer + inner side walls
    let outer_len = outer.len();
    let mut hole_ranges: Vec<(usize, usize)> = Vec::with_capacity(valid_holes.len());
    let mut poly: Vec<usize> = (0..outer_len).collect();

    // Merge each hole into `poly` via two-way bridge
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
            // Roll back unmerged hole vertices so AABB stays exact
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

    // Top (+Z normal) and bottom (-Z normal) faces
    for [a, b, c] in tris_2d {
        idx.push([a, c, b]); // bottom (reversed winding -> -Z)
        idx.push([nu + a, nu + b, nu + c]); // top (CCW -> +Z)
    }

    // Outer perimeter side walls (CCW outer ring -> outward normal away from solid)
    for i in 0..outer_len {
        let a = i as u32;
        let b = ((i + 1) % outer_len) as u32;
        idx.push([a, b, nu + b]);
        idx.push([a, nu + b, nu + a]);
    }

    // Inner opening side walls (CW hole ring -> outward normal pointing into the opening)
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
const SECTION_DIM_BOUNDS: (f64, f64) = (100.0, 2500.0);

/// Real-world element thicknesses & cross-section sizes in millimeters keyed by lowercase
/// `type_name` (and optionally `"family:type"`).
#[derive(Debug, Clone, Default)]
pub struct DimensionHints {
    pub wall_thickness_mm: HashMap<String, f64>,
    pub slab_thickness_mm: HashMap<String, f64>,
    pub section_dims_mm: HashMap<String, (f64, f64)>,
}

impl DimensionHints {
    fn lookup_wall_thickness(&self, family: &str, type_name: &str) -> Option<f64> {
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

    fn lookup_slab_thickness(&self, family: &str, type_name: &str) -> Option<f64> {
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

    fn lookup_section_dims(&self, family: &str, type_name: &str) -> Option<(f64, f64)> {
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

fn parse_single_dim_from_name(name: &str, min_mm: f64, max_mm: f64) -> Option<f64> {
    let chars: Vec<char> = name.chars().collect();
    let len = chars.len();

    // Pass 1: explicit "mm" / "мм" unit suffix (highest confidence)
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

    // Pass 2: standalone delimited number (rejects material/fire codes like B25, D500, EI120, M300)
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

    // Tier 1: WxD pattern (e.g. "400x600", "300x300mm", "400 x 600 mm", "400×600", "400х600")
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

    // Tier 2: single dimension -> square/circular cross-section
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

/// Extract wall/slab/column/beam dimension hints from a `bimpipe pull --catalog` JSON value
/// (or a custom `{ "wall_types": [...], "floor_types": [...], "family_symbols": [...] }` object).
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

fn resolve_wall_thickness_mm(el: &Value, scale: f64, hints: Option<&DimensionHints>) -> f64 {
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
    200.0
}

fn resolve_slab_thickness_mm(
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
    if kind == "toposolid" { 600.0 } else { 250.0 }
}

fn resolve_column_dims_mm(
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

    match (explicit_w, explicit_d, fallback) {
        (Some(w), None, Some((_, d))) => (w, d),
        (Some(w), None, None) => (w, w),
        (None, Some(d), Some((w, _))) => (w, d),
        (None, Some(d), None) => (d, d),
        (None, None, Some(pair)) => pair,
        _ => (400.0, 400.0),
    }
}

fn resolve_beam_dims_mm(el: &Value, scale: f64, hints: Option<&DimensionHints>) -> (f64, f64) {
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

    let (fw, fd) = fallback.unwrap_or((250.0, 350.0));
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
        out.push([center[0] + radius * ang.cos(), center[1] + radius * ang.sin()]);
    }
}

fn extract_curve_loop_xy(segs: &[Value], scale: f64) -> (Vec<[f64; 2]>, Option<f64>) {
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
                        tessellate_arc_2d([s[0], s[1]], [m[0], m[1]], [e[0], e[1]], 8, &mut pts_xy);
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

fn parse_pt3(v: &Value, scale: f64) -> Option<[f64; 3]> {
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

fn parse_curve_endpoints(c: &Value, scale: f64) -> Option<([f64; 3], [f64; 3])> {
    let ct = c.get("type").and_then(Value::as_str)?;
    match ct {
        "line" | "arc" => Some((parse_pt3(c.get("start")?, scale)?, parse_pt3(c.get("end")?, scale)?)),
        "nurbs" => {
            let cps = c.get("control_points")?.as_array()?;
            if cps.len() < 2 {
                return None;
            }
            Some((parse_pt3(cps.first()?, scale)?, parse_pt3(cps.last()?, scale)?))
        }
        _ => None,
    }
}

fn parse_inline_mesh(m: &Value, scale: f64) -> Option<RawMesh> {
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
        _ => "OST_GenericModel",
    }
}

/// Convert a Scene/BIM IR v0.1 JSON document into `ClashBody` instances in millimeters.
pub fn bodies_from_ir(doc: &Value, source_set: &str) -> Vec<ClashBody> {
    bodies_from_ir_with_hints(doc, source_set, None)
}

/// Convert a Scene/BIM IR v0.1 JSON document into `ClashBody` instances in millimeters,
/// optionally using real element thicknesses/cross-sections from a Revit catalog (`--catalog`).
pub fn bodies_from_ir_with_hints(
    doc: &Value,
    source_set: &str,
    hints: Option<&DimensionHints>,
) -> Vec<ClashBody> {
    let units = doc.get("units").and_then(Value::as_str).unwrap_or("mm");
    let scale = if units.eq_ignore_ascii_case("m") { 1000.0 } else { 1.0 };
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
        let kind = el.get("kind").and_then(Value::as_str).unwrap_or("").to_lowercase();
        if kind == "level" || kind == "grid" || kind == "room" || kind == "area" || kind == "opening" {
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
        let level = el.get("level").and_then(Value::as_str).unwrap_or("").to_string();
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
        let host_sync_key = el.get("host_sync_key").and_then(Value::as_str).map(|s| s.to_string());
        let host_id = host_sync_key.clone();
        let mut axis_endpoints: Option<([f64; 3], [f64; 3])> = None;
        let mut thickness_mm: f64 = 0.0;

        let geom: Option<RawMesh> = match kind.as_str() {
            "wall" => {
                let wall_thick = resolve_wall_thickness_mm(el, scale, hints);
                thickness_mm = wall_thick;
                if let Some(curve) = el.get("curve") {
                    if let Some((mut p0, mut p1)) = parse_curve_endpoints(curve, scale) {
                        let base_off = el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
                        if p0[2].abs() < 1e-3 && p1[2].abs() < 1e-3 {
                            p0[2] = lvl_z;
                            p1[2] = lvl_z;
                        }
                        p0[2] += base_off;
                        p1[2] += base_off;
                        axis_endpoints = Some((p0, p1));
                        let h = el.get("height").and_then(Value::as_f64).map(|v| v * scale).unwrap_or(3000.0);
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
                    let z_top = if !level.is_empty() && level_z.contains_key(&level.to_lowercase()) {
                        lvl_z + off
                    } else {
                        first_z.unwrap_or(0.0) + off
                    };
                    let thick = resolve_slab_thickness_mm(el, &kind, scale, hints);
                    let (z0, z1) = if kind == "roof" { (z_top, z_top + thick) } else { (z_top - thick, z_top) };
                    extruded_polygon_prism_with_holes(&pts_xy, &holes_xy, z0, z1)
                } else {
                    None
                }
            }
            "column" => {
                if let Some(bp) = el.get("base_point").and_then(|p| parse_pt3(p, scale)) {
                    let h = el.get("height").and_then(Value::as_f64).map(|v| v * scale).unwrap_or(3000.0);
                    let z0 = if bp[2].abs() < 1e-3 && level_z.contains_key(&level.to_lowercase()) {
                        lvl_z
                    } else {
                        bp[2]
                    };
                    let (col_w, col_d) = resolve_column_dims_mm(el, scale, hints);
                    thickness_mm = col_w.max(col_d);
                    let hw = col_w * 0.5;
                    let hd = col_d * 0.5;
                    let rot_deg = el.get("rotation_deg").and_then(Value::as_f64).unwrap_or(0.0);
                    if rot_deg.abs() > 1e-4 {
                        let (sr, cr) = rot_deg.to_radians().sin_cos();
                        let corners = [[-hw, -hd], [hw, -hd], [hw, hd], [-hw, hd]];
                        let pts_xy: Vec<[f64; 2]> = corners
                            .iter()
                            .map(|&[lx, ly]| [bp[0] + lx * cr - ly * sr, bp[1] + lx * sr + ly * cr])
                            .collect();
                        extruded_polygon_prism_with_holes(&pts_xy, &[], z0, z0 + h)
                    } else {
                        Some(axis_box([bp[0] - hw, bp[1] - hd, z0], [bp[0] + hw, bp[1] + hd, z0 + h]))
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

// ---------------------------------------------------------------------------
// Core parry3d-f64 Narrow-Phase Geometry Math
// ---------------------------------------------------------------------------

/// 3-direction odd-even raycast parity vote to test whether `pt` is strictly inside a closed TriMesh.
fn point_inside_mesh(mesh: &TriMesh, aabb_min: [f64; 3], aabb_max: [f64; 3], pt: Vector) -> bool {
    if pt.x <= aabb_min[0]
        || pt.x >= aabb_max[0]
        || pt.y <= aabb_min[1]
        || pt.y >= aabb_max[1]
        || pt.z <= aabb_min[2]
        || pt.z >= aabb_max[2]
    {
        return false;
    }
    // 3 mutually non-axis-aligned directions to avoid hitting mesh edges/vertices
    let dirs = [
        Vector::new(0.9238795, 0.3125123, 0.2209121).normalize(),
        Vector::new(-0.2718281, 0.9182311, 0.2881234).normalize(),
        Vector::new(0.3141592, -0.2512312, 0.9154321).normalize(),
    ];
    let mut inside_votes = 0;
    for dir in dirs {
        let mut hits = 0usize;
        let mut origin = pt;
        for _ in 0..64 {
            let ray = Ray::new(origin, dir);
            if let Some(toi) = mesh.cast_ray(&Pose::IDENTITY, &ray, 1.0e9, false) {
                hits += 1;
                origin += dir * (toi + 1.0e-3);
            } else {
                break;
            }
        }
        if hits % 2 == 1 {
            inside_votes += 1;
        }
    }
    inside_votes >= 2
}

fn aabb_overlap(a: &ClashBody, b: &ClashBody) -> ([f64; 3], [f64; 3], [f64; 3]) {
    let mn = [
        a.aabb_min[0].max(b.aabb_min[0]),
        a.aabb_min[1].max(b.aabb_min[1]),
        a.aabb_min[2].max(b.aabb_min[2]),
    ];
    let mx = [
        a.aabb_max[0].min(b.aabb_max[0]),
        a.aabb_max[1].min(b.aabb_max[1]),
        a.aabb_max[2].min(b.aabb_max[2]),
    ];
    let dims = [
        (mx[0] - mn[0]).max(0.0),
        (mx[1] - mn[1]).max(0.0),
        (mx[2] - mn[2]).max(0.0),
    ];
    (mn, mx, dims)
}

fn aabb_volume(mn: [f64; 3], mx: [f64; 3]) -> f64 {
    ((mx[0] - mn[0]).max(0.0)) * ((mx[1] - mn[1]).max(0.0)) * ((mx[2] - mn[2]).max(0.0))
}

fn aabb_iou(a: &ClashBody, b: &ClashBody) -> f64 {
    let (mn, mx, _) = aabb_overlap(a, b);
    let inter = aabb_volume(mn, mx);
    if inter <= 0.0 {
        return 0.0;
    }
    let va = aabb_volume(a.aabb_min, a.aabb_max);
    let vb = aabb_volume(b.aabb_min, b.aabb_max);
    let union = (va + vb - inter).max(1e-6);
    inter / union
}

/// Measure real volumetric penetration depth (mm) between two intersecting meshes,
/// rejecting harmless coplanar face touches (depth <= tolerance_mm).
fn measure_penetration_mm(
    a: &ClashBody,
    b: &ClashBody,
    ov_min: [f64; 3],
    ov_max: [f64; 3],
    ov_dims: [f64; 3],
) -> (f64, [f64; 3]) {
    let mut best_depth = 0.0f64;
    let mut best_pt = [
        (ov_min[0] + ov_max[0]) * 0.5,
        (ov_min[1] + ov_max[1]) * 0.5,
        (ov_min[2] + ov_max[2]) * 0.5,
    ];

    // 1. Check parry3d contact penetration (when EPA finds negative distance)
    if let Ok(Some(c)) = query::contact(&Pose::IDENTITY, &a.mesh, &Pose::IDENTITY, &b.mesh, 0.0) {
        if c.dist < 0.0 && (-c.dist) > best_depth {
            best_depth = -c.dist;
            let mid = (c.point1 + c.point2) * 0.5;
            best_pt = [mid.x, mid.y, mid.z];
        }
    }

    // 2. Sample vertices & centroids of A strictly inside B (and vice versa)
    let check_samples = |src: &ClashBody, dst: &ClashBody, best_d: &mut f64, best_p: &mut [f64; 3]| {
        let verts = src.mesh.vertices();
        let stride = (verts.len() / 64).max(1);
        for v in verts.iter().step_by(stride) {
            if point_inside_mesh(&dst.mesh, dst.aabb_min, dst.aabb_max, *v) {
                let d = dst.mesh.distance_to_local_point(*v, false);
                if d > *best_d {
                    *best_d = d;
                    *best_p = [v.x, v.y, v.z];
                }
            }
        }
    };
    check_samples(a, b, &mut best_depth, &mut best_pt);
    check_samples(b, a, &mut best_depth, &mut best_pt);

    // 3. Piercing case (e.g. long beam passing straight through a thin wall:
    //    no vertex of either box is inside the other, yet the intersection volume center
    //    is strictly inside BOTH closed meshes!). Sample a small 3x3x3 grid inside the overlap AABB.
    if best_depth < 1.0 && ov_dims[0] > 1.0 && ov_dims[1] > 1.0 && ov_dims[2] > 1.0 {
        let fracs = [0.25, 0.5, 0.75];
        for &fx in &fracs {
            for &fy in &fracs {
                for &fz in &fracs {
                    let p = Vector::new(
                        ov_min[0] + ov_dims[0] * fx,
                        ov_min[1] + ov_dims[1] * fy,
                        ov_min[2] + ov_dims[2] * fz,
                    );
                    if point_inside_mesh(&a.mesh, a.aabb_min, a.aabb_max, p)
                        && point_inside_mesh(&b.mesh, b.aabb_min, b.aabb_max, p)
                    {
                        let d_est = ov_dims[0].min(ov_dims[1]).min(ov_dims[2]);
                        if d_est > best_depth {
                            best_depth = d_est;
                            best_pt = [p.x, p.y, p.z];
                        }
                    }
                }
            }
        }
    }

    (best_depth, best_pt)
}

fn rule_matches_pair(rule: &ClashRule, a: &ClashBody, b: &ClashBody) -> bool {
    let ab = rule.set_a.matches(a) && rule.set_b.matches(b);
    let ba = rule.set_a.matches(b) && rule.set_b.matches(a);
    ab || ba
}

fn dist_2d(a: [f64; 2], b: [f64; 2]) -> f64 {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    (dx * dx + dy * dy).sqrt()
}

fn closest_point_on_segment_2d(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    let abx = b[0] - a[0];
    let aby = b[1] - a[1];
    let len_sq = abx * abx + aby * aby;
    if len_sq < 1e-9 {
        return a;
    }
    let t = (((p[0] - a[0]) * abx + (p[1] - a[1]) * aby) / len_sq).clamp(0.0, 1.0);
    [a[0] + t * abx, a[1] + t * aby]
}

fn closest_point_on_aabb_2d(p: [f64; 2], mn: [f64; 3], mx: [f64; 3]) -> [f64; 2] {
    [p[0].clamp(mn[0], mx[0]), p[1].clamp(mn[1], mx[1])]
}

fn is_wall_t_junction_one_way(
    stem_p0: [f64; 2],
    stem_p1: [f64; 2],
    cross_q0: [f64; 2],
    cross_q1: [f64; 2],
    cross_thick: f64,
) -> bool {
    let cx = cross_q1[0] - cross_q0[0];
    let cy = cross_q1[1] - cross_q0[1];
    let lc = (cx * cx + cy * cy).sqrt();
    if lc < 1e-3 {
        return false;
    }
    let dc = [cx / lc, cy / lc];
    let nc = [-dc[1], dc[0]];
    let tol = cross_thick.max(100.0) * 0.65 + 25.0;

    for (end_pt, other_pt) in [(stem_p0, stem_p1), (stem_p1, stem_p0)] {
        let vx = end_pt[0] - cross_q0[0];
        let vy = end_pt[1] - cross_q0[1];
        let proj = vx * dc[0] + vy * dc[1];
        let perp_end = vx * nc[0] + vy * nc[1];

        if proj >= -25.0 && proj <= lc + 25.0 && perp_end.abs() <= tol {
            let ox = other_pt[0] - cross_q0[0];
            let oy = other_pt[1] - cross_q0[1];
            let perp_other = ox * nc[0] + oy * nc[1];
            // Stem must extend away from the cross wall on one side (reject X-crossings & straddling stubs)
            if perp_other.abs() > tol {
                return true;
            }
        }
    }
    false
}

fn is_beam_end_bearing(beam: &ClashBody, support: &ClashBody) -> bool {
    let Some((b0, b1)) = beam.axis_endpoints else {
        return false;
    };
    let z_overlaps = beam.aabb_min[2] <= support.aabb_max[2] + 1.0
        && support.aabb_min[2] <= beam.aabb_max[2] + 1.0;
    if !z_overlaps {
        return false;
    }

    let b0_xy = [b0[0], b0[1]];
    let b1_xy = [b1[0], b1[1]];
    let dx = b1_xy[0] - b0_xy[0];
    let dy = b1_xy[1] - b0_xy[1];
    let beam_len = (dx * dx + dy * dy).sqrt();
    if beam_len < 1e-3 {
        return false;
    }
    let dir = [dx / beam_len, dy / beam_len];
    let beam_thick = beam.thickness_mm.max(100.0);

    if support.kind == "column" {
        let support_ref = [support.centroid[0], support.centroid[1]];
        let col_footprint = if support.thickness_mm > 0.0 {
            support.thickness_mm
        } else {
            (support.aabb_max[0] - support.aabb_min[0])
                .max(support.aabb_max[1] - support.aabb_min[1])
        };
        let support_tol = beam_thick.max(col_footprint).max(100.0) * 0.65 + 50.0;
        let d0 = dist_2d(b0_xy, support_ref);
        let d1 = dist_2d(b1_xy, support_ref);
        if d0 > support_tol && d1 > support_tol {
            return false;
        }
        let u = ((support_ref[0] - b0_xy[0]) * dir[0] + (support_ref[1] - b0_xy[1]) * dir[1])
            / beam_len;
        // Reject beams extending through the middle interior across the support
        !(0.25..=0.75).contains(&u)
    } else if support.kind == "wall" {
        let wall_thick = if support.thickness_mm > 0.0 {
            support.thickness_mm
        } else {
            (support.aabb_max[0] - support.aabb_min[0])
                .min(support.aabb_max[1] - support.aabb_min[1])
        };
        let support_tol = beam_thick.max(wall_thick).max(100.0) * 0.65 + 50.0;
        let (c0, c1) = if let Some((w0, w1)) = support.axis_endpoints {
            let w0_xy = [w0[0], w0[1]];
            let w1_xy = [w1[0], w1[1]];
            (
                closest_point_on_segment_2d(b0_xy, w0_xy, w1_xy),
                closest_point_on_segment_2d(b1_xy, w0_xy, w1_xy),
            )
        } else {
            (
                closest_point_on_aabb_2d(b0_xy, support.aabb_min, support.aabb_max),
                closest_point_on_aabb_2d(b1_xy, support.aabb_min, support.aabb_max),
            )
        };
        let d0 = dist_2d(b0_xy, c0);
        let d1 = dist_2d(b1_xy, c1);
        // Exactly one end of the beam bears on the wall; reject beams running embedded along the wall
        let support_ref = if d0 <= support_tol && d1 > support_tol {
            c0
        } else if d1 <= support_tol && d0 > support_tol {
            c1
        } else {
            return false;
        };
        let u = ((support_ref[0] - b0_xy[0]) * dir[0] + (support_ref[1] - b0_xy[1]) * dir[1])
            / beam_len;
        !(0.25..=0.75).contains(&u)
    } else {
        false
    }
}

/// Detect standard architectural/structural construction joints that should not be flagged as clashes:
/// - Hosted inserts (`door`/`window`/`family_instance` hosted on their `host_sync_key` wall)
/// - Wall–Wall L-corners and T-junctions (never parallel/collinear overlaps or X-crossings)
/// - Beam–Column and Beam–Wall end bearings (never midspan piercings)
fn is_construction_joint(a: &ClashBody, b: &ClashBody) -> Option<&'static str> {
    // 1. Host–Insert pair
    if (!b.sync_key.is_empty() && a.host_sync_key.as_deref() == Some(b.sync_key.as_str()))
        || (!a.sync_key.is_empty() && b.host_sync_key.as_deref() == Some(a.sync_key.as_str()))
    {
        return Some("hosted_insert");
    }

    // 2. Wall–Wall L-Corner & T-Junction
    if a.kind == "wall" && b.kind == "wall" {
        if let (Some((p0, p1)), Some((q0, q1))) = (a.axis_endpoints, b.axis_endpoints) {
            let z_overlaps = a.aabb_min[2] < b.aabb_max[2] && b.aabb_min[2] < a.aabb_max[2];
            if z_overlaps {
                let p0_xy = [p0[0], p0[1]];
                let p1_xy = [p1[0], p1[1]];
                let q0_xy = [q0[0], q0[1]];
                let q1_xy = [q1[0], q1[1]];

                let ax = p1_xy[0] - p0_xy[0];
                let ay = p1_xy[1] - p0_xy[1];
                let la = (ax * ax + ay * ay).sqrt();
                let bx = q1_xy[0] - q0_xy[0];
                let by = q1_xy[1] - q0_xy[1];
                let lb = (bx * bx + by * by).sqrt();

                if la >= 1e-3 && lb >= 1e-3 {
                    let da = [ax / la, ay / la];
                    let db = [bx / lb, by / lb];
                    let cos_10_deg = 10.0_f64.to_radians().cos();
                    // Parallel or near-collinear walls within 10° are NEVER a joint (keep parallel/duplicate clashes!)
                    if (da[0] * db[0] + da[1] * db[1]).abs() <= cos_10_deg {
                        let t_max = a.thickness_mm.max(b.thickness_mm).max(100.0);
                        let corner_tol = t_max * 0.75 + 50.0;
                        for pe in [p0_xy, p1_xy] {
                            for qe in [q0_xy, q1_xy] {
                                if dist_2d(pe, qe) <= corner_tol {
                                    return Some("wall_corner_joint");
                                }
                            }
                        }

                        if is_wall_t_junction_one_way(p0_xy, p1_xy, q0_xy, q1_xy, b.thickness_mm)
                            || is_wall_t_junction_one_way(
                                q0_xy,
                                q1_xy,
                                p0_xy,
                                p1_xy,
                                a.thickness_mm,
                            )
                        {
                            return Some("wall_t_junction");
                        }
                    }
                }
            }
        }
    }

    // 3. Beam–Column / Beam–Wall End Bearing
    if a.kind == "beam" && (b.kind == "column" || b.kind == "wall") && is_beam_end_bearing(a, b) {
        return Some("beam_end_bearing");
    }
    if b.kind == "beam" && (a.kind == "column" || a.kind == "wall") && is_beam_end_bearing(b, a) {
        return Some("beam_end_bearing");
    }

    None
}

fn is_hosted_pair(a: &ClashBody, b: &ClashBody) -> bool {
    if let Some(ha) = &a.host_id {
        if ha == &b.id || ha == &b.sync_key || ha == &b.unique_id {
            return true;
        }
    }
    if let Some(hb) = &b.host_id {
        if hb == &a.id || hb == &a.sync_key || hb == &a.unique_id {
            return true;
        }
    }
    false
}

fn classify_severity(clash_type: &str, penetration_mm: f64) -> &'static str {
    match clash_type {
        "duplicate" => "critical",
        "containment" => "critical",
        "hard" => {
            if penetration_mm >= 50.0 {
                "critical"
            } else if penetration_mm >= 15.0 {
                "major"
            } else {
                "minor"
            }
        }
        _ => "minor",
    }
}

fn default_rules(cfg: &ClashMatrixConfig) -> Vec<ClashRule> {
    if cfg.rules.is_empty() {
        vec![ClashRule {
            name: "All Elements".to_string(),
            mode: "all".to_string(),
            tolerance_mm: 5.0,
            clearance_mm: 0.0,
            severity: None,
            set_a: SetFilter::default(),
            set_b: SetFilter::default(),
        }]
    } else {
        cfg.rules.clone()
    }
}

fn evaluate_pair(a: &ClashBody, b: &ClashBody, matching_rule: &ClashRule) -> Option<ClashFinding> {
    let mode = matching_rule.mode.to_lowercase();
    let tol = matching_rule.tolerance_mm.max(0.5);
    let req_clr = matching_rule.clearance_mm.max(0.0);
    let want_dup = mode == "duplicate" || mode == "all";
    let want_hard = mode == "hard" || mode == "all";
    let want_clr = (mode == "clearance" || mode == "all") && req_clr > 0.0;

    let resolve_severity = |default_sev: &str| -> String {
        matching_rule
            .severity
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase)
            .unwrap_or_else(|| default_sev.to_string())
    };

    let (ov_min, ov_max, ov_dims) = aabb_overlap(a, b);
    let min_ov_axis = ov_dims[0].min(ov_dims[1]).min(ov_dims[2]);

    // A. Duplicate check (very high AABB IoU + same kind/category)
    if want_dup && a.kind == b.kind && a.category == b.category {
        let iou = aabb_iou(a, b);
        if iou >= 0.90 {
            let ctr = [
                round2((a.centroid[0] + b.centroid[0]) * 0.5),
                round2((a.centroid[1] + b.centroid[1]) * 0.5),
                round2((a.centroid[2] + b.centroid[2]) * 0.5),
            ];
            let pen = round2(min_ov_axis);
            return Some(ClashFinding {
                id: String::new(),
                cluster_id: String::new(),
                rule: matching_rule.name.clone(),
                clash_type: "duplicate".into(),
                severity: resolve_severity("critical"),
                penetration_mm: pen,
                clearance_mm: Some(0.0),
                required_clearance_mm: None,
                location_mm: ctr,
                bbox_min_mm: [round2(ov_min[0]), round2(ov_min[1]), round2(ov_min[2])],
                bbox_max_mm: [round2(ov_max[0]), round2(ov_max[1]), round2(ov_max[2])],
                element_a: ClashElementRef::from_body(a),
                element_b: ClashElementRef::from_body(b),
                message: format!(
                    "Duplicate {} '{}' overlaps '{}' (AABB IoU={:.0}%).",
                    a.kind,
                    a.name,
                    b.name,
                    iou * 100.0
                ),
                snapshot_path: None,
            });
        }
    }

    // B. Hard Clash (Surface Intersection + Containment)
    if want_hard && min_ov_axis > tol {
        let intersects = query::intersection_test(&Pose::IDENTITY, &a.mesh, &Pose::IDENTITY, &b.mesh)
            .map(|si| si.intersecting)
            .unwrap_or(false);

        if intersects {
            let (pen, pt) = measure_penetration_mm(a, b, ov_min, ov_max, ov_dims);
            if pen > tol {
                let sev = resolve_severity(classify_severity("hard", pen));
                return Some(ClashFinding {
                    id: String::new(),
                    cluster_id: String::new(),
                    rule: matching_rule.name.clone(),
                    clash_type: "hard".into(),
                    severity: sev,
                    penetration_mm: round2(pen),
                    clearance_mm: Some(0.0),
                    required_clearance_mm: None,
                    location_mm: [round2(pt[0]), round2(pt[1]), round2(pt[2])],
                    bbox_min_mm: [round2(ov_min[0]), round2(ov_min[1]), round2(ov_min[2])],
                    bbox_max_mm: [round2(ov_max[0]), round2(ov_max[1]), round2(ov_max[2])],
                    element_a: ClashElementRef::from_body(a),
                    element_b: ClashElementRef::from_body(b),
                    message: format!(
                        "Hard clash ({:.1} mm penetration) between {} '{}' and {} '{}'.",
                        pen, a.kind, a.name, b.kind, b.name
                    ),
                    snapshot_path: None,
                });
            }
        } else {
            // Check full containment (one solid completely inside the other without touching faces).
            // Use AABB enclosure + an actual mesh vertex (never AABB centroid, which can fall inside a hole or concave notch).
            let aabb_contains = |outer: &ClashBody, inner: &ClashBody| -> bool {
                (0..3).all(|k| {
                    inner.aabb_min[k] >= outer.aabb_min[k] - 1e-3
                        && inner.aabb_max[k] <= outer.aabb_max[k] + 1e-3
                })
            };
            let sample_vertex_inside = |inner: &ClashBody, outer: &ClashBody| -> Option<[f64; 3]> {
                if !aabb_contains(outer, inner) {
                    return None;
                }
                let v = *inner.mesh.vertices().first()?;
                if point_inside_mesh(&outer.mesh, outer.aabb_min, outer.aabb_max, v) {
                    Some([v.x, v.y, v.z])
                } else {
                    None
                }
            };
            let a_in_b_pt = sample_vertex_inside(a, b);
            let b_in_a_pt = if a_in_b_pt.is_none() {
                sample_vertex_inside(b, a)
            } else {
                None
            };
            if let Some(pt) = a_in_b_pt.or(b_in_a_pt) {
                let a_in_b = a_in_b_pt.is_some();
                let pen = min_ov_axis;
                return Some(ClashFinding {
                    id: String::new(),
                    cluster_id: String::new(),
                    rule: matching_rule.name.clone(),
                    clash_type: "containment".into(),
                    severity: resolve_severity("critical"),
                    penetration_mm: round2(pen),
                    clearance_mm: Some(0.0),
                    required_clearance_mm: None,
                    location_mm: [round2(pt[0]), round2(pt[1]), round2(pt[2])],
                    bbox_min_mm: [round2(ov_min[0]), round2(ov_min[1]), round2(ov_min[2])],
                    bbox_max_mm: [round2(ov_max[0]), round2(ov_max[1]), round2(ov_max[2])],
                    element_a: ClashElementRef::from_body(a),
                    element_b: ClashElementRef::from_body(b),
                    message: format!(
                        "Full containment clash: '{}' is completely enclosed inside '{}' ({:.1} mm).",
                        if a_in_b { &a.name } else { &b.name },
                        if a_in_b { &b.name } else { &a.name },
                        pen
                    ),
                    snapshot_path: None,
                });
            }
        }
    }

    // C. Clearance / Soft Clash (exact minimum surface distance < req_clr)
    if want_clr {
        if let Ok(sd) = query::distance(&Pose::IDENTITY, &a.mesh, &Pose::IDENTITY, &b.mesh) {
            // Require > 0.5 mm so flush-touching structural supports aren't flagged as clearance violations
            if sd.distance > 0.5 && sd.distance < req_clr {
                let ta = a.mesh.triangle(sd.subshape1);
                let tb = b.mesh.triangle(sd.subshape2);
                let mid = (ta.center() + tb.center()) * 0.5;
                let mn = [
                    a.aabb_min[0].min(b.aabb_min[0]),
                    a.aabb_min[1].min(b.aabb_min[1]),
                    a.aabb_min[2].min(b.aabb_min[2]),
                ];
                let mx = [
                    a.aabb_max[0].max(b.aabb_max[0]),
                    a.aabb_max[1].max(b.aabb_max[1]),
                    a.aabb_max[2].max(b.aabb_max[2]),
                ];
                return Some(ClashFinding {
                    id: String::new(),
                    cluster_id: String::new(),
                    rule: matching_rule.name.clone(),
                    clash_type: "clearance".into(),
                    severity: resolve_severity("minor"),
                    penetration_mm: 0.0,
                    clearance_mm: Some(round2(sd.distance)),
                    required_clearance_mm: Some(round2(req_clr)),
                    location_mm: [round2(mid.x), round2(mid.y), round2(mid.z)],
                    bbox_min_mm: [round2(mn[0]), round2(mn[1]), round2(mn[2])],
                    bbox_max_mm: [round2(mx[0]), round2(mx[1]), round2(mx[2])],
                    element_a: ClashElementRef::from_body(a),
                    element_b: ClashElementRef::from_body(b),
                    message: format!(
                        "Clearance violation ({:.1} mm < {:.1} mm required) between {} '{}' and {} '{}'.",
                        sd.distance, req_clr, a.kind, a.name, b.kind, b.name
                    ),
                    snapshot_path: None,
                });
            }
        }
    }

    None
}

fn check_pair_with_exclusions(
    cfg: &ClashMatrixConfig,
    rules: &[ClashRule],
    a: &ClashBody,
    b: &ClashBody,
    excluded_joints: &AtomicUsize,
) -> Option<ClashFinding> {
    if a.id == b.id {
        return None;
    }
    let matching_rule = rules.iter().find(|r| rule_matches_pair(r, a, b))?;
    if cfg.ignore_joined && (a.joined_ids.contains(&b.id) || b.joined_ids.contains(&a.id)) {
        return None;
    }
    if cfg.ignore_construction_joints && is_construction_joint(a, b).is_some() {
        excluded_joints.fetch_add(1, Ordering::Relaxed);
        return None;
    }
    if cfg.ignore_hosted && is_hosted_pair(a, b) {
        return None;
    }
    evaluate_pair(a, b, matching_rule)
}

fn sort_findings_deterministic(findings: &mut [ClashFinding]) {
    findings.sort_by(|x, y| {
        severity_rank(&y.severity)
            .cmp(&severity_rank(&x.severity))
            .then_with(|| {
                y.penetration_mm
                    .partial_cmp(&x.penetration_mm)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| x.element_a.id.cmp(&y.element_a.id))
            .then_with(|| x.element_b.id.cmp(&y.element_b.id))
    });
}

/// Run the full broad-phase (`rstar`) + parallel narrow-phase (`parry3d-f64` + `rayon`) clash engine.
pub fn run_clash_detection(bodies: &[ClashBody], cfg: &ClashMatrixConfig) -> ClashReport {
    let t0 = Instant::now();
    let rules = default_rules(cfg);

    let max_clearance = rules
        .iter()
        .map(|r| r.clearance_mm.max(0.0))
        .fold(0.0f64, f64::max);

    // 1. Broad-phase R*-tree build
    let entries: Vec<IndexedBody> = bodies
        .iter()
        .enumerate()
        .map(|(i, b)| IndexedBody {
            index: i,
            envelope: AABB::from_corners(b.aabb_min, b.aabb_max),
        })
        .collect();
    let rtree = RTree::bulk_load(entries);

    // 2. Collect unique candidate pairs (i < j) within max_clearance envelope
    let mut candidate_pairs: Vec<(usize, usize)> = Vec::new();
    for (i, bi) in bodies.iter().enumerate() {
        let query_env = AABB::from_corners(
            [
                bi.aabb_min[0] - max_clearance - 1.0,
                bi.aabb_min[1] - max_clearance - 1.0,
                bi.aabb_min[2] - max_clearance - 1.0,
            ],
            [
                bi.aabb_max[0] + max_clearance + 1.0,
                bi.aabb_max[1] + max_clearance + 1.0,
                bi.aabb_max[2] + max_clearance + 1.0,
            ],
        );
        for cand in rtree.locate_in_envelope_intersecting(query_env) {
            if cand.index > i {
                candidate_pairs.push((i, cand.index));
            }
        }
    }
    let broad_phase_pairs = candidate_pairs.len();

    // 3. Multithreaded narrow-phase via Rayon + parry3d-f64
    let excluded_joints_counter = AtomicUsize::new(0);
    let mut findings: Vec<ClashFinding> = candidate_pairs
        .par_iter()
        .filter_map(|&(i, j)| {
            check_pair_with_exclusions(
                cfg,
                &rules,
                &bodies[i],
                &bodies[j],
                &excluded_joints_counter,
            )
        })
        .collect();
    let excluded_joints = excluded_joints_counter.load(Ordering::Relaxed);

    // Deterministic sort (critical first, then largest penetration, then element_a/b id)
    sort_findings_deterministic(&mut findings);
    for (idx, f) in findings.iter_mut().enumerate() {
        f.id = format!("C-{:04}", idx + 1);
    }

    // 4. 3D Spatial Clustering (Union-Find)
    let clusters = cluster_findings(&mut findings, cfg.cluster_radius_mm.max(100.0));

    // 5. Summary metrics
    let mut by_type: HashMap<String, usize> = HashMap::new();
    let mut by_rule: HashMap<String, usize> = HashMap::new();
    let mut by_severity: HashMap<String, usize> = HashMap::new();
    for f in &findings {
        *by_type.entry(f.clash_type.clone()).or_insert(0) += 1;
        *by_rule.entry(f.rule.clone()).or_insert(0) += 1;
        *by_severity.entry(f.severity.clone()).or_insert(0) += 1;
    }

    let elapsed_ms = (t0.elapsed().as_secs_f64() * 1000.0 * 100.0).round() / 100.0;
    ClashReport {
        ok: findings.is_empty(),
        units: "mm".into(),
        summary: ClashSummary {
            bodies_checked: bodies.len(),
            broad_phase_pairs,
            total_clashes: findings.len(),
            clusters: clusters.len(),
            excluded_joints,
            by_type,
            by_rule,
            by_severity,
            engine: "parry3d-f64 + rstar + rayon".into(),
            elapsed_ms,
        },
        clusters,
        clashes: findings,
    }
}

fn is_incremental_error(f: &ClashFinding) -> bool {
    let sev = f.severity.to_ascii_lowercase();
    if sev == "error" || sev == "critical" {
        return true;
    }
    match f.clash_type.as_str() {
        "duplicate" | "containment" => true,
        "hard" => f.penetration_mm >= 15.0,
        _ => false,
    }
}

fn aabbs_within_pad(a: &ClashBody, b: &ClashBody, pad: f64) -> bool {
    a.aabb_min[0] <= b.aabb_max[0] + pad
        && b.aabb_min[0] <= a.aabb_max[0] + pad
        && a.aabb_min[1] <= b.aabb_max[1] + pad
        && b.aabb_min[1] <= a.aabb_max[1] + pad
        && a.aabb_min[2] <= b.aabb_max[2] + pad
        && b.aabb_min[2] <= a.aabb_max[2] + pad
}

/// Fast O(M log N) incremental clash check of candidate `new_bodies` against a frozen `base_bodies` scene.
/// Replaces any base body whose `sync_key` appears in `new_bodies`, checks `new_bodies` against `base_bodies`
/// via R*-tree spatial queries, checks `new_bodies` pairwise among themselves, applies matrix rules &
/// construction joint exclusions, and partitions findings into blocking `errors` vs non-blocking `warnings`.
pub fn run_incremental_clash(
    base_bodies: &[ClashBody],
    new_bodies: &[ClashBody],
    cfg: &ClashMatrixConfig,
) -> IncrementalClashReport {
    let t0 = Instant::now();
    let rules = default_rules(cfg);
    let max_clearance = rules
        .iter()
        .map(|r| r.clearance_mm.max(0.0))
        .fold(0.0f64, f64::max);
    let pad = max_clearance + 1.0;

    // Exclude base bodies whose sync_key is being updated/replaced by a candidate in new_bodies
    let replaced_sync_keys: HashSet<&str> = new_bodies
        .iter()
        .filter(|b| !b.sync_key.is_empty())
        .map(|b| b.sync_key.as_str())
        .collect();

    // 1. Build R*-tree over non-replaced base bodies
    let base_entries: Vec<IndexedBody> = base_bodies
        .iter()
        .enumerate()
        .filter(|(_, b)| b.sync_key.is_empty() || !replaced_sync_keys.contains(b.sync_key.as_str()))
        .map(|(i, b)| IndexedBody {
            index: i,
            envelope: AABB::from_corners(b.aabb_min, b.aabb_max),
        })
        .collect();
    let base_rtree = RTree::bulk_load(base_entries);

    // 2. Collect O(log N) broad-phase candidates: (New vs Base) + (New vs New)
    #[derive(Clone, Copy)]
    enum IncPair {
        NewVsBase(usize, usize),
        NewVsNew(usize, usize),
    }

    let mut candidates: Vec<IncPair> = Vec::new();
    for (ni, nb) in new_bodies.iter().enumerate() {
        let query_env = AABB::from_corners(
            [nb.aabb_min[0] - pad, nb.aabb_min[1] - pad, nb.aabb_min[2] - pad],
            [nb.aabb_max[0] + pad, nb.aabb_max[1] + pad, nb.aabb_max[2] + pad],
        );
        for cand in base_rtree.locate_in_envelope_intersecting(query_env) {
            candidates.push(IncPair::NewVsBase(ni, cand.index));
        }
    }

    if new_bodies.len() > 32 {
        let new_entries: Vec<IndexedBody> = new_bodies
            .iter()
            .enumerate()
            .map(|(i, b)| IndexedBody {
                index: i,
                envelope: AABB::from_corners(b.aabb_min, b.aabb_max),
            })
            .collect();
        let new_rtree = RTree::bulk_load(new_entries);
        for (i, bi) in new_bodies.iter().enumerate() {
            let query_env = AABB::from_corners(
                [bi.aabb_min[0] - pad, bi.aabb_min[1] - pad, bi.aabb_min[2] - pad],
                [bi.aabb_max[0] + pad, bi.aabb_max[1] + pad, bi.aabb_max[2] + pad],
            );
            for cand in new_rtree.locate_in_envelope_intersecting(query_env) {
                if cand.index > i {
                    candidates.push(IncPair::NewVsNew(i, cand.index));
                }
            }
        }
    } else if new_bodies.len() > 1 {
        for i in 0..new_bodies.len() {
            for j in (i + 1)..new_bodies.len() {
                if aabbs_within_pad(&new_bodies[i], &new_bodies[j], pad) {
                    candidates.push(IncPair::NewVsNew(i, j));
                }
            }
        }
    }

    // 3. Narrow-phase evaluation (parallel for larger batches, zero-overhead sequential for tiny spawns)
    let excluded_joints_counter = AtomicUsize::new(0);
    let eval = |pair: &IncPair| -> Option<ClashFinding> {
        let (a, b) = match *pair {
            IncPair::NewVsBase(ni, bi) => (&new_bodies[ni], &base_bodies[bi]),
            IncPair::NewVsNew(i, j) => (&new_bodies[i], &new_bodies[j]),
        };
        check_pair_with_exclusions(cfg, &rules, a, b, &excluded_joints_counter)
    };

    let all_findings: Vec<ClashFinding> = if candidates.len() >= 16 {
        candidates.par_iter().filter_map(eval).collect()
    } else {
        candidates.iter().filter_map(eval).collect()
    };
    let excluded_joints = excluded_joints_counter.load(Ordering::Relaxed);

    // 4. Partition into errors vs warnings and assign deterministic IDs
    let mut errors: Vec<ClashFinding> = Vec::new();
    let mut warnings: Vec<ClashFinding> = Vec::new();
    for f in all_findings {
        if is_incremental_error(&f) {
            errors.push(f);
        } else {
            warnings.push(f);
        }
    }
    sort_findings_deterministic(&mut errors);
    sort_findings_deterministic(&mut warnings);
    for (idx, f) in errors.iter_mut().enumerate() {
        f.id = format!("C-{:04}", idx + 1);
    }
    let err_len = errors.len();
    for (idx, f) in warnings.iter_mut().enumerate() {
        f.id = format!("C-{:04}", err_len + idx + 1);
    }

    let ok = errors.is_empty();
    let status = if !errors.is_empty() {
        "error"
    } else if !warnings.is_empty() {
        "warn"
    } else {
        "ok"
    }
    .to_string();
    let elapsed_ms = (t0.elapsed().as_secs_f64() * 1000.0 * 100.0).round() / 100.0;

    IncrementalClashReport {
        ok,
        status,
        checked_new: new_bodies.len(),
        base_bodies: base_bodies.len(),
        errors,
        warnings,
        excluded_joints,
        elapsed_ms,
    }
}

fn severity_rank(s: &str) -> u8 {
    match s.to_ascii_lowercase().as_str() {
        "critical" | "error" => 3,
        "major" => 2,
        _ => 1,
    }
}

fn cluster_findings(findings: &mut [ClashFinding], radius_mm: f64) -> Vec<ClashCluster> {
    let n = findings.len();
    if n == 0 {
        return Vec::new();
    }
    let mut parent: Vec<usize> = (0..n).collect();
    fn find(p: &mut [usize], mut x: usize) -> usize {
        while p[x] != x {
            p[x] = p[p[x]];
            x = p[x];
        }
        x
    }
    fn unite(p: &mut [usize], a: usize, b: usize) {
        let ra = find(p, a);
        let rb = find(p, b);
        if ra != rb {
            p[rb] = ra;
        }
    }

    let r2 = radius_mm * radius_mm;
    for i in 0..n {
        for j in (i + 1)..n {
            let dx = findings[i].location_mm[0] - findings[j].location_mm[0];
            let dy = findings[i].location_mm[1] - findings[j].location_mm[1];
            let dz = findings[i].location_mm[2] - findings[j].location_mm[2];
            if dx * dx + dy * dy + dz * dz <= r2 {
                unite(&mut parent, i, j);
            }
        }
    }

    let mut groups: HashMap<usize, Vec<usize>> = HashMap::new();
    for i in 0..n {
        let r = find(&mut parent, i);
        groups.entry(r).or_default().push(i);
    }

    let mut ordered_groups: Vec<Vec<usize>> = groups.into_values().collect();
    ordered_groups.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a[0].cmp(&b[0])));

    let mut clusters = Vec::with_capacity(ordered_groups.len());
    for (ci, idxs) in ordered_groups.into_iter().enumerate() {
        let cid = format!("CL-{:03}", ci + 1);
        let mut mn = [f64::INFINITY; 3];
        let mut mx = [f64::NEG_INFINITY; 3];
        let mut sum = [0.0f64; 3];
        let mut worst = "minor";
        let mut level = String::new();
        let mut clash_ids = Vec::with_capacity(idxs.len());

        for &idx in &idxs {
            findings[idx].cluster_id = cid.clone();
            clash_ids.push(findings[idx].id.clone());
            if severity_rank(&findings[idx].severity) > severity_rank(worst) {
                worst = match findings[idx].severity.as_str() {
                    "critical" => "critical",
                    "major" => "major",
                    _ => "minor",
                };
            }
            if level.is_empty() && !findings[idx].element_a.level.is_empty() {
                level = findings[idx].element_a.level.clone();
            }
            for k in 0..3 {
                sum[k] += findings[idx].location_mm[k];
                mn[k] = mn[k].min(findings[idx].bbox_min_mm[k]);
                mx[k] = mx[k].max(findings[idx].bbox_max_mm[k]);
            }
        }
        let cnt = idxs.len() as f64;
        clusters.push(ClashCluster {
            cluster_id: cid,
            count: idxs.len(),
            worst_severity: worst.into(),
            level,
            center_mm: [round2(sum[0] / cnt), round2(sum[1] / cnt), round2(sum[2] / cnt)],
            bbox_min_mm: [round2(mn[0]), round2(mn[1]), round2(mn[2])],
            bbox_max_mm: [round2(mx[0]), round2(mx[1]), round2(mx[2])],
            clash_ids,
            snapshot_path: None,
        });
    }
    clusters
}

pub fn print_clash_human(report: &ClashReport) {
    let s = &report.summary;
    let joint_note = if s.excluded_joints > 0 {
        format!(", {} joints excluded", s.excluded_joints)
    } else {
        String::new()
    };
    println!(
        "Clash Check [{}] ({:.2} ms): {} bodies, {} pairs -> {} clashes in {} clusters{}",
        s.engine,
        s.elapsed_ms,
        s.bodies_checked,
        s.broad_phase_pairs,
        s.total_clashes,
        s.clusters,
        joint_note
    );
    if !s.by_type.is_empty() {
        println!("  By type    : {:?}", s.by_type);
    }
    for f in report.clashes.iter().take(20) {
        let metric = if let Some(c) = f.clearance_mm {
            if f.clash_type == "clearance" {
                format!("clearance={:.1}mm", c)
            } else {
                format!("pen={:.1}mm", f.penetration_mm)
            }
        } else {
            format!("pen={:.1}mm", f.penetration_mm)
        };
        println!(
            "  [{} {} {}] {} ({}) <-> {} ({}) @ [{:.0}, {:.0}, {:.0}] ({})",
            f.id,
            f.cluster_id,
            f.clash_type.to_uppercase(),
            f.element_a.name,
            f.element_a.kind,
            f.element_b.name,
            f.element_b.kind,
            f.location_mm[0],
            f.location_mm[1],
            f.location_mm[2],
            metric
        );
    }
    if report.clashes.len() > 20 {
        println!("  ... and {} more clashes (use --json, --html, or --bcf)", report.clashes.len() - 20);
    }
}

pub fn print_incremental_clash_human(report: &IncrementalClashReport) {
    println!(
        "Incremental Clash [{}] ({:.2} ms): {} new vs {} base -> {} errors, {} warnings, {} joints excluded",
        report.status.to_uppercase(),
        report.elapsed_ms,
        report.checked_new,
        report.base_bodies,
        report.errors.len(),
        report.warnings.len(),
        report.excluded_joints
    );
    let print_list = |label: &str, items: &[ClashFinding]| {
        for f in items.iter().take(10) {
            let metric = if f.clash_type == "clearance" {
                format!("clearance={:.1}mm", f.clearance_mm.unwrap_or(0.0))
            } else {
                format!("pen={:.1}mm", f.penetration_mm)
            };
            println!(
                "  [{} {} {}] {} ({}) <-> {} ({}) @ [{:.0}, {:.0}, {:.0}] ({})",
                label,
                f.id,
                f.clash_type.to_uppercase(),
                f.element_a.name,
                f.element_a.kind,
                f.element_b.name,
                f.element_b.kind,
                f.location_mm[0],
                f.location_mm[1],
                f.location_mm[2],
                metric
            );
        }
        if items.len() > 10 {
            println!("  ... and {} more {} (use --json for full output)", items.len() - 10, label.to_lowercase());
        }
    };
    if !report.errors.is_empty() {
        print_list("ERR", &report.errors);
    }
    if !report.warnings.is_empty() {
        print_list("WARN", &report.warnings);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn hard_clash_beam_piercing_wall_and_flush_column_clean() {
        let ir = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [
                {
                    "sync_key": "slab/L01",
                    "kind": "floor",
                    "level": "Level 1",
                    "boundary": [
                        {"type": "line", "start": [0, 0, 0], "end": [6000, 0, 0]},
                        {"type": "line", "start": [6000, 0, 0], "end": [6000, 6000, 0]},
                        {"type": "line", "start": [6000, 6000, 0], "end": [0, 6000, 0]},
                        {"type": "line", "start": [0, 6000, 0], "end": [0, 0, 0]}
                    ]
                },
                {
                    "sync_key": "col/flush",
                    "kind": "column",
                    "level": "Level 1",
                    "base_point": [500, 500, 0],
                    "height": 3000
                },
                {
                    "sync_key": "wall/center",
                    "kind": "wall",
                    "level": "Level 1",
                    "curve": {"type": "line", "start": [3000, 1000, 0], "end": [3000, 5000, 0]},
                    "height": 3000
                },
                {
                    "sync_key": "beam/piercing",
                    "kind": "beam",
                    "level": "Level 1",
                    "curve": {"type": "line", "start": [1500, 3000, 2000], "end": [4500, 3000, 2000]}
                }
            ]
        });

        let bodies = bodies_from_ir(&ir, "test");
        let report = run_clash_detection(&bodies, &ClashMatrixConfig::default());
        assert_eq!(report.clashes.len(), 1, "Expected exactly 1 hard clash (beam vs wall), got {:?}", report.clashes);
        let c = &report.clashes[0];
        assert_eq!(c.clash_type, "hard");
        assert!(c.penetration_mm >= 150.0, "Expected ~200mm penetration, got {}", c.penetration_mm);
    }

    #[test]
    fn detects_containment_clearance_and_respects_joined() {
        let make_box_body = |id: &str, kind: &str, mn: [f64; 3], mx: [f64; 3], joined: Vec<&str>| -> ClashBody {
            let (v, i) = axis_box(mn, mx);
            let bm = build_trimesh(v, i).unwrap();
            ClashBody {
                id: id.into(),
                sync_key: id.into(),
                element_id: None,
                unique_id: id.into(),
                ifc_guid: id.into(),
                name: id.into(),
                kind: kind.into(),
                category: "OST_GenericModel".into(),
                level: "L01".into(),
                source_set: "unit".into(),
                link_name: String::new(),
                host_id: None,
                host_sync_key: None,
                joined_ids: joined.into_iter().map(String::from).collect(),
                mesh: bm.mesh,
                aabb_min: bm.min,
                aabb_max: bm.max,
                centroid: bm.centroid,
                axis_endpoints: None,
                thickness_mm: 0.0,
            }
        };

        let bodies = vec![
            // 1. Thick column + tiny box completely enclosed inside it (zero intersecting faces!)
            make_box_body("outer_col", "column", [0.0, 0.0, 0.0], [1000.0, 1000.0, 3000.0], vec![]),
            make_box_body("inner_plate", "direct_shape", [300.0, 300.0, 1000.0], [500.0, 500.0, 1200.0], vec![]),
            // 2. Two pipes 25mm apart (should trigger clearance clash when clearance_mm=50)
            make_box_body("pipe_a", "direct_shape", [5000.0, 0.0, 1000.0], [6000.0, 200.0, 1200.0], vec![]),
            make_box_body("pipe_b", "direct_shape", [5000.0, 225.0, 1000.0], [6000.0, 425.0, 1200.0], vec![]),
            // 3. Joined overlapping walls (must be ignored!)
            make_box_body("joined_a", "wall", [9000.0, 0.0, 0.0], [9500.0, 200.0, 3000.0], vec!["joined_b"]),
            make_box_body("joined_b", "wall", [9300.0, 0.0, 0.0], [9800.0, 200.0, 3000.0], vec!["joined_a"]),
        ];

        let cfg = ClashMatrixConfig {
            cluster_radius_mm: 1500.0,
            ignore_joined: true,
            ignore_hosted: true,
            ignore_construction_joints: true,
            rules: vec![ClashRule {
                name: "All + 50mm Clearance".into(),
                mode: "all".into(),
                tolerance_mm: 5.0,
                clearance_mm: 50.0,
                severity: None,
                set_a: SetFilter::default(),
                set_b: SetFilter::default(),
            }],
        };

        let rep = run_clash_detection(&bodies, &cfg);
        let types: Vec<&str> = rep.clashes.iter().map(|c| c.clash_type.as_str()).collect();
        assert_eq!(rep.clashes.len(), 2, "Expected containment + clearance only, got {:?}", rep.clashes);
        assert!(types.contains(&"containment"), "Missing containment clash: {:?}", rep.clashes);
        assert!(types.contains(&"clearance"), "Missing clearance clash: {:?}", rep.clashes);
    }

    #[test]
    fn concave_l_shaped_slab_no_false_clash_in_notch() {
        let l_boundary = json!([
            {"type": "line", "start": [0, 0, 0], "end": [10000, 0, 0]},
            {"type": "line", "start": [10000, 0, 0], "end": [10000, 5000, 0]},
            {"type": "line", "start": [10000, 5000, 0], "end": [5000, 5000, 0]},
            {"type": "line", "start": [5000, 5000, 0], "end": [5000, 10000, 0]},
            {"type": "line", "start": [5000, 10000, 0], "end": [0, 10000, 0]},
            {"type": "line", "start": [0, 10000, 0], "end": [0, 0, 0]}
        ]);

        // Column A sits strictly inside the empty upper-right notch (7500, 7500) -> MUST be 0 clashes
        let ir_notch_only = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [
                {
                    "sync_key": "slab/L",
                    "kind": "floor",
                    "level": "Level 1",
                    "boundary": l_boundary
                },
                {
                    "sync_key": "col/notch",
                    "kind": "column",
                    "level": "Level 1",
                    "base_point": [7500, 7500, -1000],
                    "height": 3000
                }
            ]
        });
        let bodies_notch = bodies_from_ir(&ir_notch_only, "test");
        let rep_notch = run_clash_detection(&bodies_notch, &ClashMatrixConfig::default());
        assert_eq!(
            rep_notch.clashes.len(),
            0,
            "Column in concave L-slab notch must produce 0 clashes, got {:?}",
            rep_notch.clashes
        );

        // Add Column B piercing the solid wing (2500, 2500) -> MUST produce exactly 1 hard clash
        let ir_both = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [
                {
                    "sync_key": "slab/L",
                    "kind": "floor",
                    "level": "Level 1",
                    "boundary": l_boundary
                },
                {
                    "sync_key": "col/notch",
                    "kind": "column",
                    "level": "Level 1",
                    "base_point": [7500, 7500, -1000],
                    "height": 3000
                },
                {
                    "sync_key": "col/wing",
                    "kind": "column",
                    "level": "Level 1",
                    "base_point": [2500, 2500, -1000],
                    "height": 3000
                }
            ]
        });
        let bodies_both = bodies_from_ir(&ir_both, "test");
        let rep_both = run_clash_detection(&bodies_both, &ClashMatrixConfig::default());
        assert_eq!(
            rep_both.clashes.len(),
            1,
            "Expected exactly 1 hard clash (col/wing vs slab/L), got {:?}",
            rep_both.clashes
        );
        let c = &rep_both.clashes[0];
        assert_eq!(c.clash_type, "hard");
        assert!(
            (c.element_a.sync_key == "col/wing" && c.element_b.sync_key == "slab/L")
                || (c.element_a.sync_key == "slab/L" && c.element_b.sync_key == "col/wing"),
            "Unexpected clashing pair: {} vs {}",
            c.element_a.sync_key,
            c.element_b.sync_key
        );
        assert!(c.penetration_mm >= 200.0, "Expected ~250mm slab penetration, got {}", c.penetration_mm);
    }

    #[test]
    fn slab_with_opening_allows_shaft_column_through_hole() {
        let outer = json!([
            {"type": "line", "start": [0, 0, 0], "end": [10000, 0, 0]},
            {"type": "line", "start": [10000, 0, 0], "end": [10000, 10000, 0]},
            {"type": "line", "start": [10000, 10000, 0], "end": [0, 10000, 0]},
            {"type": "line", "start": [0, 10000, 0], "end": [0, 0, 0]}
        ]);
        // 3000x3000 square opening centered at (5000, 5000) -> [3500..6500] x [3500..6500]
        let openings = json!([[
            {"type": "line", "start": [3500, 3500, 0], "end": [3500, 6500, 0]},
            {"type": "line", "start": [3500, 6500, 0], "end": [6500, 6500, 0]},
            {"type": "line", "start": [6500, 6500, 0], "end": [6500, 3500, 0]},
            {"type": "line", "start": [6500, 3500, 0], "end": [3500, 3500, 0]}
        ]]);

        // 400x400 shaft column passing straight vertically through the opening center -> 0 clashes
        let ir_shaft_only = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [
                {
                    "sync_key": "slab/shaft",
                    "kind": "floor",
                    "level": "Level 1",
                    "boundary": outer,
                    "openings": openings
                },
                {
                    "sync_key": "col/shaft",
                    "kind": "column",
                    "level": "Level 1",
                    "base_point": [5000, 5000, -1000],
                    "height": 3000
                }
            ]
        });
        let bodies_shaft = bodies_from_ir(&ir_shaft_only, "test");
        let rep_shaft = run_clash_detection(&bodies_shaft, &ClashMatrixConfig::default());
        assert_eq!(
            rep_shaft.clashes.len(),
            0,
            "Shaft column passing cleanly through slab opening must produce 0 clashes, got {:?}",
            rep_shaft.clashes
        );

        // Add a second column hitting the solid slab rim at (1000, 1000) -> 1 hard clash
        let ir_both = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [
                {
                    "sync_key": "slab/shaft",
                    "kind": "floor",
                    "level": "Level 1",
                    "boundary": outer,
                    "openings": openings
                },
                {
                    "sync_key": "col/shaft",
                    "kind": "column",
                    "level": "Level 1",
                    "base_point": [5000, 5000, -1000],
                    "height": 3000
                },
                {
                    "sync_key": "col/rim",
                    "kind": "column",
                    "level": "Level 1",
                    "base_point": [1000, 1000, -1000],
                    "height": 3000
                }
            ]
        });
        let bodies_both = bodies_from_ir(&ir_both, "test");
        let rep_both = run_clash_detection(&bodies_both, &ClashMatrixConfig::default());
        assert_eq!(
            rep_both.clashes.len(),
            1,
            "Expected exactly 1 hard clash (col/rim vs slab/shaft), got {:?}",
            rep_both.clashes
        );
        let c = &rep_both.clashes[0];
        assert_eq!(c.clash_type, "hard");
        assert!(
            (c.element_a.sync_key == "col/rim" && c.element_b.sync_key == "slab/shaft")
                || (c.element_a.sync_key == "slab/shaft" && c.element_b.sync_key == "col/rim"),
            "Unexpected clashing pair: {} vs {}",
            c.element_a.sync_key,
            c.element_b.sync_key
        );
        assert!(c.penetration_mm >= 200.0, "Expected ~250mm slab penetration, got {}", c.penetration_mm);
    }

    #[test]
    fn custom_wall_thickness_affects_clash_detection() {
        // Two parallel walls spaced 260 mm center-to-center:
        // - Default 200 mm thickness -> 60 mm gap -> 0 clashes
        let ir_default = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [
                {
                    "sync_key": "wall/a",
                    "kind": "wall",
                    "level": "Level 1",
                    "curve": {"type": "line", "start": [0, 0, 0], "end": [5000, 0, 0]},
                    "height": 3000
                },
                {
                    "sync_key": "wall/b",
                    "kind": "wall",
                    "level": "Level 1",
                    "curve": {"type": "line", "start": [0, 260, 0], "end": [5000, 260, 0]},
                    "height": 3000
                }
            ]
        });
        let rep_default = run_clash_detection(&bodies_from_ir(&ir_default, "test"), &ClashMatrixConfig::default());
        assert_eq!(
            rep_default.clashes.len(),
            0,
            "200mm walls 260mm apart have 60mm gap and must report 0 clashes, got {:?}",
            rep_default.clashes
        );

        // - Explicit thickness_mm: 300 -> 40 mm overlap -> 1 hard clash
        let ir_explicit = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [
                {
                    "sync_key": "wall/a",
                    "kind": "wall",
                    "level": "Level 1",
                    "thickness_mm": 300,
                    "curve": {"type": "line", "start": [0, 0, 0], "end": [5000, 0, 0]},
                    "height": 3000
                },
                {
                    "sync_key": "wall/b",
                    "kind": "wall",
                    "level": "Level 1",
                    "thickness_mm": 300,
                    "curve": {"type": "line", "start": [0, 260, 0], "end": [5000, 260, 0]},
                    "height": 3000
                }
            ]
        });
        let rep_explicit = run_clash_detection(&bodies_from_ir(&ir_explicit, "test"), &ClashMatrixConfig::default());
        assert_eq!(
            rep_explicit.clashes.len(),
            1,
            "300mm walls 260mm apart must report 1 hard clash, got {:?}",
            rep_explicit.clashes
        );
        assert_eq!(rep_explicit.clashes[0].clash_type, "hard");
        assert!(
            rep_explicit.clashes[0].penetration_mm >= 30.0,
            "Expected ~40mm wall overlap, got {}",
            rep_explicit.clashes[0].penetration_mm
        );

        // - Smart type_name parsing ("Concrete - 300mm") -> 1 hard clash
        let ir_typed = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [
                {
                    "sync_key": "wall/a",
                    "kind": "wall",
                    "level": "Level 1",
                    "type_name": "Concrete - 300mm",
                    "curve": {"type": "line", "start": [0, 0, 0], "end": [5000, 0, 0]},
                    "height": 3000
                },
                {
                    "sync_key": "wall/b",
                    "kind": "wall",
                    "level": "Level 1",
                    "type_name": "Concrete - 300mm",
                    "curve": {"type": "line", "start": [0, 260, 0], "end": [5000, 260, 0]},
                    "height": 3000
                }
            ]
        });
        let rep_typed = run_clash_detection(&bodies_from_ir(&ir_typed, "test"), &ClashMatrixConfig::default());
        assert_eq!(
            rep_typed.clashes.len(),
            1,
            "Walls with type_name 'Concrete - 300mm' 260mm apart must report 1 hard clash, got {:?}",
            rep_typed.clashes
        );
        assert_eq!(rep_typed.clashes[0].clash_type, "hard");

        // - Parameter override ("Толщина": "300 мм") -> 1 hard clash
        let ir_param = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [
                {
                    "sync_key": "wall/a",
                    "kind": "wall",
                    "level": "Level 1",
                    "parameters": {"Толщина": "300 мм"},
                    "curve": {"type": "line", "start": [0, 0, 0], "end": [5000, 0, 0]},
                    "height": 3000
                },
                {
                    "sync_key": "wall/b",
                    "kind": "wall",
                    "level": "Level 1",
                    "parameters": {"Thickness": 300},
                    "curve": {"type": "line", "start": [0, 260, 0], "end": [5000, 260, 0]},
                    "height": 3000
                }
            ]
        });
        let rep_param = run_clash_detection(&bodies_from_ir(&ir_param, "test"), &ClashMatrixConfig::default());
        assert_eq!(
            rep_param.clashes.len(),
            1,
            "Walls with Thickness/Толщина parameter 300mm spaced 260mm apart must report 1 hard clash, got {:?}",
            rep_param.clashes
        );
        assert_eq!(rep_param.clashes[0].clash_type, "hard");
    }

    #[test]
    fn catalog_dimensions_and_smart_name_parsing() {
        let catalog = json!({
            "wall_types": [
                {"id": 1, "family": "Basic Wall", "name": "Generic - 300mm"},
                {"id": 2, "family": "Basic Wall", "name": "Wall_150"},
                {"id": 3, "family": "Basic Wall", "name": "Heavy Shear Wall", "thickness_mm": 400},
                {"id": 4, "family": "Basic Wall", "name": "Wall EI120"}
            ],
            "floor_types": [
                {"id": 10, "family": "Floor", "name": "Slab_320"},
                {"id": 11, "family": "Floor", "name": "Acoustic Deck", "thickness_mm": 400}
            ],
            "family_symbols": [
                {"id": 20, "category": "Structural Columns", "family": "RC Column", "name": "400x600"},
                {"id": 21, "category": "Structural Framing", "family": "RC Beam", "name": "300x300mm"},
                {"id": 22, "category": "Structural Columns", "family": "Custom Col", "name": "Heavy", "width_mm": 600, "depth_mm": 800}
            ]
        });
        let hints = parse_catalog_dimensions(&catalog);

        assert_eq!(hints.lookup_wall_thickness("Basic Wall", "Generic - 300mm"), Some(300.0));
        assert_eq!(hints.lookup_wall_thickness("", "Wall_150"), Some(150.0));
        assert_eq!(hints.lookup_wall_thickness("", "Heavy Shear Wall"), Some(400.0));
        assert_eq!(hints.lookup_wall_thickness("", "Wall EI120"), None);
        assert_eq!(hints.lookup_slab_thickness("", "Slab_320"), Some(320.0));
        assert_eq!(hints.lookup_slab_thickness("", "Acoustic Deck"), Some(400.0));
        assert_eq!(hints.lookup_section_dims("RC Column", "400x600"), Some((400.0, 600.0)));
        assert_eq!(hints.lookup_section_dims("", "300x300mm"), Some((300.0, 300.0)));
        assert_eq!(hints.lookup_section_dims("Custom Col", "Heavy"), Some((600.0, 800.0)));

        // Guard against false positive matches on fire ratings, concrete grades, IDs, and tile sizes
        assert_eq!(parse_single_dim_from_name("Wall EI120", 30.0, 1500.0), None);
        assert_eq!(parse_single_dim_from_name("Concrete B25", 30.0, 1500.0), None);
        assert_eq!(parse_single_dim_from_name("Aerated D500", 30.0, 1500.0), None);
        assert_eq!(parse_single_dim_from_name("Wall Type 200", 30.0, 1500.0), None);
        assert_eq!(parse_single_dim_from_name("Wall #150", 30.0, 1500.0), None);
        assert_eq!(parse_single_dim_from_name("Tile 300x300mm", 30.0, 1500.0), None);

        // Two "Heavy Shear Wall" elements spaced 260mm apart:
        // - Without catalog hints: default 200mm -> 60mm gap -> 0 clashes
        // - With catalog hints (400mm): 140mm overlap -> 1 hard clash
        let ir = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [
                {
                    "sync_key": "wall/shear_a",
                    "kind": "wall",
                    "level": "Level 1",
                    "type_name": "Heavy Shear Wall",
                    "curve": {"type": "line", "start": [0, 0, 0], "end": [4000, 0, 0]},
                    "height": 3000
                },
                {
                    "sync_key": "wall/shear_b",
                    "kind": "wall",
                    "level": "Level 1",
                    "type_name": "Heavy Shear Wall",
                    "curve": {"type": "line", "start": [0, 260, 0], "end": [4000, 260, 0]},
                    "height": 3000
                }
            ]
        });
        let rep_no_cat = run_clash_detection(&bodies_from_ir(&ir, "test"), &ClashMatrixConfig::default());
        assert_eq!(rep_no_cat.clashes.len(), 0, "Without catalog, default 200mm walls should not clash");

        let bodies_with_cat = bodies_from_ir_with_hints(&ir, "test", Some(&hints));
        let rep_cat = run_clash_detection(&bodies_with_cat, &ClashMatrixConfig::default());
        assert_eq!(rep_cat.clashes.len(), 1, "Expected 1 hard clash with 400mm catalog hints, got {:?}", rep_cat.clashes);
        assert_eq!(rep_cat.clashes[0].clash_type, "hard");
        assert!(rep_cat.clashes[0].penetration_mm >= 130.0, "Expected ~140mm overlap, got {}", rep_cat.clashes[0].penetration_mm);
    }

    #[test]
    fn slab_with_two_openings_and_reversed_winding() {
        // Outer boundary intentionally CW; Opening 1 intentionally CCW; Opening 2 CW
        let ir = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [
                {
                    "sync_key": "slab/multi",
                    "kind": "floor",
                    "level": "Level 1",
                    "boundary": [
                        {"type": "line", "start": [0, 0, 0], "end": [0, 6000, 0]},
                        {"type": "line", "start": [0, 6000, 0], "end": [12000, 6000, 0]},
                        {"type": "line", "start": [12000, 6000, 0], "end": [12000, 0, 0]},
                        {"type": "line", "start": [12000, 0, 0], "end": [0, 0, 0]}
                    ],
                    "openings": [
                        [
                            {"type": "line", "start": [1000, 1500, 0], "end": [4000, 1500, 0]},
                            {"type": "line", "start": [4000, 1500, 0], "end": [4000, 4500, 0]},
                            {"type": "line", "start": [4000, 4500, 0], "end": [1000, 4500, 0]},
                            {"type": "line", "start": [1000, 4500, 0], "end": [1000, 1500, 0]}
                        ],
                        [
                            {"type": "line", "start": [8000, 1500, 0], "end": [8000, 4500, 0]},
                            {"type": "line", "start": [8000, 4500, 0], "end": [11000, 4500, 0]},
                            {"type": "line", "start": [11000, 4500, 0], "end": [11000, 1500, 0]},
                            {"type": "line", "start": [11000, 1500, 0], "end": [8000, 1500, 0]}
                        ]
                    ]
                },
                {
                    "sync_key": "col/hole1",
                    "kind": "column",
                    "level": "Level 1",
                    "base_point": [2500, 3000, -1000],
                    "height": 3000
                },
                {
                    "sync_key": "col/hole2",
                    "kind": "column",
                    "level": "Level 1",
                    "base_point": [9500, 3000, -1000],
                    "height": 3000
                },
                {
                    "sync_key": "col/mid",
                    "kind": "column",
                    "level": "Level 1",
                    "base_point": [6000, 3000, -1000],
                    "height": 3000
                }
            ]
        });
        let bodies = bodies_from_ir(&ir, "test");
        let rep = run_clash_detection(&bodies, &ClashMatrixConfig::default());
        assert_eq!(
            rep.clashes.len(),
            1,
            "Only col/mid between the two openings should clash, got {:?}",
            rep.clashes
        );
        let c = &rep.clashes[0];
        assert_eq!(c.clash_type, "hard");
        assert!(
            (c.element_a.sync_key == "col/mid" && c.element_b.sync_key == "slab/multi")
                || (c.element_a.sync_key == "slab/multi" && c.element_b.sync_key == "col/mid"),
            "Unexpected clashing pair: {} vs {}",
            c.element_a.sync_key,
            c.element_b.sync_key
        );
    }

    #[test]
    fn corner_and_t_junction_walls_excluded_while_parallel_and_x_crossing_clash() {
        // 1. L-corner + T-junction + hosted door -> MUST produce 0 clashes and excluded_joints >= 3
        let ir_joints = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [
                {
                    "sync_key": "wall/south",
                    "kind": "wall",
                    "level": "Level 1",
                    "thickness_mm": 200,
                    "curve": {"type": "line", "start": [0, 0, 0], "end": [6000, 0, 0]},
                    "height": 3000
                },
                {
                    "sync_key": "wall/east",
                    "kind": "wall",
                    "level": "Level 1",
                    "thickness_mm": 200,
                    "curve": {"type": "line", "start": [6000, 0, 0], "end": [6000, 5000, 0]},
                    "height": 3000
                },
                {
                    "sync_key": "wall/partition_t",
                    "kind": "wall",
                    "level": "Level 1",
                    "thickness_mm": 150,
                    "curve": {"type": "line", "start": [3000, 0, 0], "end": [3000, 4000, 0]},
                    "height": 3000
                },
                {
                    "sync_key": "door/main",
                    "kind": "door",
                    "level": "Level 1",
                    "host_sync_key": "wall/south",
                    "location": [1500, 0, 0]
                }
            ]
        });
        let bodies_joints = bodies_from_ir(&ir_joints, "test");
        let rep_default = run_clash_detection(&bodies_joints, &ClashMatrixConfig::default());
        assert_eq!(
            rep_default.clashes.len(),
            0,
            "L-corner, T-junction, and hosted door must produce 0 clashes, got {:?}",
            rep_default.clashes
        );
        assert!(
            rep_default.summary.excluded_joints >= 3,
            "Expected >= 3 excluded construction joints (L-corner + T-junction + hosted door), got {}",
            rep_default.summary.excluded_joints
        );

        // Turning ignore_construction_joints = false MUST report both wall corner & T-junction contacts
        let cfg_no_exclusions = ClashMatrixConfig {
            ignore_construction_joints: false,
            ..ClashMatrixConfig::default()
        };
        let rep_raw = run_clash_detection(&bodies_joints, &cfg_no_exclusions);
        assert!(
            rep_raw.clashes.len() >= 2,
            "Disabling ignore_construction_joints must report L-corner and T-junction contacts, got {:?}",
            rep_raw.clashes
        );
        assert_eq!(rep_raw.summary.excluded_joints, 0);

        // 2. Parallel overlapping walls MUST still report hard clash
        let ir_parallel = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [
                {
                    "sync_key": "wall/par_a",
                    "kind": "wall",
                    "level": "Level 1",
                    "thickness_mm": 200,
                    "curve": {"type": "line", "start": [0, 0, 0], "end": [5000, 0, 0]},
                    "height": 3000
                },
                {
                    "sync_key": "wall/par_b",
                    "kind": "wall",
                    "level": "Level 1",
                    "thickness_mm": 200,
                    "curve": {"type": "line", "start": [0, 120, 0], "end": [5000, 120, 0]},
                    "height": 3000
                }
            ]
        });
        let rep_par = run_clash_detection(&bodies_from_ir(&ir_parallel, "test"), &ClashMatrixConfig::default());
        assert_eq!(
            rep_par.clashes.len(),
            1,
            "Parallel overlapping walls must still clash, got {:?}",
            rep_par.clashes
        );
        assert_eq!(rep_par.clashes[0].clash_type, "hard");

        // 3. X-crossing walls (both endpoints extend well past both sides) MUST still report hard clash
        let ir_x = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [
                {
                    "sync_key": "wall/x_h",
                    "kind": "wall",
                    "level": "Level 1",
                    "thickness_mm": 200,
                    "curve": {"type": "line", "start": [0, 2500, 0], "end": [5000, 2500, 0]},
                    "height": 3000
                },
                {
                    "sync_key": "wall/x_v",
                    "kind": "wall",
                    "level": "Level 1",
                    "thickness_mm": 200,
                    "curve": {"type": "line", "start": [2500, 0, 0], "end": [2500, 5000, 0]},
                    "height": 3000
                }
            ]
        });
        let rep_x = run_clash_detection(&bodies_from_ir(&ir_x, "test"), &ClashMatrixConfig::default());
        assert_eq!(
            rep_x.clashes.len(),
            1,
            "X-crossing walls must report a hard clash, got {:?}",
            rep_x.clashes
        );
        assert_eq!(rep_x.clashes[0].clash_type, "hard");
        assert_eq!(rep_x.summary.excluded_joints, 0);
    }

    #[test]
    fn beam_end_bearing_on_column_excluded_while_midspan_piercing_clashes() {
        // 1. Beam spanning between two columns (bearing at both ends) + beam bearing on wall end -> 0 clashes
        let ir_clean = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [
                {
                    "sync_key": "col/left",
                    "kind": "column",
                    "level": "Level 1",
                    "base_point": [0, 0, 0],
                    "height": 3000
                },
                {
                    "sync_key": "col/right",
                    "kind": "column",
                    "level": "Level 1",
                    "base_point": [6000, 0, 0],
                    "height": 3000
                },
                {
                    "sync_key": "beam/span",
                    "kind": "beam",
                    "level": "Level 1",
                    "curve": {"type": "line", "start": [0, 0, 3000], "end": [6000, 0, 3000]}
                },
                {
                    "sync_key": "wall/support",
                    "kind": "wall",
                    "level": "Level 1",
                    "thickness_mm": 200,
                    "curve": {"type": "line", "start": [12000, -2000, 0], "end": [12000, 2000, 0]},
                    "height": 3000
                },
                {
                    "sync_key": "beam/to_wall",
                    "kind": "beam",
                    "level": "Level 1",
                    "curve": {"type": "line", "start": [6000, 0, 3000], "end": [12000, 0, 3000]}
                }
            ]
        });
        let bodies_clean = bodies_from_ir(&ir_clean, "test");
        let rep_clean = run_clash_detection(&bodies_clean, &ClashMatrixConfig::default());
        assert_eq!(
            rep_clean.clashes.len(),
            0,
            "Beams bearing cleanly at column/wall ends must produce 0 clashes, got {:?}",
            rep_clean.clashes
        );
        assert!(
            rep_clean.summary.excluded_joints >= 3,
            "Expected >= 3 excluded bearing joints, got {}",
            rep_clean.summary.excluded_joints
        );

        // 2. Beam piercing midspan through a column AND a wall -> MUST produce 2 hard clashes
        let ir_pierce = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [
                {
                    "sync_key": "col/mid",
                    "kind": "column",
                    "level": "Level 1",
                    "base_point": [3000, 0, 0],
                    "height": 3000
                },
                {
                    "sync_key": "wall/mid",
                    "kind": "wall",
                    "level": "Level 1",
                    "thickness_mm": 200,
                    "curve": {"type": "line", "start": [6000, -2000, 0], "end": [6000, 2000, 0]},
                    "height": 3000
                },
                {
                    "sync_key": "beam/piercer",
                    "kind": "beam",
                    "level": "Level 1",
                    "curve": {"type": "line", "start": [0, 0, 2000], "end": [9000, 0, 2000]}
                }
            ]
        });
        let bodies_pierce = bodies_from_ir(&ir_pierce, "test");
        let rep_pierce = run_clash_detection(&bodies_pierce, &ClashMatrixConfig::default());
        assert_eq!(
            rep_pierce.clashes.len(),
            2,
            "Beam piercing midspan through column and wall must report 2 hard clashes, got {:?}",
            rep_pierce.clashes
        );
        assert!(rep_pierce.clashes.iter().all(|c| c.clash_type == "hard"));
    }

    #[test]
    fn incremental_clash_against_frozen_frame_catches_duplicate_and_piercing_fast() {
        // Build a 200-element frozen structural frame:
        // - 10x10 = 100 columns on a 6000 mm grid
        // - 50 structural beams along X
        // - 50 walls along Y
        let mut base_elements = Vec::with_capacity(200);
        for gx in 0..10 {
            for gy in 0..10 {
                base_elements.push(json!({
                    "sync_key": format!("col/{}_{}", gx, gy),
                    "kind": "column",
                    "level": "Level 1",
                    "base_point": [gx * 6000, gy * 6000, 0],
                    "height": 3500
                }));
            }
        }
        for gx in 0..5 {
            for gy in 0..10 {
                let x0 = gx * 6000;
                let x1 = (gx + 1) * 6000;
                let y = gy * 6000;
                base_elements.push(json!({
                    "sync_key": format!("beam/x_{}_{}", gx, gy),
                    "kind": "beam",
                    "level": "Level 1",
                    "curve": {"type": "line", "start": [x0, y, 3500], "end": [x1, y, 3500]}
                }));
            }
        }
        for gx in 5..10 {
            for gy in 0..10 {
                let x = gx * 6000;
                let y0 = gy * 6000 + 300;
                let y1 = gy * 6000 + 5700;
                base_elements.push(json!({
                    "sync_key": format!("wall/y_{}_{}", gx, gy),
                    "kind": "wall",
                    "level": "Level 1",
                    "thickness_mm": 200,
                    "curve": {"type": "line", "start": [x, y0, 0], "end": [x, y1, 0]},
                    "height": 3200
                }));
            }
        }
        let base_ir = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": base_elements
        });
        let base_bodies = bodies_from_ir(&base_ir, "base");
        assert_eq!(base_bodies.len(), 200);
        let cfg = ClashMatrixConfig::default();

        // Case 1: 1 piercing beam straight through wall/y_5_0 at midspan -> error & fast
        let piercing_ir = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [{
                "sync_key": "beam/rogue_piercer",
                "kind": "beam",
                "level": "Level 1",
                "curve": {"type": "line", "start": [28000, 3000, 2000], "end": [32000, 3000, 2000]}
            }]
        });
        let piercing_bodies = bodies_from_ir(&piercing_ir, "candidate");
        let rep_pierce = run_incremental_clash(&base_bodies, &piercing_bodies, &cfg);
        assert!(!rep_pierce.ok);
        assert_eq!(rep_pierce.status, "error");
        assert_eq!(rep_pierce.checked_new, 1);
        assert_eq!(rep_pierce.base_bodies, 200);
        assert!(!rep_pierce.errors.is_empty(), "Expected piercing error, got {:?}", rep_pierce);
        assert_eq!(rep_pierce.errors[0].clash_type, "hard");
        assert!(
            rep_pierce.elapsed_ms < 250.0,
            "Incremental piercing check too slow: {} ms",
            rep_pierce.elapsed_ms
        );

        // Case 2: 1 duplicate wall matching wall/y_5_0 -> error with duplicate finding
        let dup_ir = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [{
                "sync_key": "wall/dup_y_5_0",
                "kind": "wall",
                "level": "Level 1",
                "thickness_mm": 200,
                "curve": {"type": "line", "start": [30000, 300, 0], "end": [30000, 5700, 0]},
                "height": 3200
            }]
        });
        let dup_bodies = bodies_from_ir(&dup_ir, "candidate");
        let rep_dup = run_incremental_clash(&base_bodies, &dup_bodies, &cfg);
        assert!(!rep_dup.ok);
        assert_eq!(rep_dup.status, "error");
        assert!(
            rep_dup.errors.iter().any(|e| e.clash_type == "duplicate"),
            "Expected duplicate finding, got {:?}",
            rep_dup.errors
        );
        assert!(rep_dup.elapsed_ms < 250.0);

        // Case 3: 1 cleanly routed new beam spanning between existing columns col/5_0 and col/6_0
        let clean_ir = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [{
                "sync_key": "beam/clean_x_5_0",
                "kind": "beam",
                "level": "Level 1",
                "curve": {"type": "line", "start": [30000, 0, 3500], "end": [36000, 0, 3500]}
            }]
        });
        let clean_bodies = bodies_from_ir(&clean_ir, "candidate");
        let rep_clean = run_incremental_clash(&base_bodies, &clean_bodies, &cfg);
        assert!(
            rep_clean.ok,
            "Cleanly routed beam bearing on existing columns must pass, got {:?}",
            rep_clean
        );
        assert_eq!(rep_clean.status, "ok");
        assert!(rep_clean.errors.is_empty());
        assert!(rep_clean.warnings.is_empty());
        assert!(rep_clean.excluded_joints >= 2);
        assert!(
            rep_clean.elapsed_ms < 250.0,
            "Incremental clean check too slow: {} ms",
            rep_clean.elapsed_ms
        );

        // Case 4: Updating an existing element with the same sync_key must NOT clash with its old version
        let update_ir = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [{
                "sync_key": "wall/y_5_0",
                "kind": "wall",
                "level": "Level 1",
                "thickness_mm": 220,
                "curve": {"type": "line", "start": [30000, 300, 0], "end": [30000, 5700, 0]},
                "height": 3200
            }]
        });
        let update_bodies = bodies_from_ir(&update_ir, "candidate");
        let rep_update = run_incremental_clash(&base_bodies, &update_bodies, &cfg);
        assert!(
            rep_update.ok,
            "Updating existing sync_key must not clash with its previous version, got {:?}",
            rep_update
        );
        assert_eq!(rep_update.status, "ok");
        assert!(rep_update.errors.is_empty());

        // Case 5: Minor grazing overlap (< 15 mm, > 5 mm tolerance) classifies as non-blocking "warn"
        let graze_ir = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [{
                "sync_key": "wall/graze_y_5_0",
                "kind": "wall",
                "level": "Level 1",
                "thickness_mm": 200,
                "curve": {"type": "line", "start": [30190, 300, 0], "end": [30190, 5700, 0]},
                "height": 3200
            }]
        });
        let graze_bodies = bodies_from_ir(&graze_ir, "candidate");
        let rep_graze = run_incremental_clash(&base_bodies, &graze_bodies, &cfg);
        assert!(rep_graze.ok, "Minor grazing (<15mm) must be warning only, got {:?}", rep_graze);
        assert_eq!(rep_graze.status, "warn");
        assert!(rep_graze.errors.is_empty());
        assert_eq!(rep_graze.warnings.len(), 1);
        assert!(rep_graze.warnings[0].penetration_mm < 15.0);

        // Case 6: Two new candidate elements clashing with each other (New vs New)
        let batch_clash_ir = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [
                {
                    "sync_key": "wall/new_a",
                    "kind": "wall",
                    "level": "Level 1",
                    "thickness_mm": 200,
                    "curve": {"type": "line", "start": [80000, 0, 0], "end": [85000, 0, 0]},
                    "height": 3000
                },
                {
                    "sync_key": "wall/new_b",
                    "kind": "wall",
                    "level": "Level 1",
                    "thickness_mm": 200,
                    "curve": {"type": "line", "start": [80000, 100, 0], "end": [85000, 100, 0]},
                    "height": 3000
                }
            ]
        });
        let batch_bodies = bodies_from_ir(&batch_clash_ir, "candidate");
        let rep_batch = run_incremental_clash(&base_bodies, &batch_bodies, &cfg);
        assert!(!rep_batch.ok);
        assert_eq!(rep_batch.status, "error");
        assert_eq!(rep_batch.checked_new, 2);
        assert_eq!(rep_batch.errors.len(), 1);

        // Case 7: Verify IncrementalClashReport JSON round-trip (Serialize + Deserialize)
        let serialized = serde_json::to_string(&rep_pierce).expect("serialize incremental report");
        let roundtrip: IncrementalClashReport =
            serde_json::from_str(&serialized).expect("deserialize incremental report");
        assert_eq!(roundtrip.status, "error");
        assert_eq!(roundtrip.errors.len(), rep_pierce.errors.len());
    }
}
