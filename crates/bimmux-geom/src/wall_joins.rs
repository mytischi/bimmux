//! ARC-147: Joined wall corner geometry (L, T, X joints, mixed thicknesses, mixed heights,
//! non-joining neighbours, and curved/arc walls) matching BIMCraft `walls.rs` semantics.

use crate::csg::subtract_mesh;
use crate::primitives::{
    arc_wall_subsegment_prism, box_prism_along_segment, extruded_polygon_prism_with_holes,
    ArcParams2d, RawMesh,
};
use crate::v03::{build_wall_with_openings_meshes, HostWallInfo, IrV03Context, WallOpeningBox};
use std::collections::{HashMap, HashSet};

const TOL: f64 = 1.0; // mm, matching BIMCraft walls::TOL
const BVH_LEAF_SIZE: usize = 8;

/// Conservative 2D AABB `[min_x, min_y, max_x, max_y]` expanded by half wall thickness + join tolerance.
fn wall_expanded_aabb(hw: &HostWallInfo) -> [f64; 4] {
    let pad = hw.thickness_mm * 0.5 + TOL + 1.0;
    if let Some(arc) = hw.arc {
        let r_pad = arc.radius + pad;
        [
            arc.center[0] - r_pad,
            arc.center[1] - r_pad,
            arc.center[0] + r_pad,
            arc.center[1] + r_pad,
        ]
    } else {
        [
            hw.p0[0].min(hw.p1[0]) - pad,
            hw.p0[1].min(hw.p1[1]) - pad,
            hw.p0[0].max(hw.p1[0]) + pad,
            hw.p0[1].max(hw.p1[1]) + pad,
        ]
    }
}

#[derive(Clone, Debug)]
struct BvhNode {
    aabb: [f64; 4],
    left: u32,
    right: u32,
    start: u32,
    count: u32,
}

/// Pure-Rust 2D BVH over joinable walls for O(log N) wall-join neighbourhood queries.
#[derive(Clone, Debug, Default)]
pub struct WallJoinIndex {
    entries: Vec<(String, [f64; 4])>,
    nodes: Vec<BvhNode>,
}

impl WallJoinIndex {
    pub fn build(walls: &HashMap<String, HostWallInfo>) -> Self {
        let mut entries: Vec<(String, [f64; 4])> = walls
            .iter()
            .filter(|(_, hw)| hw.join_ends && !hw.is_curtain && hw.profile.is_none())
            .map(|(k, hw)| (k.clone(), wall_expanded_aabb(hw)))
            .collect();
        if entries.is_empty() {
            return Self::default();
        }
        let len = entries.len();
        let mut nodes = Vec::with_capacity(len / 2 + 2);
        Self::build_node(&mut entries, &mut nodes, 0, len);
        Self { entries, nodes }
    }

    fn build_node(
        entries: &mut [(String, [f64; 4])],
        nodes: &mut Vec<BvhNode>,
        start: usize,
        end: usize,
    ) -> u32 {
        let mut aabb = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
        for (_, b) in &entries[start..end] {
            aabb[0] = aabb[0].min(b[0]);
            aabb[1] = aabb[1].min(b[1]);
            aabb[2] = aabb[2].max(b[2]);
            aabb[3] = aabb[3].max(b[3]);
        }
        let node_idx = nodes.len() as u32;
        let count = end - start;
        if count <= BVH_LEAF_SIZE {
            nodes.push(BvhNode {
                aabb,
                left: 0,
                right: 0,
                start: start as u32,
                count: count as u32,
            });
            return node_idx;
        }
        let dx = aabb[2] - aabb[0];
        let dy = aabb[3] - aabb[1];
        let axis = usize::from(dy > dx);
        let mid = count / 2;
        entries[start..end].select_nth_unstable_by(mid, |a, b| {
            let ca = a.1[axis] + a.1[axis + 2];
            let cb = b.1[axis] + b.1[axis + 2];
            ca.total_cmp(&cb)
        });
        nodes.push(BvhNode {
            aabb,
            left: 0,
            right: 0,
            start: 0,
            count: 0,
        });
        let left = Self::build_node(entries, nodes, start, start + mid);
        let right = Self::build_node(entries, nodes, start + mid, end);
        nodes[node_idx as usize].left = left;
        nodes[node_idx as usize].right = right;
        node_idx
    }

