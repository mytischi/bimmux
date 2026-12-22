//! Broad-phase (`rstar` R*-tree) + multithreaded narrow-phase (`parry3d-f64` + `rayon`)
//! full and incremental clash detection engine.

use super::geometry_defaults;
use super::joints::{is_construction_joint, is_hosted_pair};
use super::types::{
    round2, ClashBody, ClashCluster, ClashElementRef, ClashFinding, ClashMatrixConfig, ClashReport,
    ClashRule, ClashSummary, IncrementalClashReport, SetFilter,
};
use parry3d_f64::math::{Pose, Vector};
use parry3d_f64::query::{self, PointQuery, Ray, RayCast};
use parry3d_f64::shape::TriMesh;
use rayon::prelude::*;
use rstar::{RTree, RTreeObject, AABB};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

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
    let check_samples =
        |src: &ClashBody, dst: &ClashBody, best_d: &mut f64, best_p: &mut [f64; 3]| {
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

    // 3. Piercing case (e.g. long beam or pipe passing straight through a thin wall:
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

fn classify_severity(clash_type: &str, penetration_mm: f64) -> &'static str {
    let err_thresh = geometry_defaults().hard_clash_error_penetration_mm;
    match clash_type {
        "duplicate" => "critical",
        "containment" => "critical",
        "hard" => {
            if penetration_mm >= 50.0 {
                "critical"
            } else if penetration_mm >= err_thresh {
                "major"
            } else {
                "minor"
            }
        }
        _ => "minor",
    }
}

/// Returns `true` if a finding is a blocking error (`hard` >= 15 mm, `duplicate`, `containment`,
/// or explicit `critical`/`error` severity) vs a non-blocking warning (`clearance` or grazing).
pub fn is_blocking_clash(f: &ClashFinding) -> bool {
    let sev = f.severity.to_ascii_lowercase();
    if sev == "error" || sev == "critical" {
        return true;
    }
    match f.clash_type.as_str() {
        "duplicate" | "containment" => true,
        "hard" => f.penetration_mm >= geometry_defaults().hard_clash_error_penetration_mm,
        _ => false,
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
            exclude: false,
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
        geometry_warnings: Vec::new(),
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
/// construction/MEP joint exclusions, and partitions findings into blocking `errors` vs non-blocking `warnings`.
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
            [
                nb.aabb_min[0] - pad,
                nb.aabb_min[1] - pad,
                nb.aabb_min[2] - pad,
            ],
            [
                nb.aabb_max[0] + pad,
                nb.aabb_max[1] + pad,
                nb.aabb_max[2] + pad,
            ],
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
                [
                    bi.aabb_min[0] - pad,
                    bi.aabb_min[1] - pad,
                    bi.aabb_min[2] - pad,
                ],
                [
                    bi.aabb_max[0] + pad,
                    bi.aabb_max[1] + pad,
                    bi.aabb_max[2] + pad,
                ],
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
        if is_blocking_clash(&f) {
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
        geometry_warnings: Vec::new(),
    }
}

fn severity_rank(s: &str) -> u8 {
    match s.to_ascii_lowercase().as_str() {
        "critical" | "error" => 3,
        "major" => 2,
        _ => 1,
    }
}

pub(crate) fn cluster_findings(findings: &mut [ClashFinding], radius_mm: f64) -> Vec<ClashCluster> {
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
            center_mm: [
                round2(sum[0] / cnt),
                round2(sum[1] / cnt),
                round2(sum[2] / cnt),
            ],
            bbox_min_mm: [round2(mn[0]), round2(mn[1]), round2(mn[2])],
            bbox_max_mm: [round2(mx[0]), round2(mx[1]), round2(mx[2])],
            clash_ids,
            snapshot_path: None,
        });
    }
    clusters
}
