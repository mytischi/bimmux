use super::compare::{max_bbox_diff_mm, CoordFrame};
use super::expected_geom::{bboxes_overlap, mesh_bbox};
use super::{RevitElementSnapshot, VerifyOptions};
use bimmux_geom::{
    mesh_is_closed, mesh_signed_volume, subtract_mesh, wall_joined_peers, HostWallInfo, RawMesh,
};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

// ------------------------------------------------------------------
// Joined wall group reconciliation (ARC-141)
// ------------------------------------------------------------------

pub(super) struct JoinedWallRecord<'a> {
    pub(super) sync_key: String,
    pub(super) ir_parts: Vec<RawMesh>,
    pub(super) ir_bbox: [f64; 6],
    pub(super) revit_bbox: [f64; 6],
    pub(super) revit_el: &'a RevitElementSnapshot,
    pub(super) revit_vol: Option<f64>,
    pub(super) had_material_mismatch: bool,
    pub(super) had_room_bounding_mismatch: bool,
    pub(super) passed_strictly: bool,
}

#[derive(Clone, Copy)]
struct WallLocalExtents {
    u_min: f64,
    u_max: f64,
    v_min: f64,
    v_max: f64,
    z_min: f64,
    z_max: f64,
}

fn walls_z_overlap(a: &HostWallInfo, b: &HostWallInfo) -> bool {
    let (a0, a1) = (a.p0[2], a.p0[2] + a.height_mm);
    let (b0, b1) = (b.p0[2], b.p0[2] + b.height_mm);
    a0 < b1 - 1e-3 && b0 < a1 - 1e-3
}

/// True when two straight wall segments cross strictly in mid-span (e.g. X crossing).
fn straight_walls_cross_midspan(a: &HostWallInfo, b: &HostWallInfo) -> bool {
    if a.arc.is_some() || b.arc.is_some() || !walls_z_overlap(a, b) {
        return false;
    }
    let dax = a.p1[0] - a.p0[0];
    let day = a.p1[1] - a.p0[1];
    let dbx = b.p1[0] - b.p0[0];
    let dby = b.p1[1] - b.p0[1];
    let denom = dax * dby - day * dbx;
    if denom.abs() <= 1e-6 * dax.hypot(day) * dbx.hypot(dby) {
        return false;
    }
    let rx = b.p0[0] - a.p0[0];
    let ry = b.p0[1] - a.p0[1];
    let ta = (rx * dby - ry * dbx) / denom;
    let tb = (rx * day - ry * dax) / denom;
    let eps_a = (1.0 / a.len_mm.max(1.0)).min(0.25);
    let eps_b = (1.0 / b.len_mm.max(1.0)).min(0.25);
    ta > eps_a && ta < 1.0 - eps_a && tb > eps_b && tb < 1.0 - eps_b
}