    fn query_aabb<'a>(&'a self, q: [f64; 4], out: &mut Vec<&'a str>) {
        if self.nodes.is_empty() {
            return;
        }
        let mut stack: Vec<u32> = Vec::with_capacity(32);
        stack.push(0);
        while let Some(idx) = stack.pop() {
            let n = &self.nodes[idx as usize];
            if n.aabb[2] < q[0] || n.aabb[0] > q[2] || n.aabb[3] < q[1] || n.aabb[1] > q[3] {
                continue;
            }
            if n.count > 0 {
                let s = n.start as usize;
                let e = s + n.count as usize;
                for (k, b) in &self.entries[s..e] {
                    if b[2] >= q[0] && b[0] <= q[2] && b[3] >= q[1] && b[1] <= q[3] {
                        out.push(k.as_str());
                    }
                }
            } else {
                stack.push(n.left);
                stack.push(n.right);
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct P2(f64, f64);

impl P2 {
    #[inline]
    fn add(self, o: P2) -> P2 {
        P2(self.0 + o.0, self.1 + o.1)
    }
    #[inline]
    fn sub(self, o: P2) -> P2 {
        P2(self.0 - o.0, self.1 - o.1)
    }
    #[inline]
    fn scale(self, s: f64) -> P2 {
        P2(self.0 * s, self.1 * s)
    }
    #[inline]
    fn dot(self, o: P2) -> f64 {
        self.0 * o.0 + self.1 * o.1
    }
    #[inline]
    fn cross(self, o: P2) -> f64 {
        self.0 * o.1 - self.1 * o.0
    }
    #[inline]
    fn len(self) -> f64 {
        self.0.hypot(self.1)
    }
    #[inline]
    fn dist(self, o: P2) -> f64 {
        self.sub(o).len()
    }
    #[inline]
    fn perp(self) -> P2 {
        P2(-self.1, self.0)
    }
    #[inline]
    fn arr(self) -> [f64; 2] {
        [self.0, self.1]
    }
}

fn line_intersection(a0: P2, a1: P2, b0: P2, b1: P2) -> Option<P2> {
    let da = a1.sub(a0);
    let db = b1.sub(b0);
    let denom = da.cross(db);
    if denom.abs() <= 1e-9 * da.len() * db.len() {
        return None;
    }
    let t = b0.sub(a0).cross(db) / denom;
    if !t.is_finite() {
        return None;
    }
    Some(a0.add(da.scale(t)))
}

fn dist_to_segment(p: P2, a: P2, b: P2) -> f64 {
    let ab = b.sub(a);
    let l2 = ab.dot(ab);
    if l2 <= 1e-12 {
        return p.dist(a);
    }
    let t = (p.sub(a).dot(ab) / l2).clamp(0.0, 1.0);
    p.dist(a.add(ab.scale(t)))
}

#[derive(Clone, Copy)]
struct WallAxis {
    start: P2,
    dir: P2,
    len: f64,
    arc: Option<ArcParams2d>,
}

impl WallAxis {
    fn of(hw: &HostWallInfo) -> Self {
        let start = P2(hw.p0[0], hw.p0[1]);
        Self {
            start,
            dir: P2(hw.dir_xy[0], hw.dir_xy[1]),
            len: hw.len_mm,
            arc: hw.arc,
        }
    }

    fn tangent(&self, s: f64) -> P2 {
        if let Some(arc) = self.arc {
            let t = (s / self.len.max(1e-9)).clamp(0.0, 1.0);
            let tg = arc.tangent_at_t(t);
            P2(tg[0], tg[1])
        } else {
            self.dir
        }
    }

    /// Point `s` mm along the axis, `off` mm to its left (exterior side).
    fn at(&self, s: f64, off: f64) -> P2 {
        if let Some(arc) = self.arc {
            let t = (s / self.len.max(1e-9)).clamp(0.0, 1.0);
            let a = arc.start_ang + arc.sweep * t;
            // Turning CCW (sweep > 0), left is toward centre (r - off); CW (sweep < 0), left is outward (r + off).
            let r_eff = arc.radius - arc.sweep.signum() * off;
            P2(
                arc.center[0] + r_eff * a.cos(),
                arc.center[1] + r_eff * a.sin(),
            )
        } else {
            self.start
                .add(self.dir.scale(s))
                .add(self.dir.perp().scale(off))
        }
    }

    /// Project point `p` onto the axis -> `(along_s_clamped, left_offset)`.
    fn project(&self, p: P2) -> (f64, f64) {
        if let Some(arc) = self.arc {
            let t = arc.parameter_for_point(p.arr()).clamp(0.0, 1.0);
            let s = t * self.len;
            let r_p = p.dist(P2(arc.center[0], arc.center[1]));
            let across = arc.sweep.signum() * (arc.radius - r_p);
            (s, across)
        } else {
            let rel = p.sub(self.start);
            let s = rel.dot(self.dir).clamp(0.0, self.len);
            let across = rel.dot(self.dir.perp());
            (s, across)
        }
    }

    fn distance_to_offset(&self, p: P2, off: f64) -> f64 {
        let (s, _) = self.project(p);
        p.dist(self.at(s, off))
    }

    fn points(&self, s0: f64, s1: f64, off: f64) -> Vec<P2> {
        let n = if let Some(arc) = self.arc {
            let step = (2.0 * (1.0 - 1.0 / arc.radius.max(2.0)).acos()).min(5f64.to_radians());
            ((s1 - s0).abs() / arc.radius.max(1.0) / step)
                .ceil()
                .clamp(1.0, 720.0) as usize
        } else {
            1
        };
        (0..=n)
            .map(|i| self.at(s0 + (s1 - s0) * (i as f64 / n as f64), off))
            .collect()
    }
}

#[derive(Clone)]
struct Arm<'a> {
    key: &'a str,
    at_end: bool,
    mine: bool,
    way: P2,
    ccw: P2,
    cw: P2,
    centre: P2,
    thick: f64,
}

fn wall_z_range(hw: &HostWallInfo) -> (f64, f64) {
    (hw.p0[2], hw.p0[2] + hw.height_mm)
}

fn stacked(a: &HostWallInfo, b: &HostWallInfo) -> bool {
    let (a0, a1) = wall_z_range(a);
    let (b0, b1) = wall_z_range(b);
    a0 < b1 - 1e-3 && b0 < a1 - 1e-3
}

fn arm_at<'a>(key: &'a str, hw: &HostWallInfo, at_end: bool, mine: bool) -> Arm<'a> {
    let axis = WallAxis::of(hw);
    let half = hw.thickness_mm * 0.5;
    let (ext, int) = (half, -half);
    let s = if at_end { axis.len } else { 0.0 };
    let t = axis.tangent(s);
    let (way, ccw, cw) = if at_end {
        (t.scale(-1.0), int, ext)
    } else {
        (t, ext, int)
    };
    Arm {
        key,
        at_end,
        mine,
        way,
        ccw: axis.at(s, ccw),
        cw: axis.at(s, cw),
        centre: axis.at(s, 0.0),
        thick: hw.thickness_mm,
    }
}

