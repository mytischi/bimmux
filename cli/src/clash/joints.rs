//! Smart construction and MEP fitting joint exclusions for BIM clash detection:
//! - Hosted inserts (`door`/`window`/`family_instance` on their `host_sync_key` wall)
//! - Wall–Wall L-corners and T-junctions (never parallel/collinear overlaps or X-crossings)
//! - Beam–Column and Beam–Wall end bearings (never midspan piercings)
//! - MEP explicit connector links (`connectors[*].connected_to`)
//! - MEP–MEP node/fitting joints (elbows, tees, continuations; never duplicates or midspan X-crossings)
//! - Linear MEP–Equipment nozzle connections (never pipes piercing straight through equipment)

use super::geometry_defaults;
use super::types::ClashBody;

pub fn is_mep_kind(kind: &str) -> bool {
    matches!(
        kind,
        "pipe" | "duct" | "cable_tray" | "conduit" | "mep_equipment"
    )
}

fn is_linear_mep_kind(kind: &str) -> bool {
    matches!(kind, "pipe" | "duct" | "cable_tray" | "conduit")
}

fn dist_2d(a: [f64; 2], b: [f64; 2]) -> f64 {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    (dx * dx + dy * dy).sqrt()
}

fn dist_3d(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let dz = b[2] - a[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

fn unit_vec_3d(from: [f64; 3], to: [f64; 3]) -> Option<[f64; 3]> {
    let dx = to[0] - from[0];
    let dy = to[1] - from[1];
    let dz = to[2] - from[2];
    let len = (dx * dx + dy * dy + dz * dz).sqrt();
    if len < 1e-6 {
        return None;
    }
    Some([dx / len, dy / len, dz / len])
}

fn dot_3d(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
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

fn closest_point_on_segment_3d(p: [f64; 3], a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    let abx = b[0] - a[0];
    let aby = b[1] - a[1];
    let abz = b[2] - a[2];
    let len_sq = abx * abx + aby * aby + abz * abz;
    if len_sq < 1e-9 {
        return a;
    }
    let t = (((p[0] - a[0]) * abx + (p[1] - a[1]) * aby + (p[2] - a[2]) * abz) / len_sq)
        .clamp(0.0, 1.0);
    [a[0] + t * abx, a[1] + t * aby, a[2] + t * abz]
}

fn closest_point_on_aabb_2d(p: [f64; 2], mn: [f64; 3], mx: [f64; 3]) -> [f64; 2] {
    [p[0].clamp(mn[0], mx[0]), p[1].clamp(mn[1], mx[1])]
}

fn point_to_aabb_dist_3d(p: [f64; 3], mn: [f64; 3], mx: [f64; 3]) -> f64 {
    let cx = p[0].clamp(mn[0], mx[0]);
    let cy = p[1].clamp(mn[1], mx[1]);
    let cz = p[2].clamp(mn[2], mx[2]);
    dist_3d(p, [cx, cy, cz])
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
    let z_tol = geometry_defaults().flush_z_tolerance_mm.max(1.0);
    let z_overlaps = beam.aabb_min[2] <= support.aabb_max[2] + z_tol
        && support.aabb_min[2] <= beam.aabb_max[2] + z_tol;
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

fn is_mep_tee_one_way(
    stem_p0: [f64; 3],
    stem_p1: [f64; 3],
    cross_q0: [f64; 3],
    cross_q1: [f64; 3],
    tol: f64,
) -> bool {
    let Some(dir_stem) = unit_vec_3d(stem_p0, stem_p1) else {
        return false;
    };
    let Some(dir_cross) = unit_vec_3d(cross_q0, cross_q1) else {
        return false;
    };
    // Reject parallel/collinear overlapping runs
    if dot_3d(dir_stem, dir_cross).abs() >= 0.95 {
        return false;
    }

    for (end_pt, other_pt) in [(stem_p0, stem_p1), (stem_p1, stem_p0)] {
        let c_end = closest_point_on_segment_3d(end_pt, cross_q0, cross_q1);
        if dist_3d(end_pt, c_end) <= tol {
            let c_other = closest_point_on_segment_3d(other_pt, cross_q0, cross_q1);
            if dist_3d(other_pt, c_other) > tol {
                return true;
            }
        }
    }
    false
}

fn is_mep_node_joint(a: &ClashBody, b: &ClashBody) -> bool {
    if a.kind != b.kind || !is_linear_mep_kind(&a.kind) {
        return false;
    }
    let (Some((p0, p1)), Some((q0, q1))) = (a.axis_endpoints, b.axis_endpoints) else {
        return false;
    };
    let tol = a.thickness_mm.max(b.thickness_mm) * 0.65
        + geometry_defaults().mep_node_connect_tolerance_mm;

    // 1. Endpoint-to-endpoint elbow / bend / straight continuation node
    //    Reject coincident duplicates and overlapping collinear runs starting in the same direction.
    let both_same = dist_3d(p0, q0) <= tol && dist_3d(p1, q1) <= tol;
    let both_rev = dist_3d(p0, q1) <= tol && dist_3d(p1, q0) <= tol;
    if !both_same && !both_rev {
        for (pe, p_other) in [(p0, p1), (p1, p0)] {
            for (qe, q_other) in [(q0, q1), (q1, q0)] {
                if dist_3d(pe, qe) <= tol {
                    if let (Some(da), Some(db)) = (unit_vec_3d(pe, p_other), unit_vec_3d(qe, q_other))
                    {
                        if dot_3d(da, db) < 0.95 {
                            return true;
                        }
                    }
                }
            }
        }
    }

    // 2. Branch/Tee junction (one segment's endpoint connects onto the run of the peer segment)
    is_mep_tee_one_way(p0, p1, q0, q1, tol) || is_mep_tee_one_way(q0, q1, p0, p1, tol)
}

fn is_mep_equipment_nozzle(linear: &ClashBody, equip: &ClashBody) -> bool {
    let Some((p0, p1)) = linear.axis_endpoints else {
        return false;
    };
    let tol = linear.thickness_mm * 0.65 + geometry_defaults().mep_node_connect_tolerance_mm;
    let d0 = point_to_aabb_dist_3d(p0, equip.aabb_min, equip.aabb_max);
    let d1 = point_to_aabb_dist_3d(p1, equip.aabb_min, equip.aabb_max);
    // Exactly one endpoint connects at/inside the equipment housing while the run extends away
    (d0 <= tol && d1 > tol) || (d1 <= tol && d0 > tol)
}

/// Detect standard architectural, structural, and MEP fitting/connection joints that
/// should not be flagged as clashes:
/// - Hosted inserts (`door`/`window`/`family_instance` hosted on their `host_sync_key` wall)
/// - Wall–Wall L-corners and T-junctions (never parallel/collinear overlaps or X-crossings)
/// - Beam–Column and Beam–Wall end bearings (never midspan piercings)
/// - MEP explicit connector links (`connectors[*].connected_to`)
/// - MEP–MEP elbow/tee/continuation nodes (never midspan crossings or duplicates)
/// - Linear MEP–Equipment nozzle terminations (never runs piercing straight through equipment)
pub fn is_construction_joint(a: &ClashBody, b: &ClashBody) -> Option<&'static str> {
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

    // 4. MEP-to-MEP explicit connectors, node joints, and equipment nozzles
    //    (MEP vs structural/architectural elements are NEVER excluded here!)
    if is_mep_kind(&a.kind) && is_mep_kind(&b.kind) {
        let explicit_link = (!b.sync_key.is_empty()
            && a.connected_keys
                .iter()
                .any(|k| k.eq_ignore_ascii_case(&b.sync_key)))
            || (!a.sync_key.is_empty()
                && b.connected_keys
                    .iter()
                    .any(|k| k.eq_ignore_ascii_case(&a.sync_key)));
        if explicit_link {
            return Some("mep_connector_link");
        }

        if is_mep_node_joint(a, b) {
            return Some("mep_node_joint");
        }

        if is_linear_mep_kind(&a.kind)
            && b.kind == "mep_equipment"
            && is_mep_equipment_nozzle(a, b)
        {
            return Some("mep_equipment_nozzle");
        }
        if is_linear_mep_kind(&b.kind)
            && a.kind == "mep_equipment"
            && is_mep_equipment_nozzle(b, a)
        {
            return Some("mep_equipment_nozzle");
        }
    }

    None
}

pub(crate) fn is_hosted_pair(a: &ClashBody, b: &ClashBody) -> bool {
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