/// True when `wall`'s start (`at_end = false`) or far end (`at_end = true`) joins `other`
/// (either endpoint-to-endpoint or T-stem onto `other`'s interior).
fn wall_end_joins_neighbour(wall: &HostWallInfo, at_end: bool, other: &HostWallInfo) -> bool {
    if !walls_z_overlap(wall, other) || wall.arc.is_some() || other.arc.is_some() {
        return false;
    }
    const JOIN_TOL: f64 = 1.0;
    let node = if at_end {
        [wall.p1[0], wall.p1[1]]
    } else {
        [wall.p0[0], wall.p0[1]]
    };

    // 1. Direct endpoint-to-endpoint meeting
    for op in [[other.p0[0], other.p0[1]], [other.p1[0], other.p1[1]]] {
        if (node[0] - op[0]).hypot(node[1] - op[1]) <= JOIN_TOL {
            return true;
        }
    }

    // 2. Cross-section end overlap (shifted-face L/T nodes, matching wall_joins.rs)
    let w_half = wall.thickness_mm * 0.5;
    let o_half = other.thickness_mm * 0.5;
    let wa0 = [
        node[0] - wall.left_normal_xy[0] * w_half,
        node[1] - wall.left_normal_xy[1] * w_half,
    ];
    let wa1 = [
        node[0] + wall.left_normal_xy[0] * w_half,
        node[1] + wall.left_normal_xy[1] * w_half,
    ];
    for o_end in [false, true] {
        let onode = if o_end {
            [other.p1[0], other.p1[1]]
        } else {
            [other.p0[0], other.p0[1]]
        };
        let ob0 = [
            onode[0] - other.left_normal_xy[0] * o_half,
            onode[1] - other.left_normal_xy[1] * o_half,
        ];
        let ob1 = [
            onode[0] + other.left_normal_xy[0] * o_half,
            onode[1] + other.left_normal_xy[1] * o_half,
        ];
        if segments_intersect_2d_tol(wa0, wa1, ob0, ob1, JOIN_TOL) {
            return true;
        }
    }

    // 3. T-stem: `node` lies on `other`'s interior strip
    let rel_x = node[0] - other.p0[0];
    let rel_y = node[1] - other.p0[1];
    let s = rel_x * other.dir_xy[0] + rel_y * other.dir_xy[1];
    let across = rel_x * other.left_normal_xy[0] + rel_y * other.left_normal_xy[1];
    s > JOIN_TOL && s < other.len_mm - JOIN_TOL && across.abs() <= o_half + JOIN_TOL
}

fn dist_pt_seg_2d(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let abx = b[0] - a[0];
    let aby = b[1] - a[1];
    let l2 = abx * abx + aby * aby;
    if l2 <= 1e-12 {
        return (p[0] - a[0]).hypot(p[1] - a[1]);
    }
    let t = (((p[0] - a[0]) * abx + (p[1] - a[1]) * aby) / l2).clamp(0.0, 1.0);
    (p[0] - (a[0] + abx * t)).hypot(p[1] - (a[1] + aby * t))
}

fn segments_intersect_2d_tol(
    a0: [f64; 2],
    a1: [f64; 2],
    b0: [f64; 2],
    b1: [f64; 2],
    tol: f64,
) -> bool {
    let dax = a1[0] - a0[0];
    let day = a1[1] - a0[1];
    let dbx = b1[0] - b0[0];
    let dby = b1[1] - b0[1];
    let denom = dax * dby - day * dbx;
    if denom.abs() > 1e-9 * dax.hypot(day) * dbx.hypot(dby) {
        let t = ((b0[0] - a0[0]) * dby - (b0[1] - a0[1]) * dbx) / denom;
        let p = [a0[0] + dax * t, a0[1] + day * t];
        return dist_pt_seg_2d(p, a0, a1) <= tol && dist_pt_seg_2d(p, b0, b1) <= tol;
    }
    dist_pt_seg_2d(a0, b0, b1) <= tol
        || dist_pt_seg_2d(a1, b0, b1) <= tol
        || dist_pt_seg_2d(b0, a0, a1) <= tol
        || dist_pt_seg_2d(b1, a0, a1) <= tol
}

/// Exact `(u_out_max, u_in_max)` reach at a joined wall end derived purely from the neighbour's
/// thickness and meeting angle (no guessed constants):
/// - `u_out_max`: farthest a through-wall can extend past the node onto the neighbour's outer face.
/// - `u_in_max`: farthest a butt-stopped wall's nearest corner can retract inside the node to the
///   neighbour's inner face without leaving a gap.
fn joined_end_reaches_mm(wall: &HostWallInfo, neighbour: &HostWallInfo) -> (f64, f64) {
    let sin_t = (wall.dir_xy[0] * neighbour.dir_xy[1] - wall.dir_xy[1] * neighbour.dir_xy[0]).abs();
    if sin_t <= 1e-3 {
        return (0.0, 0.0);
    }
    let cos_t = (wall.dir_xy[0] * neighbour.dir_xy[0] + wall.dir_xy[1] * neighbour.dir_xy[1]).abs();
    let max_cap = (3.0 * wall.thickness_mm.max(neighbour.thickness_mm)).min(wall.len_mm * 0.5);
    let u_out = ((neighbour.thickness_mm * 0.5 + wall.thickness_mm * 0.5 * cos_t) / sin_t)
        .min(max_cap);
    let u_in = ((neighbour.thickness_mm * 0.5 - wall.thickness_mm * 0.5 * cos_t) / sin_t)
        .max(0.0)
        .min(max_cap);
    (u_out, u_in)
}