fn end_across(hw: &HostWallInfo, at_end: bool) -> (P2, P2) {
    let ax = WallAxis::of(hw);
    let s = if at_end { ax.len } else { 0.0 };
    let half = hw.thickness_mm * 0.5;
    (ax.at(s, -half), ax.at(s, half))
}

fn ends_meet(w: &HostWallInfo, at_end: bool, o: &HostWallInfo, o_end: bool) -> bool {
    let p = if at_end {
        P2(w.p1[0], w.p1[1])
    } else {
        P2(w.p0[0], w.p0[1])
    };
    let q = if o_end {
        P2(o.p1[0], o.p1[1])
    } else {
        P2(o.p0[0], o.p0[1])
    };
    if p.dist(q) <= TOL {
        return true;
    }
    let ((a0, a1), (b0, b1)) = (end_across(w, at_end), end_across(o, o_end));
    let on = |c: P2, (x, y): (P2, P2)| dist_to_segment(c, x, y) <= TOL;
    match line_intersection(a0, a1, b0, b1) {
        Some(c) => on(c, (a0, a1)) && on(c, (b0, b1)),
        None => {
            let aw = WallAxis::of(w);
            let ao = WallAxis::of(o);
            let tw = aw.tangent(if at_end { aw.len } else { 0.0 });
            let to = ao.tangent(if o_end { ao.len } else { 0.0 });
            let lw = if at_end { tw.scale(-1.0) } else { tw };
            let lo = if o_end { to.scale(-1.0) } else { to };
            lw.dot(lo) < 0.0
                && (on(a0.add(a1).scale(0.5), (b0, b1)) || on(b0.add(b1).scale(0.5), (a0, a1)))
        }
    }
}

fn collect_arms<'a>(
    wall_key: &'a str,
    hw: &HostWallInfo,
    at_end: bool,
    walls: &'a HashMap<String, HostWallInfo>,
    index: Option<&'a WallJoinIndex>,
    keep: &impl Fn(&HostWallInfo) -> bool,
) -> (Vec<Arm<'a>>, bool) {
    let mut arms = vec![arm_at(wall_key, hw, at_end, true)];
    if !hw.join_ends || hw.is_curtain || hw.profile.is_some() {
        return (arms, false);
    }
    let node = if at_end {
        P2(hw.p1[0], hw.p1[1])
    } else {
        P2(hw.p0[0], hw.p0[1])
    };
    let mut through = false;

    let mut check_other = |other_key: &'a str, o: &'a HostWallInfo| {
        if other_key == wall_key {
            return;
        }
        if !o.join_ends || o.is_curtain || o.profile.is_some() || !keep(o) || !stacked(hw, o) {
            return;
        }
        if ends_meet(hw, at_end, o, false) {
            arms.push(arm_at(other_key, o, false, false));
        } else if ends_meet(hw, at_end, o, true) {
            arms.push(arm_at(other_key, o, true, false));
        } else {
            let ax = WallAxis::of(o);
            let (s, across) = ax.project(node);
            let half = o.thickness_mm * 0.5;
            if s > TOL
                && s < ax.len - TOL
                && across >= -half - TOL
                && across <= half + TOL
                && ax.distance_to_offset(node, across) <= TOL
            {
                let t = ax.tangent(s);
                let e = ax.at(s, half);
                let i = ax.at(s, -half);
                let c = ax.at(s, 0.0);
                arms.push(Arm {
                    key: other_key,
                    at_end: false,
                    mine: false,
                    way: t,
                    ccw: e,
                    cw: i,
                    centre: c,
                    thick: o.thickness_mm,
                });
                arms.push(Arm {
                    key: other_key,
                    at_end: false,
                    mine: false,
                    way: t.scale(-1.0),
                    ccw: i,
                    cw: e,
                    centre: c,
                    thick: o.thickness_mm,
                });
                through = true;
            }
        }
    };

    if let Some(idx) = index {
        let q_pad = hw.thickness_mm * 0.5 + TOL + 1.0;
        let q = [
            node.0 - q_pad,
            node.1 - q_pad,
            node.0 + q_pad,
            node.1 + q_pad,
        ];
        let mut cands: Vec<&'a str> = Vec::new();
        idx.query_aabb(q, &mut cands);
        for other_key in cands {
            if let Some(o) = walls.get(other_key) {
                check_other(other_key, o);
            }
        }
    } else {
        for (other_key, o) in walls {
            check_other(other_key.as_str(), o);
        }
    }

    arms.sort_by(|a, b| {
        a.way
            .1
            .atan2(a.way.0)
            .total_cmp(&b.way.1.atan2(b.way.0))
            .then_with(|| a.key.cmp(b.key))
    });
    (arms, through)
}