fn project_points_to_wall_local(
    pts: impl Iterator<Item = [f64; 3]>,
    origin: [f64; 3],
    u_dir: [f64; 2],
    v_dir: [f64; 2],
) -> Option<WallLocalExtents> {
    let mut u_min = f64::INFINITY;
    let mut u_max = f64::NEG_INFINITY;
    let mut v_min = f64::INFINITY;
    let mut v_max = f64::NEG_INFINITY;
    let mut z_min = f64::INFINITY;
    let mut z_max = f64::NEG_INFINITY;
    let mut count = 0usize;
    for p in pts {
        if !p.iter().all(|c| c.is_finite()) {
            continue;
        }
        count += 1;
        let dx = p[0] - origin[0];
        let dy = p[1] - origin[1];
        let u = dx * u_dir[0] + dy * u_dir[1];
        let v = dx * v_dir[0] + dy * v_dir[1];
        u_min = u_min.min(u);
        u_max = u_max.max(u);
        v_min = v_min.min(v);
        v_max = v_max.max(v);
        z_min = z_min.min(p[2]);
        z_max = z_max.max(p[2]);
    }
    (count > 0).then_some(WallLocalExtents {
        u_min,
        u_max,
        v_min,
        v_max,
        z_min,
        z_max,
    })
}

struct WallLocalFrame {
    origin: [f64; 3],
    u_dir: [f64; 2],
    v_dir: [f64; 2],
    len: f64,
}

impl WallLocalFrame {
    fn from_host_wall(hw: &HostWallInfo, frame: &CoordFrame) -> Option<Self> {
        let origin = frame.ir_to_project(hw.p0);
        let end_p = frame.ir_to_project(hw.p1);
        let dx = end_p[0] - origin[0];
        let dy = end_p[1] - origin[1];
        let len = dx.hypot(dy);
        if len <= 1e-6 {
            return None;
        }
        let u_dir = [dx / len, dy / len];
        let v_dir = [-u_dir[1], u_dir[0]];
        Some(Self {
            origin,
            u_dir,
            v_dir,
            len,
        })
    }

    fn contains_point_within(&self, ext: &WallLocalExtents, p: [f64; 3], tol: f64) -> bool {
        let dx = p[0] - self.origin[0];
        let dy = p[1] - self.origin[1];
        let u = dx * self.u_dir[0] + dy * self.u_dir[1];
        let v = dx * self.v_dir[0] + dy * self.v_dir[1];
        u >= ext.u_min - tol
            && u <= ext.u_max + tol
            && v >= ext.v_min - tol
            && v <= ext.v_max + tol
            && p[2] >= ext.z_min - tol
            && p[2] <= ext.z_max + tol
    }
}

struct WallLocalCheck {
    frame: WallLocalFrame,
    ir_ext: WallLocalExtents,
    rev_ext: WallLocalExtents,
}

fn check_wall_invariants(
    key: &str,
    rec: &JoinedWallRecord<'_>,
    host_walls: &HashMap<String, HostWallInfo>,
    peers: &[String],
    frame: &CoordFrame,
    bbox_tol_mm: f64,
) -> Option<WallLocalCheck> {
    if rec.had_material_mismatch || rec.had_room_bounding_mismatch {
        return None;
    }
    let hw = host_walls.get(key)?;
    let local = WallLocalFrame::from_host_wall(hw, frame)?;

    let ir_ext = project_points_to_wall_local(
        rec.ir_parts.iter().flat_map(|m| m.0.iter().copied()),
        local.origin,
        local.u_dir,
        local.v_dir,
    )?;
    let rev_ext = project_points_to_wall_local(
        rec.revit_el
            .vertices
            .as_chunks::<3>()
            .0
            .iter()
            .map(|&p| frame.revit_internal_to_project(p)),
        local.origin,
        local.u_dir,
        local.v_dir,
    )?;

    // 1. Base and top height cannot change at a wall join
    if (rev_ext.z_min - ir_ext.z_min).abs() > bbox_tol_mm
        || (rev_ext.z_max - ir_ext.z_max).abs() > bbox_tol_mm
    {
        return None;
    }

    // 2. Position of both side faces cannot change at a wall join
    if (rev_ext.v_min - ir_ext.v_min).abs() > bbox_tol_mm
        || (rev_ext.v_max - ir_ext.v_max).abs() > bbox_tol_mm
    {
        return None;
    }

    // 3. Start end (u = 0): strict if free, neighbour-derived interval if joined
    let mut start_joined = false;
    let mut start_out = 0.0f64;
    let mut start_in = 0.0f64;
    let mut end_joined = false;
    let mut end_out = 0.0f64;
    let mut end_in = 0.0f64;

    for peer_k in peers {
        let Some(other) = host_walls.get(peer_k) else {
            continue;
        };
        if wall_end_joins_neighbour(hw, false, other) {
            start_joined = true;
            let (ro, ri) = joined_end_reaches_mm(hw, other);
            start_out = start_out.max(ro);
            start_in = start_in.max(ri);
        }
        if wall_end_joins_neighbour(hw, true, other) {
            end_joined = true;
            let (ro, ri) = joined_end_reaches_mm(hw, other);
            end_out = end_out.max(ro);
            end_in = end_in.max(ri);
        }
    }

    if !start_joined {
        if (rev_ext.u_min - ir_ext.u_min).abs() > bbox_tol_mm {
            return None;
        }
    } else {
        let lo = (-start_out).min(ir_ext.u_min) - bbox_tol_mm;
        let hi = start_in.max(ir_ext.u_min) + bbox_tol_mm;
        if rev_ext.u_min < lo || rev_ext.u_min > hi {
            return None;
        }
    }

    // 4. Far end (u = len): strict if free, neighbour-derived interval if joined
    if !end_joined {
        if (rev_ext.u_max - ir_ext.u_max).abs() > bbox_tol_mm {
            return None;
        }
    } else {
        let lo = (local.len - end_in).min(ir_ext.u_max) - bbox_tol_mm;
        let hi = (local.len + end_out).max(ir_ext.u_max) + bbox_tol_mm;
        if rev_ext.u_max < lo || rev_ext.u_max > hi {
            return None;
        }
    }

    Some(WallLocalCheck {
        frame: local,
        ir_ext,
        rev_ext,
    })
}

fn union_bboxes(bboxes: impl Iterator<Item = [f64; 6]>) -> Option<[f64; 6]> {
    let mut mn = [f64::INFINITY; 3];
    let mut mx = [f64::NEG_INFINITY; 3];
    let mut any = false;
    for b in bboxes {
        any = true;
        for k in 0..3 {
            mn[k] = mn[k].min(b[k]);
            mx[k] = mx[k].max(b[k + 3]);
        }
    }
    any.then_some([mn[0], mn[1], mn[2], mx[0], mx[1], mx[2]])
}