fn end_cap(
    wall_key: &str,
    hw: &HostWallInfo,
    at_end: bool,
    walls: &HashMap<String, HostWallInfo>,
    index: Option<&WallJoinIndex>,
    keep: &impl Fn(&HostWallInfo) -> bool,
) -> Vec<P2> {
    let (arms, through) = collect_arms(wall_key, hw, at_end, walls, index, keep);
    let n = arms.len();
    let Some(i) = arms.iter().position(|a| a.mine) else {
        return Vec::new();
    };
    let me = &arms[i];
    if n < 2 {
        return vec![me.cw, me.ccw];
    }
    let prev = &arms[(i + n - 1) % n];
    let next = &arms[(i + 1) % n];
    let node = if at_end {
        P2(hw.p1[0], hw.p1[1])
    } else {
        P2(hw.p0[0], hw.p0[1])
    };
    let max_thick = arms.iter().map(|a| a.thick).fold(0.0f64, f64::max);
    let half_shortest = arms
        .iter()
        .filter_map(|a| {
            if a.mine {
                Some(hw.len_mm * 0.5)
            } else {
                walls.get(a.key).map(|o| o.len_mm * 0.5)
            }
        })
        .fold(f64::INFINITY, f64::min);

    // If meeting walls' centrelines do not end at the exact same point (e.g. shifted from exterior face),
    // compute the hub where adjacent centrelines cross.
    let apart = !through
        && arms.iter().any(|a| {
            !a.mine
                && walls.get(a.key).is_some_and(|o| {
                    let op = if a.at_end {
                        P2(o.p1[0], o.p1[1])
                    } else {
                        P2(o.p0[0], o.p0[1])
                    };
                    op.dist(node) > TOL
                })
        });
    let hub = if apart {
        let reach = 3.0 * max_thick;
        let pairs = if n > 2 { n } else { 1 };
        let crossings: Vec<P2> = (0..pairs)
            .filter_map(|k| {
                let (a, b) = (&arms[k], &arms[(k + 1) % n]);
                if a.key != b.key || a.at_end != b.at_end {
                    line_intersection(a.centre, a.centre.add(a.way), b.centre, b.centre.add(b.way))
                } else {
                    None
                }
            })
            .filter(|c| c.dist(node) <= reach)
            .collect();
        if crossings.is_empty() {
            me.centre
        } else {
            let sum = crossings
                .iter()
                .fold(P2(0.0, 0.0), |acc, &c| acc.add(c));
            sum.scale(1.0 / crossings.len() as f64)
        }
    } else {
        node
    };

    let limit = if through {
        (5.0 * max_thick).max(half_shortest)
    } else {
        max_thick
    };

    let meet = |face: P2, other: P2, other_way: P2| -> P2 {
        line_intersection(face, face.add(me.way), other, other.add(other_way))
            .filter(|c| c.sub(hub).dot(me.way).abs() <= limit + 1e-6)
            .unwrap_or(face)
    };
    let cw = meet(me.cw, prev.ccw, prev.way);
    let ccw = meet(me.ccw, next.cw, next.way);
    if through {
        vec![cw, ccw]
    } else {
        vec![cw, hub, ccw]
    }
}

fn cap_at_z(
    wall_key: &str,
    hw: &HostWallInfo,
    at_end: bool,
    walls: &HashMap<String, HostWallInfo>,
    index: Option<&WallJoinIndex>,
    standing_z: f64,
) -> Vec<P2> {
    let stands = |o: &HostWallInfo| {
        let (b, t) = wall_z_range(o);
        b <= standing_z + 1e-6 && standing_z < t - 1e-6
    };
    let (all_arms, _) = collect_arms(wall_key, hw, at_end, walls, index, &|_| true);
    let missing = all_arms
        .iter()
        .filter(|a| !a.mine && !walls.get(a.key).is_some_and(stands))
        .count();
    let full = end_cap(wall_key, hw, at_end, walls, index, &|_| true);
    if missing == 0 {
        return full;
    }
    let here = all_arms
        .iter()
        .filter(|a| a.mine || walls.get(a.key).is_some_and(stands))
        .count();
    if here >= 2 {
        return end_cap(wall_key, hw, at_end, walls, index, &stands);
    }
    // Free above/below a shorter joined neighbour: close square out to the farthest the full corner reached.
    let me = arm_at(wall_key, hw, at_end, true);
    let reach = full
        .iter()
        .map(|p| p.sub(me.centre).dot(me.way))
        .fold(f64::INFINITY, f64::min);
    let reach = if reach.is_finite() { reach } else { 0.0 };
    vec![me.cw.add(me.way.scale(reach)), me.ccw.add(me.way.scale(reach))]
}

fn cap_heights(
    wall_key: &str,
    hw: &HostWallInfo,
    walls: &HashMap<String, HostWallInfo>,
    index: Option<&WallJoinIndex>,
) -> Vec<f64> {
    if !hw.join_ends || hw.is_curtain || hw.profile.is_some() {
        return Vec::new();
    }
    let (lo, hi) = wall_z_range(hw);
    let mut zs = Vec::new();
    for at_end in [false, true] {
        let (arms, _) = collect_arms(wall_key, hw, at_end, walls, index, &|_| true);
        for a in arms.iter().filter(|a| !a.mine) {
            let Some(o) = walls.get(a.key) else {
                continue;
            };
            let (ob, ot) = wall_z_range(o);
            for z in [ob, ot] {
                if z.is_finite() && z > lo + TOL && z < hi - TOL {
                    zs.push(z);
                }
            }
        }
    }
    zs.sort_by(f64::total_cmp);
    zs.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
    zs
}

fn outline_at_z(
    wall_key: &str,
    hw: &HostWallInfo,
    walls: &HashMap<String, HostWallInfo>,
    index: Option<&WallJoinIndex>,
    standing_z: f64,
) -> Vec<[f64; 2]> {
    let axis = WallAxis::of(hw);
    let half = hw.thickness_mm * 0.5;
    let between = |pts: Vec<P2>| {
        let n = pts.len();
        pts.into_iter().skip(1).take(n.saturating_sub(2))
    };
    let mut ring = cap_at_z(wall_key, hw, false, walls, index, standing_z);
    ring.extend(between(axis.points(0.0, axis.len, half)));
    ring.extend(cap_at_z(wall_key, hw, true, walls, index, standing_z));
    ring.extend(between(axis.points(axis.len, 0.0, -half)));
    ring.dedup_by(|a, b| a.dist(*b) < 1e-6);
    if ring.len() >= 2 && ring.first().unwrap().dist(*ring.last().unwrap()) < 1e-6 {
        ring.pop();
    }
    ring.into_iter().map(P2::arr).collect()
}

fn wall_joined_peers_impl(
    wall_key: &str,
    walls: &HashMap<String, HostWallInfo>,
    index: Option<&WallJoinIndex>,
) -> Vec<String> {
    let key_low = wall_key.trim().to_lowercase();
    let Some(hw) = walls.get(&key_low) else {
        return Vec::new();
    };
    if !hw.join_ends || hw.is_curtain || hw.profile.is_some() {
        return Vec::new();
    }
    let mut peers: HashSet<String> = HashSet::new();
    for at_end in [false, true] {
        let (arms, _) = collect_arms(&key_low, hw, at_end, walls, index, &|_| true);
        for a in arms {
            if !a.mine {
                peers.insert(a.key.to_string());
            }
        }
    }
    // Also detect stem walls ending on this wall (symmetry for clash/gap exclusions)
    let mut check_stem = |other_key: &str, o: &HostWallInfo| {
        if other_key == key_low
            || !o.join_ends
            || o.is_curtain
            || o.profile.is_some()
            || !stacked(hw, o)
        {
            return;
        }
        if peers.contains(other_key) {
            return;
        }
        for at_end in [false, true] {
            let (arms, _) = collect_arms(other_key, o, at_end, walls, index, &|_| true);
            if arms.iter().any(|a| !a.mine && a.key == key_low) {
                peers.insert(other_key.to_string());
                break;
            }
        }
    };
    if let Some(idx) = index {
        let q = wall_expanded_aabb(hw);
        let mut cands: Vec<&str> = Vec::new();
        idx.query_aabb(q, &mut cands);
        for other_key in cands {
            if let Some(o) = walls.get(other_key) {
                check_stem(other_key, o);
            }
        }
    } else {
        for (other_key, o) in walls {
            check_stem(other_key.as_str(), o);
        }
    }
    let mut out: Vec<String> = peers.into_iter().collect();
    out.sort();
    out
}

/// Return the lowercase `sync_key`s of all walls physically joined to `wall_key` at either end,
/// plus walls whose end terminates on `wall_key` (T-junction stems).
pub fn wall_joined_peers(
    wall_key: &str,
    walls: &HashMap<String, HostWallInfo>,
) -> Vec<String> {
    wall_joined_peers_impl(wall_key, walls, None)
}

/// O(log N) version of `wall_joined_peers` backed by `IrV03Context::wall_join_index`.
pub fn wall_joined_peers_indexed(wall_key: &str, ctx: &IrV03Context) -> Vec<String> {
    wall_joined_peers_impl(wall_key, &ctx.host_walls, Some(&ctx.wall_join_index))
}