/// Exact union volume of closed meshes via pairwise AABB-filtered `subtract_mesh`
/// (handles arbitrary connected joined wall groups without a 64-part cap).
fn compute_group_union_volume(parts: &[RawMesh]) -> Option<f64> {
    if parts.is_empty() {
        return None;
    }
    let mut bboxes: Vec<Option<[f64; 6]>> = Vec::with_capacity(parts.len());
    for m in parts {
        if !mesh_is_closed(m) {
            return None;
        }
        bboxes.push(mesh_bbox(m));
    }
    let mut union_vol = 0.0;
    for i in 0..parts.len() {
        let Some(bi) = bboxes[i] else { continue };
        let mut current = parts[i].clone();
        let mut alive = true;
        for j in 0..i {
            let Some(bj) = bboxes[j] else { continue };
            if !bboxes_overlap(bi, bj) {
                continue;
            }
            match subtract_mesh(&current, &parts[j]) {
                Some(rem) if !rem.0.is_empty() && !rem.1.is_empty() => {
                    current = rem;
                }
                _ => {
                    alive = false;
                    break;
                }
            }
        }
        if alive && mesh_is_closed(&current) {
            union_vol += mesh_signed_volume(&current).abs();
        }
    }
    (union_vol > 1.0).then_some(union_vol)
}