fn build_opening_void_mesh(hw: &HostWallInfo, op: &WallOpeningBox) -> Option<RawMesh> {
    let pad_t = hw.thickness_mm + 100.0;
    let z0 = hw.p0[2] + op.z_min;
    let z1 = hw.p0[2] + op.z_max;
    if let Some(arc) = hw.arc {
        let total_len = hw.len_mm.max(1e-6);
        return arc_wall_subsegment_prism(
            &arc,
            hw.p0[2],
            op.u_min / total_len,
            op.u_max / total_len,
            pad_t,
            op.z_min,
            op.z_max,
        );
    }
    let p0 = [
        hw.p0[0] + hw.dir_xy[0] * op.u_min,
        hw.p0[1] + hw.dir_xy[1] * op.u_min,
        z0,
    ];
    let p1 = [
        hw.p0[0] + hw.dir_xy[0] * op.u_max,
        hw.p0[1] + hw.dir_xy[1] * op.u_max,
        z0,
    ];
    box_prism_along_segment(p0, p1, pad_t, 0.0, z1 - z0)
}

fn build_joined_wall_meshes_impl(
    wall_key: &str,
    hw: &HostWallInfo,
    walls: &HashMap<String, HostWallInfo>,
    index: Option<&WallJoinIndex>,
    openings: &[WallOpeningBox],
) -> Option<Vec<RawMesh>> {
    if !hw.join_ends || hw.is_curtain || hw.profile.is_some() {
        return None;
    }
    let key_low = wall_key.trim().to_lowercase();
    let has_start_join = collect_arms(&key_low, hw, false, walls, index, &|_| true)
        .0
        .iter()
        .any(|a| !a.mine);
    let has_end_join = collect_arms(&key_low, hw, true, walls, index, &|_| true)
        .0
        .iter()
        .any(|a| !a.mine);
    if !has_start_join && !has_end_join {
        return None;
    }

    let (z_base, z_top) = wall_z_range(hw);
    if z_top - z_base < 1e-3 {
        return None;
    }

    let splits = cap_heights(&key_low, hw, walls, index);
    let mut z_stops = Vec::with_capacity(splits.len() + 2);
    z_stops.push(z_base);
    z_stops.extend(splits);
    z_stops.push(z_top);

    let mut meshes = Vec::new();
    for win in z_stops.windows(2) {
        let (zb, zt) = (win[0], win[1]);
        if zt - zb < 1e-3 {
            continue;
        }
        let mid_z = 0.5 * (zb + zt);
        let ring = outline_at_z(&key_low, hw, walls, index, mid_z);
        if ring.len() < 3 {
            continue;
        }
        let Some(mut prism) = extruded_polygon_prism_with_holes(&ring, &[], zb, zt) else {
            continue;
        };
        let mut alive = true;
        for op in openings {
            let op_z0 = z_base + op.z_min;
            let op_z1 = z_base + op.z_max;
            if op_z1 <= zb + 1e-3 || op_z0 >= zt - 1e-3 {
                continue;
            }
            if let Some(void_m) = build_opening_void_mesh(hw, op) {
                match subtract_mesh(&prism, &void_m) {
                    Some(cut) => prism = cut,
                    None => {
                        alive = false;
                        break;
                    }
                }
            }
        }
        if alive {
            meshes.push(prism);
        }
    }
    Some(meshes)
}

/// Build joined wall meshes when `hw.join_ends` is true and at least one end joins a neighbour.
/// Returns `None` if the wall is unjoined (so callers preserve exact legacy unjoined geometry).
pub fn build_joined_wall_meshes(
    wall_key: &str,
    hw: &HostWallInfo,
    walls: &HashMap<String, HostWallInfo>,
    openings: &[WallOpeningBox],
) -> Option<Vec<RawMesh>> {
    build_joined_wall_meshes_impl(wall_key, hw, walls, None, openings)
}

/// Shared plain-wall geometry builder used by viewer (`bpv1`), `bimmux-clash`, and `bimmux-bimcraft --verify`.
/// Handles joined ends (`join_ends: true`), hosted openings (doors/windows/`kind: "opening"`), and straight or arc walls.
pub fn build_plain_wall_meshes(
    wall_key: &str,
    hw: &HostWallInfo,
    ctx: &IrV03Context,
) -> Vec<RawMesh> {
    let sk_lower = wall_key.trim().to_lowercase();
    let ops: &[WallOpeningBox] = ctx
        .wall_openings
        .get(&sk_lower)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let body: Vec<RawMesh> = if hw.profile.is_some() {
        build_wall_with_openings_meshes(hw, ops)
    } else if let Some(joined) =
        build_joined_wall_meshes_impl(&sk_lower, hw, &ctx.host_walls, Some(&ctx.wall_join_index), ops)
    {
        joined
    } else if !ops.is_empty() {
        build_wall_with_openings_meshes(hw, ops)
    } else if let Some(arc) = hw.arc {
        arc_wall_subsegment_prism(&arc, hw.p0[2], 0.0, 1.0, hw.thickness_mm, 0.0, hw.height_mm)
            .into_iter()
            .collect()
    } else {
        box_prism_along_segment(hw.p0, hw.p1, hw.thickness_mm, 0.0, hw.height_mm)
            .into_iter()
            .collect()
    };

    crate::primitives::apply_wall_sweeps_to_meshes(body, hw, ops)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::csg::{mesh_is_closed, mesh_signed_volume};
    use serde_json::json;

    fn mesh_bbox(meshes: &[RawMesh]) -> [f64; 6] {
        let mut mn = [f64::INFINITY; 3];
        let mut mx = [f64::NEG_INFINITY; 3];
        for (vs, _) in meshes {
            for v in vs {
                for k in 0..3 {
                    mn[k] = mn[k].min(v[k]);
                    mx[k] = mx[k].max(v[k]);
                }
            }
        }
        [mn[0], mn[1], mn[2], mx[0], mx[1], mx[2]]
    }

    #[test]
    fn arc147_rectangle_mitred_corners_match_exact_bbox_and_volume() {
        let doc = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "sync_key": "w0", "kind": "wall", "thickness_mm": 200.0, "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [6000.0, 0.0, 0.0] } },
                { "sync_key": "w1", "kind": "wall", "thickness_mm": 200.0, "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [6000.0, 0.0, 0.0], "end": [6000.0, 4000.0, 0.0] } },
                { "sync_key": "w2", "kind": "wall", "thickness_mm": 200.0, "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [6000.0, 4000.0, 0.0], "end": [0.0, 4000.0, 0.0] } },
                { "sync_key": "w3", "kind": "wall", "thickness_mm": 200.0, "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [0.0, 4000.0, 0.0], "end": [0.0, 0.0, 0.0] } }
            ]
        });
        let lvl_z = HashMap::new();
        let ctx = IrV03Context::from_doc(&doc, 1.0, &lvl_z);

        let m0 = build_plain_wall_meshes("w0", &ctx.host_walls["w0"], &ctx);
        assert_eq!(m0.len(), 1);
        assert!(mesh_is_closed(&m0[0]));
        let bb0 = mesh_bbox(&m0);
        // Mitred outer corners extend 100 mm past both endpoints!
        assert!((bb0[0] - (-100.0)).abs() < 1e-3, "min_x={}", bb0[0]);
        assert!((bb0[3] - 6100.0).abs() < 1e-3, "max_x={}", bb0[3]);
        assert!((bb0[1] - (-100.0)).abs() < 1e-3, "min_y={}", bb0[1]);
        assert!((bb0[4] - 100.0).abs() < 1e-3, "max_y={}", bb0[4]);
        let v0 = mesh_signed_volume(&m0[0]);
        assert!((v0 - 6000.0 * 200.0 * 3000.0).abs() < 10.0, "v0={v0}");

        // Total volume of all 4 walls equals exact perimeter * thickness * height
        let total_vol: f64 = ["w0", "w1", "w2", "w3"]
            .iter()
            .map(|k| {
                let ms = build_plain_wall_meshes(k, &ctx.host_walls[*k], &ctx);
                ms.iter().map(mesh_signed_volume).sum::<f64>()
            })
            .sum();
        let expected_total = (6200.0 * 4200.0 - 5800.0 * 3800.0) * 3000.0;
        assert!(
            (total_vol - expected_total).abs() / expected_total < 1e-6,
            "total_vol={total_vol} exp={expected_total}"
        );
    }

    #[test]
    fn arc147_t_joint_x_joint_mixed_thickness_mixed_height_and_non_joining_neighbour() {
        // 1. T-joint: through-wall 300 mm thick along X, stem wall 200 mm thick ending on its centerline
        let doc_t = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "sync_key": "through", "kind": "wall", "thickness_mm": 300.0, "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [6000.0, 0.0, 0.0] } },
                { "sync_key": "stem", "kind": "wall", "thickness_mm": 200.0, "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [3000.0, 0.0, 0.0], "end": [3000.0, 3000.0, 0.0] } }
            ]
        });
        let ctx_t = IrV03Context::from_doc(&doc_t, 1.0, &HashMap::new());
        let stem_m = build_plain_wall_meshes("stem", &ctx_t.host_walls["stem"], &ctx_t);
        assert_eq!(stem_m.len(), 1);
        assert!(mesh_is_closed(&stem_m[0]));
        let stem_bb = mesh_bbox(&stem_m);
        // Stem trimmed back to through-wall's +Y face at y = +150 mm
        assert!((stem_bb[1] - 150.0).abs() < 1e-3, "stem min_y={}", stem_bb[1]);
        assert!((stem_bb[4] - 3000.0).abs() < 1e-3, "stem max_y={}", stem_bb[4]);
        let stem_vol = mesh_signed_volume(&stem_m[0]);
        assert!((stem_vol - 2850.0 * 200.0 * 3000.0).abs() < 10.0, "stem_vol={stem_vol}");

        // 2. X-joint (4-way node) with mixed thicknesses (300 mm E-W, 200 mm N-S)
        let doc_x = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "sync_key": "e", "kind": "wall", "thickness_mm": 300.0, "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [2000.0, 0.0, 0.0] } },
                { "sync_key": "w", "kind": "wall", "thickness_mm": 300.0, "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [-2000.0, 0.0, 0.0] } },
                { "sync_key": "n", "kind": "wall", "thickness_mm": 200.0, "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [0.0, 2000.0, 0.0] } },
                { "sync_key": "s", "kind": "wall", "thickness_mm": 200.0, "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [0.0, -2000.0, 0.0] } }
            ]
        });
        let ctx_x = IrV03Context::from_doc(&doc_x, 1.0, &HashMap::new());
        let x_vol: f64 = ["e", "w", "n", "s"]
            .iter()
            .map(|k| {
                let ms = build_plain_wall_meshes(k, &ctx_x.host_walls[*k], &ctx_x);
                assert!(ms.iter().all(mesh_is_closed));
                ms.iter().map(mesh_signed_volume).sum::<f64>()
            })
            .sum();
        // Exact union area of 4000x300 + 4000x200 - 300x200 = 1_940_000 mm^2 * 3000 mm
        let exp_x = (4000.0 * 300.0 + 4000.0 * 200.0 - 300.0 * 200.0) * 3000.0;
        assert!((x_vol - exp_x).abs() / exp_x < 1e-6, "x_vol={x_vol} exp={exp_x}");

        // 3. Mixed heights: tall wall (3000) meeting short wall (1200) -> 2 bands on tall wall
        let doc_h = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "sync_key": "tall", "kind": "wall", "thickness_mm": 200.0, "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [3000.0, 0.0, 0.0] } },
                { "sync_key": "short", "kind": "wall", "thickness_mm": 200.0, "height": 1200.0, "join_ends": true, "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [0.0, 3000.0, 0.0] } }
            ]
        });
        let ctx_h = IrV03Context::from_doc(&doc_h, 1.0, &HashMap::new());
        let tall_m = build_plain_wall_meshes("tall", &ctx_h.host_walls["tall"], &ctx_h);
        assert_eq!(tall_m.len(), 2, "tall wall splits into mitred lower band + square upper band");
        assert!(tall_m.iter().all(mesh_is_closed));
        // Lower band [0..1200]: mitred avg len 3000 -> 3000*200*1200 = 720M
        // Upper band [1200..3000]: square extended out to x=-100 (len 3100) -> 3100*200*1800 = 1116M
        let tall_vol: f64 = tall_m.iter().map(mesh_signed_volume).sum();
        let exp_tall = 3000.0 * 200.0 * 1200.0 + 3100.0 * 200.0 * 1800.0;
        assert!((tall_vol - exp_tall).abs() / exp_tall < 1e-6, "tall_vol={tall_vol} exp={exp_tall}");

        // 4. Neighbour refusing to join (no join_ends) -> neither wall is mitred
        let doc_no = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "sync_key": "a", "kind": "wall", "thickness_mm": 200.0, "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [3000.0, 0.0, 0.0] } },
                { "sync_key": "b", "kind": "wall", "thickness_mm": 200.0, "height": 3000.0, "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [0.0, 3000.0, 0.0] } }
            ]
        });
        let ctx_no = IrV03Context::from_doc(&doc_no, 1.0, &HashMap::new());
        let ma = build_plain_wall_meshes("a", &ctx_no.host_walls["a"], &ctx_no);
        let bba = mesh_bbox(&ma);
        assert!((bba[0] - 0.0).abs() < 1e-3, "unjoined neighbour must keep min_x=0, got {}", bba[0]);
    }

    #[test]
    fn arc166_wall_join_index_matches_full_scan_for_l_t_x_and_arc_walls() {
        let doc = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "sync_key": "through", "kind": "wall", "thickness_mm": 300.0, "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [6000.0, 0.0, 0.0] } },
                { "sync_key": "stem", "kind": "wall", "thickness_mm": 200.0, "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [3000.0, 0.0, 0.0], "end": [3000.0, 3000.0, 0.0] } },
                { "sync_key": "east", "kind": "wall", "thickness_mm": 250.0, "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [6000.0, 0.0, 0.0], "end": [6000.0, 4000.0, 0.0] } },
                { "sync_key": "far", "kind": "wall", "thickness_mm": 200.0, "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [50000.0, 50000.0, 0.0], "end": [53000.0, 50000.0, 0.0] } },
                { "sync_key": "arc_w", "kind": "wall", "thickness_mm": 200.0, "height": 3000.0, "join_ends": true, "curve": { "type": "arc", "start": [6000.0, 4000.0, 0.0], "mid": [4500.0, 5500.0, 0.0], "end": [3000.0, 4000.0, 0.0] } }
            ]
        });
        let ctx = IrV03Context::from_doc(&doc, 1.0, &HashMap::new());
        for key in ["through", "stem", "east", "far", "arc_w"] {
            let full_peers = wall_joined_peers(key, &ctx.host_walls);
            let idx_peers = wall_joined_peers_indexed(key, &ctx);
            assert_eq!(idx_peers, full_peers, "peers mismatch for {key}");
        }
        assert_eq!(wall_joined_peers_indexed("through", &ctx), vec!["east", "stem"]);
        assert_eq!(wall_joined_peers_indexed("stem", &ctx), vec!["through"]);
        assert!(wall_joined_peers_indexed("far", &ctx).is_empty());
    }
}