/// Returns the set of original `sync_key`s of walls that differed individually due to join split
/// (mitre vs butt / crossing cut) and pass both per-wall invariants and connected-group checks.
pub(super) fn reconcile_joined_wall_groups(
    host_walls: &HashMap<String, HostWallInfo>,
    records: &HashMap<String, JoinedWallRecord<'_>>,
    frame: &CoordFrame,
    opts: &VerifyOptions,
) -> HashSet<String> {
    // Build full adjacency over ALL straight `join_ends: true` walls in the IR (not only those
    // present in Revit), so a missing wall in a corner breaks the component's completeness check!
    let eligible_keys: Vec<String> = host_walls
        .iter()
        .filter(|(_, hw)| hw.join_ends && !hw.is_curtain && hw.arc.is_none())
        .map(|(k, _)| k.clone())
        .collect();
    let eligible_set: HashSet<&str> = eligible_keys.iter().map(String::as_str).collect();

    let mut adj: HashMap<String, Vec<String>> = HashMap::new();
    for k in &eligible_keys {
        let mut peers: BTreeSet<String> = wall_joined_peers(k, host_walls)
            .into_iter()
            .filter(|p| eligible_set.contains(p.as_str()))
            .collect();
        if let Some(hw) = host_walls.get(k) {
            for other_k in &eligible_keys {
                if other_k == k || peers.contains(other_k) {
                    continue;
                }
                if let Some(ohw) = host_walls.get(other_k) {
                    if straight_walls_cross_midspan(hw, ohw) {
                        peers.insert(other_k.clone());
                    }
                }
            }
        }
        adj.insert(k.clone(), peers.into_iter().collect());
    }

    let mut visited: HashSet<String> = HashSet::new();
    let mut promoted: HashSet<String> = HashSet::new();

    let mut sorted_keys = eligible_keys;
    sorted_keys.sort();

    for start in sorted_keys {
        if !visited.insert(start.clone()) {
            continue;
        }
        let mut comp = Vec::new();
        let mut q = VecDeque::new();
        q.push_back(start);
        while let Some(cur) = q.pop_front() {
            comp.push(cur.clone());
            if let Some(neighbors) = adj.get(&cur) {
                for nb in neighbors {
                    if visited.insert(nb.clone()) {
                        q.push_back(nb.clone());
                    }
                }
            }
        }
        if comp.len() < 2 {
            continue;
        }

        // Every wall in the joined group must be present in Revit with a body.
        if !comp.iter().all(|k| records.contains_key(k)) {
            continue;
        }

        // Only run group reconciliation if at least one wall in the group failed strict per-wall check.
        let failing_in_comp: Vec<&JoinedWallRecord<'_>> = comp
            .iter()
            .filter_map(|k| records.get(k))
            .filter(|r| !r.passed_strictly)
            .collect();
        if failing_in_comp.is_empty() {
            continue;
        }

        // 1. Per-wall invariants on every wall in the group (height, side faces, free ends, joined-end bounds, materials)
        let mut wall_checks: Vec<WallLocalCheck> = Vec::with_capacity(comp.len());
        let mut all_invariants_ok = true;
        for k in &comp {
            let rec = &records[k];
            let peers = adj.get(k).map(Vec::as_slice).unwrap_or(&[]);
            match check_wall_invariants(k, rec, host_walls, peers, frame, opts.bbox_tol_mm) {
                Some(chk) => wall_checks.push(chk),
                None => {
                    all_invariants_ok = false;
                    break;
                }
            }
        }
        if !all_invariants_ok {
            continue;
        }

        // 2. Corner coverage check: every IR vertex must be covered by at least one Revit wall prism
        //    in the group, and vice versa (catches outer corner notches even when AABB & sum of volumes match).
        let ir_covered = comp.iter().all(|k| {
            records[k].ir_parts.iter().all(|m| {
                m.0.iter().all(|&p| {
                    wall_checks
                        .iter()
                        .any(|wc| wc.frame.contains_point_within(&wc.rev_ext, p, opts.bbox_tol_mm))
                })
            })
        });
        if !ir_covered {
            continue;
        }
        let rev_covered = comp.iter().all(|k| {
            records[k]
                .revit_el
                .vertices
                .as_chunks::<3>()
                .0
                .iter()
                .all(|&raw_p| {
                    let p = frame.revit_internal_to_project(raw_p);
                    wall_checks
                        .iter()
                        .any(|wc| wc.frame.contains_point_within(&wc.ir_ext, p, opts.bbox_tol_mm))
                })
        });
        if !rev_covered {
            continue;
        }

        // 3. Overall bounding box of the group within normal bbox tolerance
        let Some(ir_group_bb) = union_bboxes(comp.iter().map(|k| records[k].ir_bbox)) else {
            continue;
        };
        let Some(rev_group_bb) = union_bboxes(comp.iter().map(|k| records[k].revit_bbox)) else {
            continue;
        };
        if max_bbox_diff_mm(ir_group_bb, rev_group_bb) > opts.bbox_tol_mm {
            continue;
        }

        // 4. Group union volume within normal volume tolerance
        let mut all_ir_parts: Vec<RawMesh> = Vec::new();
        let mut all_rev_meshes: Vec<RawMesh> = Vec::new();
        let mut rev_vol_sum = 0.0;
        let mut all_rev_vols = true;
        let mut all_rev_closed = true;
        for k in &comp {
            let rec = &records[k];
            all_ir_parts.extend(rec.ir_parts.iter().cloned());
            match rec.revit_vol {
                Some(v) if v > 1.0 => rev_vol_sum += v,
                _ => {
                    all_rev_vols = false;
                    break;
                }
            }
            if all_rev_closed {
                let verts: Vec<[f64; 3]> = rec
                    .revit_el
                    .vertices
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .map(|&p| frame.revit_internal_to_project(p))
                    .collect();
                let tris: Vec<[u32; 3]> = rec.revit_el.indices.as_chunks::<3>().0.to_vec();
                let rm = (verts, tris);
                if mesh_is_closed(&rm) {
                    all_rev_meshes.push(rm);
                } else {
                    all_rev_closed = false;
                }
            }
        }
        if !all_rev_vols {
            continue;
        }
        let Some(ir_union_vol) = compute_group_union_volume(&all_ir_parts) else {
            continue;
        };
        let group_vol_diff_pct = ((rev_vol_sum - ir_union_vol).abs() / ir_union_vol) * 100.0;
        if group_vol_diff_pct > opts.volume_tol_pct {
            continue;
        }
        if all_rev_closed && all_rev_meshes.len() == comp.len() {
            if let Some(rev_union_vol) = compute_group_union_volume(&all_rev_meshes) {
                let union_diff_pct =
                    ((rev_union_vol - ir_union_vol).abs() / ir_union_vol) * 100.0;
                if union_diff_pct > opts.volume_tol_pct {
                    continue;
                }
            }
        }

        for rec in failing_in_comp {
            promoted.insert(rec.sync_key.clone());
        }
    }

    promoted
}
