//! BIMCraft ramp geometry resolution (`read`) and IR -> BIMCraft reconstruction (`write`).
//!
//! Matches BIMCraft's ramp model (`crates/core/src/{model,stairs,ramps,view3d}.rs`):
//! - `slope` in `.bimc` is in **percent** (`rise / run * 100`), whereas Scene IR v0.3 `slope` is
//!   the tangent **ratio** (`rise / run`).
//! - `type` resolves via `library` + `types.ramp`: either a slab of perpendicular `thickness`
//!   (or sum of `layers`) under the slope, or `solid` down to its base level elevation.
//! - Supports chained ramps with `landings` (`at`, `turn`, `length`, `width`), `path` ramps
//!   (straight/arc flights and landings, per-segment `slope`, `line` left/centre/right),
//!   `flipped` ramps, `top_level` spans, and `sketch` ramps (with explicit diagnostics whenever
//!   BIMCraft geometry cannot be represented identically in IR).

use serde_json::{Map, Value, json};
use std::collections::HashMap;

/// BIMCraft railing inset from ramp/stair edge (`model::RAILING_INSET`), mm.
const RAILING_INSET_MM: f64 = 50.0;
/// Tolerance for joining sketch endpoints (`ramps::MEET`), mm.
const SKETCH_MEET_MM: f64 = 1.0;

#[derive(Clone, Copy, Debug)]
pub struct RampTypeInfo {
    pub thickness_mm: f64,
    pub solid: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct P2(f64, f64);

impl P2 {
    fn add(self, o: P2) -> P2 {
        P2(self.0 + o.0, self.1 + o.1)
    }
    fn sub(self, o: P2) -> P2 {
        P2(self.0 - o.0, self.1 - o.1)
    }
    fn mul(self, s: f64) -> P2 {
        P2(self.0 * s, self.1 * s)
    }
    fn length(self) -> f64 {
        self.0.hypot(self.1)
    }
    fn dist(self, o: P2) -> f64 {
        self.sub(o).length()
    }
    fn unit(self) -> P2 {
        let l = self.length();
        if l > 1e-12 {
            P2(self.0 / l, self.1 / l)
        } else {
            P2(1.0, 0.0)
        }
    }
    /// 90° counter-clockwise (left) perpendicular.
    fn perp(self) -> P2 {
        P2(-self.1, self.0)
    }
    fn dot(self, o: P2) -> f64 {
        self.0 * o.0 + self.1 * o.1
    }
    fn cross(self, o: P2) -> f64 {
        self.0 * o.1 - self.1 * o.0
    }
}

fn heading(angle_deg: f64) -> P2 {
    let (s, c) = angle_deg.to_radians().sin_cos();
    P2(c, s)
}

fn turn_vec(v: P2, rad: f64) -> P2 {
    let (s, c) = rad.sin_cos();
    P2(v.0 * c - v.1 * s, v.0 * s + v.1 * c)
}

fn poly_area(ring: &[P2]) -> f64 {
    let n = ring.len();
    if n < 3 {
        return 0.0;
    }
    let mut sum = 0.0;
    for i in 0..n {
        let a = ring[i];
        let b = ring[(i + 1) % n];
        sum += a.0 * b.1 - b.0 * a.1;
    }
    sum * 0.5
}

fn ccw(mut ring: Vec<P2>) -> Vec<P2> {
    if poly_area(&ring) < 0.0 {
        ring.reverse();
    }
    ring
}

fn dedup_ring(mut ring: Vec<P2>) -> Vec<P2> {
    ring.dedup_by(|b, a| a.dist(*b) < 1e-6);
    while ring.len() > 2
        && ring
            .first()
            .zip(ring.last())
            .is_some_and(|(a, b)| a.dist(*b) < 1e-6)
    {
        ring.pop();
    }
    ring
}

fn polyline_len(line: &[P2]) -> f64 {
    line.windows(2).map(|w| w[0].dist(w[1])).sum()
}

fn line_intersection(p1: P2, p2: P2, p3: P2, p4: P2) -> Option<P2> {
    let d1 = p2.sub(p1);
    let d2 = p4.sub(p3);
    let denom = d1.cross(d2);
    if denom.abs() < 1e-9 {
        return None;
    }
    let t = p3.sub(p1).cross(d2) / denom;
    Some(p1.add(d1.mul(t)))
}

fn meet(p: P2, d: P2, q: P2, e: P2) -> Option<P2> {
    line_intersection(p, p.add(d), q, q.add(e))
}

fn point_at_dist(line: &[P2], d: f64) -> P2 {
    let mut left = d.max(0.0);
    for w in line.windows(2) {
        let l = w[0].dist(w[1]);
        if left <= l && l > 0.0 {
            return w[0].add(w[1].sub(w[0]).mul(left / l));
        }
        left -= l;
    }
    line.last().copied().unwrap_or(P2(0.0, 0.0))
}

fn sub_polyline(line: &[P2], a: f64, b: f64) -> Vec<P2> {
    let mut out = vec![point_at_dist(line, a)];
    let mut d = 0.0;
    for w in line.windows(2) {
        d += w[0].dist(w[1]);
        if d > a + 1e-6 && d < b - 1e-6 {
            out.push(w[1]);
        }
    }
    out.push(point_at_dist(line, b));
    out
}

fn param_on_segment(p: P2, a: P2, b: P2) -> f64 {
    let ab = b.sub(a);
    let len2 = ab.dot(ab);
    if len2 < 1e-12 {
        return 0.0;
    }
    p.sub(a).dot(ab) / len2
}

fn nearest_param(line: &[P2], p: P2) -> (f64, f64) {
    let (mut best, mut d) = ((0.0, f64::INFINITY), 0.0);
    for w in line.windows(2) {
        let l = w[0].dist(w[1]);
        let t = param_on_segment(p, w[0], w[1]).clamp(0.0, 1.0);
        let q = w[0].add(w[1].sub(w[0]).mul(t));
        let dist = q.dist(p);
        if dist < best.1 {
            best = (d + t * l, dist);
        }
        d += l;
    }
    best
}

fn paired_sides(left: &[P2], right: &[P2]) -> (Vec<P2>, Vec<P2>) {
    let (ll, lr) = (polyline_len(left), polyline_len(right));
    let shares = |line: &[P2], total: f64| -> Vec<f64> {
        let mut d = 0.0;
        let mut out = vec![0.0];
        for w in line.windows(2) {
            d += w[0].dist(w[1]);
            out.push(if total > 0.0 { d / total } else { 1.0 });
        }
        out
    };
    let mut ts: Vec<f64> = shares(left, ll).into_iter().chain(shares(right, lr)).collect();
    ts.sort_by(f64::total_cmp);
    ts.dedup_by(|b, a| (*a - *b).abs() < 1e-6);
    (
        ts.iter().map(|t| point_at_dist(left, t * ll)).collect(),
        ts.iter().map(|t| point_at_dist(right, t * lr)).collect(),
    )
}

fn outline_from_sides(left: &[P2], right: &[P2], start_cut: &[P2], end_cut: &[P2]) -> Vec<P2> {
    let mut ring: Vec<P2> = left.to_vec();
    ring.extend(end_cut.iter().skip(1).take(end_cut.len().saturating_sub(2)));
    ring.extend(right.iter().rev().copied());
    ring.extend(
        start_cut
            .iter()
            .rev()
            .skip(1)
            .take(start_cut.len().saturating_sub(2))
            .copied(),
    );
    ccw(dedup_ring(ring))
}

#[derive(Clone, Debug)]
struct RampPiece {
    landing: bool,
    left: Vec<P2>,
    right: Vec<P2>,
    z: (f64, f64),
    ring: Vec<P2>,
    start_cut: Vec<P2>,
    end_cut: Vec<P2>,
    walk: Vec<P2>,
    /// Arc sweep in degrees (0.0 for straight / sketched / chained).
    arc_deg: f64,
    /// True when the start and end cuts are perpendicular to the piece end tangents.
    square_ends: bool,
    /// True when this piece came from a `path` arc segment.
    from_arc: bool,
}

impl RampPiece {
    fn middle(&self) -> Vec<P2> {
        self.left
            .iter()
            .zip(&self.right)
            .map(|(a, b)| a.add(*b).mul(0.5))
            .collect()
    }

    fn length(&self) -> f64 {
        polyline_len(&self.middle())
    }

    fn heights(&self, side: &[P2]) -> Vec<f64> {
        let total = polyline_len(side);
        let mut d = 0.0;
        let mut out = Vec::with_capacity(side.len());
        for (i, p) in side.iter().enumerate() {
            if i > 0 {
                d += side[i - 1].dist(*p);
            }
            let t = if total > 0.0 { d / total } else { 0.0 };
            out.push(self.z.0 + (self.z.1 - self.z.0) * t);
        }
        out
    }
}

#[derive(Clone, Copy, Debug)]
struct BimcLanding {
    at: f64,
    turn: f64,
    width: f64,
    length: f64,
}

#[derive(Clone, Copy, Debug)]
struct BimcPathSeg {
    to: P2,
    landing: bool,
    arc: f64,
    slope: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BimcLine {
    Left,
    Centre,
    Right,
}

/// Parse `types.ramp` from a BIMCraft project root.
pub fn collect_ramp_types(root: &Map<String, Value>) -> (HashMap<String, RampTypeInfo>, bool) {
    let mut map = HashMap::new();
    let Some(ramp_types) = root
        .get("types")
        .and_then(|t| t.get("ramp"))
        .and_then(Value::as_object)
    else {
        return (map, false);
    };
    for (t_name, t_val) in ramp_types {
        let solid = t_val.get("solid").and_then(Value::as_bool).unwrap_or(false);
        let layers_sum: f64 = t_val
            .get("layers")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|l| l.get("thickness").and_then(Value::as_f64))
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .sum()
            })
            .unwrap_or(0.0);
        let thickness_mm = if layers_sum > 0.0 {
            layers_sum
        } else {
            t_val
                .get("thickness")
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite() && *v > 0.0)
                .unwrap_or(200.0)
        };
        let info = RampTypeInfo {
            thickness_mm,
            solid,
        };
        map.insert(t_name.clone(), info);
        if let Some(g) = t_val.get("guid").and_then(Value::as_str) {
            map.insert(g.to_string(), info);
        }
    }
    (map, true)
}

fn pt2_from_val(v: Option<&Value>) -> Option<P2> {
    let arr = v?.as_array()?;
    if arr.len() < 2 {
        return None;
    }
    let x = arr[0].as_f64()?;
    let y = arr[1].as_f64()?;
    if x.is_finite() && y.is_finite() {
        Some(P2(x, y))
    } else {
        None
    }
}

/// Exact port of BIMCraft `stairs::ramp_chain` + `stairs::chain` + `ramps::chained`.
fn build_chained_pieces(
    start: P2,
    angle_deg: f64,
    width: f64,
    base_z: f64,
    top_z: f64,
    slope_pct: f64,
    landings: &[BimcLanding],
) -> (Vec<RampPiece>, Vec<(P2, f64)>) {
    let k = if slope_pct > 0.0 {
        slope_pct / 100.0
    } else {
        1.0
    };
    let mut ups = Vec::with_capacity(landings.len() + 2);
    ups.push(0.0);
    ups.extend(landings.iter().map(|l| l.at));
    ups.push(top_z - base_z);

    let mut at = start;
    let mut u = heading(angle_deg);
    let mut cur_w = width;
    let mut pieces = Vec::new();
    let mut walk: Vec<(P2, f64)> = Vec::new();

    for (i, w_pair) in ups.windows(2).enumerate() {
        let (a, b) = (w_pair[0], w_pair[1]);
        let length = (b - a) / k;
        let z = (base_z + a, base_z + b);
        let run_end = at.add(u.mul(length));
        let n = u.perp();
        let half_w = cur_w * 0.5;
        let left = vec![at.add(n.mul(half_w)), run_end.add(n.mul(half_w))];
        let right = vec![at.sub(n.mul(half_w)), run_end.sub(n.mul(half_w))];
        let ring = vec![
            at.sub(n.mul(half_w)),
            run_end.sub(n.mul(half_w)),
            run_end.add(n.mul(half_w)),
            at.add(n.mul(half_w)),
        ];
        walk.push((at, z.0));
        walk.push((run_end, z.1));
        pieces.push(RampPiece {
            landing: false,
            start_cut: vec![left[0], right[0]],
            end_cut: vec![left[1], right[1]],
            left,
            right,
            z,
            ring,
            walk: vec![at, run_end],
            arc_deg: 0.0,
            square_ends: true,
            from_arc: false,
        });

        let Some(turn) = landings.get(i) else {
            break;
        };
        let w = cur_w;
        let w2 = if turn.width > 0.0 { turn.width } else { w };
        let d = if (turn.turn.abs() - 90.0).abs() < 1e-9 {
            if turn.length > 0.0 {
                turn.length.max(w2)
            } else {
                w2
            }
        } else if turn.length > 0.0 {
            turn.length
        } else {
            w
        };
        let side = n.mul(if turn.turn > 0.0 { 1.0 } else { -1.0 });
        let e = run_end;
        let (pad_ring, via, next, dir) = if turn.turn.abs() < 1e-9 {
            let h = w.max(w2) * 0.5;
            (
                vec![
                    e.sub(n.mul(h)),
                    e.sub(n.mul(h)).add(u.mul(d)),
                    e.add(n.mul(h)).add(u.mul(d)),
                    e.add(n.mul(h)),
                ],
                Vec::new(),
                e.add(u.mul(d)),
                u,
            )
        } else if (turn.turn.abs() - 90.0).abs() < 1e-9 {
            let ring = vec![
                e.sub(n.mul(w * 0.5)),
                e.sub(n.mul(w * 0.5)).add(u.mul(d)),
                e.add(n.mul(w * 0.5)).add(u.mul(d)),
                e.add(n.mul(w * 0.5)),
            ];
            let via_pt = e.add(u.mul(d - w2 * 0.5));
            let next_pt = via_pt.add(side.mul(w * 0.5));
            (ring, vec![via_pt], next_pt, side)
        } else if (turn.turn.abs() - 180.0).abs() < 1e-9 {
            let far = w * 0.5 + w2;
            let ring = vec![
                e.sub(side.mul(w * 0.5)),
                e.sub(side.mul(w * 0.5)).add(u.mul(d)),
                e.add(side.mul(far)).add(u.mul(d)),
                e.add(side.mul(far)),
            ];
            let beside = (w + w2) * 0.5;
            let via1 = e.add(u.mul(d * 0.5));
            let via2 = via1.add(side.mul(beside));
            (ring, vec![via1, via2], e.add(side.mul(beside)), u.mul(-1.0))
        } else {
            let (s, c) = turn.turn.abs().to_radians().sin_cos();
            let p = e.add(side.mul(w * 0.5));
            let reach = (turn.turn.abs().to_radians() * 0.5).tan();
            let dir = u.mul(c).add(side.mul(s));
            let out2 = u.mul(s).sub(side.mul(c));
            let ring = vec![
                p,
                p.sub(side.mul(w)),
                p.sub(side.mul(w)).add(u.mul(w * reach)),
                p.add(out2.mul(w)),
            ];
            let via_pt = p.add(u.mul(reach).sub(side).mul(w * 0.5));
            (ring, vec![via_pt], p.add(out2.mul(w * 0.5)), dir)
        };
        let pad_ring = ccw(pad_ring);
        let centroid = if pad_ring.is_empty() {
            e
        } else {
            let n_pts = pad_ring.len() as f64;
            P2(
                pad_ring.iter().map(|p| p.0).sum::<f64>() / n_pts,
                pad_ring.iter().map(|p| p.1).sum::<f64>() / n_pts,
            )
        };
        walk.extend(via.into_iter().map(|p| (p, z.1)));
        pieces.push(RampPiece {
            landing: true,
            left: vec![centroid],
            right: vec![centroid],
            z: (z.1, z.1),
            ring: pad_ring,
            start_cut: Vec::new(),
            end_cut: Vec::new(),
            walk: Vec::new(),
            arc_deg: 0.0,
            square_ends: true,
            from_arc: false,
        });
        at = next;
        u = dir;
        cur_w = w2;
    }

    (pieces, walk)
}

fn path_segment_points(a: P2, seg: &BimcPathSeg) -> (Vec<P2>, P2, P2) {
    let b = seg.to;
    let chord = b.sub(a).unit();
    if seg.arc.abs() < 1e-9 || a.dist(b) < 1e-6 {
        return (vec![a, b], chord, chord);
    }
    let th = seg.arc.to_radians();
    let t0 = turn_vec(chord, -th * 0.5);
    let radius = a.dist(b) / (2.0 * (th * 0.5).sin());
    let centre = a.add(t0.perp().mul(radius));
    let steps = ((seg.arc.abs() / 5.0).ceil() as usize).clamp(2, 72);
    let pts = (0..=steps)
        .map(|k| centre.add(turn_vec(a.sub(centre), th * k as f64 / steps as f64)))
        .collect();
    (pts, t0, turn_vec(chord, th * 0.5))
}

/// Exact port of BIMCraft `ramps::along`.
fn build_path_pieces(
    base_z: f64,
    start: P2,
    width: f64,
    slope_pct: f64,
    line: BimcLine,
    path: &[BimcPathSeg],
) -> Result<Vec<RampPiece>, String> {
    let (dl, dr) = match line {
        BimcLine::Left => (0.0, width),
        BimcLine::Centre => (width * 0.5, width * 0.5),
        BimcLine::Right => (width, 0.0),
    };
    let c = (dl - dr) * 0.5;
    let mut from = start;
    let mut segs = Vec::with_capacity(path.len());
    for (i, s) in path.iter().enumerate() {
        if from.dist(s.to) < 1.0 {
            return Err(format!("segment {} of ramp path has no length", i + 1));
        }
        let (mid, t0, t1) = path_segment_points(from, s);
        segs.push((mid, t0, t1, *s));
        from = s.to;
    }

    let n = segs.len();
    let mut starts: Vec<Vec<P2>> = vec![Vec::new(); n];
    let mut ends: Vec<Vec<P2>> = vec![Vec::new(); n];
    let mut start_sq = vec![true; n];
    let mut end_sq = vec![true; n];
    let mut joints: Vec<P2> = vec![P2(0.0, 0.0); n + 1];

    if let (Some(first), Some(s)) = (segs.first(), starts.first_mut()) {
        let p = first.0.first().copied().unwrap_or(start);
        *s = vec![p.add(first.1.perp().mul(dl)), p.sub(first.1.perp().mul(dr))];
        joints[0] = p.add(first.1.perp().mul(c));
    }
    if let (Some(last), Some(e)) = (segs.last(), ends.last_mut()) {
        let p = last.0.last().copied().unwrap_or(start);
        *e = vec![p.add(last.2.perp().mul(dl)), p.sub(last.2.perp().mul(dr))];
        joints[n] = p.add(last.2.perp().mul(c));
    }

    for i in 0..n.saturating_sub(1) {
        let p = segs[i].0.last().copied().unwrap_or(start);
        let a = segs[i].2;
        let b = segs[i + 1].1;
        let sa = segs[i].3;
        let sb = segs[i + 1].3;
        let (na, nb) = (a.perp(), b.perp());
        let (cross, dot) = (a.cross(b), a.dot(b));
        joints[i + 1] = meet(p.add(na.mul(c)), a, p.add(nb.mul(c)), b)
            .filter(|_| cross.abs() >= 1e-6)
            .unwrap_or_else(|| p.add(na.mul(c)));
        let (end_cut, start_cut, sq_a, sq_b) = if cross.abs() < 1e-6 && dot > 0.0 {
            let cut = vec![p.add(na.mul(dl)), p.sub(na.mul(dr))];
            (cut.clone(), cut, true, true)
        } else if cross.abs() < 1e-6 {
            return Err(format!(
                "ramp path turns back on itself after segment {}",
                i + 1
            ));
        } else {
            let left = meet(p.add(na.mul(dl)), a, p.add(nb.mul(dl)), b)
                .ok_or_else(|| "ramp path corner cannot be mitred".to_string())?;
            let right = meet(p.sub(na.mul(dr)), a, p.sub(nb.mul(dr)), b)
                .ok_or_else(|| "ramp path corner cannot be mitred".to_string())?;
            if sa.landing == sb.landing {
                let cut = vec![left, right];
                (cut.clone(), cut, false, false)
            } else {
                let inner_left = cross > 0.0;
                let (i_pt, o_pt) = if inner_left {
                    (left, right)
                } else {
                    (right, left)
                };
                let (a_out, b_out) = if inner_left {
                    (i_pt.sub(na.mul(width)), i_pt.sub(nb.mul(width)))
                } else {
                    (i_pt.add(na.mul(width)), i_pt.add(nb.mul(width)))
                };
                let a_end = if inner_left {
                    vec![i_pt, a_out]
                } else {
                    vec![a_out, i_pt]
                };
                let b_start = if inner_left {
                    vec![i_pt, b_out]
                } else {
                    vec![b_out, i_pt]
                };
                if sb.landing {
                    let corner = if inner_left {
                        vec![i_pt, a_out, o_pt, b_out]
                    } else {
                        vec![b_out, o_pt, a_out, i_pt]
                    };
                    (a_end, corner, true, true)
                } else {
                    let corner = if inner_left {
                        vec![i_pt, b_out, o_pt, a_out]
                    } else {
                        vec![a_out, o_pt, b_out, i_pt]
                    };
                    (corner, b_start, true, true)
                }
            }
        };
        ends[i] = end_cut;
        starts[i + 1] = start_cut;
        end_sq[i] = sq_a;
        start_sq[i + 1] = sq_b;
    }

    let mut z = base_z;
    let mut out = Vec::with_capacity(n);
    for (i, (mid, _, _, s)) in segs.iter().enumerate() {
        let (sc, ec) = (&starts[i], &ends[i]);
        let (Some(&l0), Some(&r0), Some(&l1), Some(&r1)) =
            (sc.first(), sc.last(), ec.first(), ec.last())
        else {
            continue;
        };
        let mut left = vec![l0];
        let mut right = vec![r0];
        let mut walk = vec![joints[i]];
        for k in 1..mid.len().saturating_sub(1) {
            let q = mid[k];
            let nn = mid[k + 1].sub(mid[k - 1]).unit().perp();
            left.push(q.add(nn.mul(dl)));
            right.push(q.sub(nn.mul(dr)));
            walk.push(q.add(nn.mul(c)));
        }
        left.push(l1);
        right.push(r1);
        walk.push(joints[i + 1]);
        let middle: Vec<P2> = left
            .iter()
            .zip(&right)
            .map(|(a, b)| a.add(*b).mul(0.5))
            .collect();
        let rise = if s.landing {
            0.0
        } else {
            polyline_len(&middle) * s.slope.unwrap_or(slope_pct) / 100.0
        };
        out.push(RampPiece {
            landing: s.landing,
            ring: outline_from_sides(&left, &right, sc, ec),
            start_cut: sc.clone(),
            end_cut: ec.clone(),
            left,
            right,
            z: (z, z + rise),
            walk,
            arc_deg: s.arc,
            square_ends: start_sq[i] && end_sq[i],
            from_arc: s.arc.abs() > 1e-9,
        });
        z += rise;
    }
    if !out.iter().any(|p| !p.landing) {
        return Err("ramp path has no flight".to_string());
    }
    Ok(out)
}

fn sketch_line_points(line_val: &Value) -> Option<Vec<P2>> {
    if let Some(pts_arr) = line_val.get("points").and_then(Value::as_array) {
        let pts: Vec<P2> = pts_arr
            .iter()
            .filter_map(|p| pt2_from_val(Some(p)))
            .collect();
        if pts.len() >= 2 {
            return Some(pts);
        }
    }
    let a = pt2_from_val(line_val.get("start"))?;
    let b = pt2_from_val(line_val.get("end"))?;
    if let Some(arc_deg) = line_val
        .get("arc")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && v.abs() > 1e-6)
    {
        let seg = BimcPathSeg {
            to: b,
            landing: false,
            arc: arc_deg,
            slope: None,
        };
        return Some(path_segment_points(a, &seg).0);
    }
    if let Some(mid) = pt2_from_val(line_val.get("mid")) {
        if let Some(arc) = bimmux_geom::fit_arc_2d([a.0, a.1], [mid.0, mid.1], [b.0, b.1]) {
            let steps = ((arc.sweep.to_degrees().abs() / 5.0).ceil() as usize).clamp(2, 72);
            let pts = (0..=steps)
                .map(|k| {
                    let p = arc.point_at_t(k as f64 / steps as f64);
                    P2(p[0], p[1])
                })
                .collect();
            return Some(pts);
        }
    }
    Some(vec![a, b])
}

fn join_chains(mut lines: Vec<Vec<P2>>) -> Vec<Vec<P2>> {
    let mut out = Vec::new();
    while let Some(mut c) = lines.pop() {
        while let (Some(&first), Some(&last)) = (c.first(), c.last()) {
            let Some(k) = lines.iter().position(|l| {
                let (Some(&a), Some(&b)) = (l.first(), l.last()) else {
                    return false;
                };
                a.dist(last) < SKETCH_MEET_MM
                    || b.dist(last) < SKETCH_MEET_MM
                    || a.dist(first) < SKETCH_MEET_MM
                    || b.dist(first) < SKETCH_MEET_MM
            }) else {
                break;
            };
            let mut l = lines.swap_remove(k);
            let (Some(&a), Some(&b)) = (l.first(), l.last()) else {
                continue;
            };
            if a.dist(last) < SKETCH_MEET_MM {
                c.extend(l.into_iter().skip(1));
            } else if b.dist(last) < SKETCH_MEET_MM {
                l.reverse();
                c.extend(l.into_iter().skip(1));
            } else if b.dist(first) < SKETCH_MEET_MM {
                l.extend(c.into_iter().skip(1));
                c = l;
            } else {
                l.reverse();
                l.extend(c.into_iter().skip(1));
                c = l;
            }
        }
        out.push(c);
    }
    out
}

/// Exact port of BIMCraft `ramps::sketched`.
fn build_sketched_pieces(
    sketch: &[Value],
    base_z: f64,
    top_z: f64,
) -> Result<Vec<RampPiece>, String> {
    let mut runs: Vec<[P2; 2]> = Vec::new();
    let mut sides: Vec<Vec<P2>> = Vec::new();
    for item in sketch {
        let is_run = item
            .get("style")
            .and_then(Value::as_str)
            .is_some_and(|s| s == "ramp run");
        let Some(pts) = sketch_line_points(item) else {
            continue;
        };
        if is_run {
            if let (Some(&a), Some(&b)) = (pts.first(), pts.last()) {
                runs.push([a, b]);
            }
        } else {
            sides.push(pts);
        }
    }
    let near = |p: P2, l: &[P2; 2]| l.iter().any(|q| q.dist(p) < SKETCH_MEET_MM);
    let mut two = join_chains(sides);
    let ends: Vec<P2> = two
        .iter()
        .flat_map(|c| [c.first().copied(), c.last().copied()])
        .flatten()
        .collect();
    let at_ends = |l: &[P2; 2]| l.iter().all(|q| ends.iter().any(|e| e.dist(*q) < SKETCH_MEET_MM));
    if let Some(k) = runs.iter().position(at_ends) {
        let first = runs.remove(k);
        runs.insert(0, first);
        if let Some(j) = runs.iter().skip(1).position(at_ends) {
            let second = runs.remove(j + 1);
            runs.insert(1, second);
        }
    }
    let [start, end, cuts @ ..] = runs.as_slice() else {
        return Err("sketched ramp lacks start/end run lines".to_string());
    };
    if two.len() != 2 {
        return Err(format!(
            "sketched ramp boundary produced {} side chains instead of 2",
            two.len()
        ));
    }
    for c in &mut two {
        let (Some(&a), Some(&b)) = (c.first(), c.last()) else {
            continue;
        };
        if near(b, start) && !near(a, start) {
            c.reverse();
        }
        let (Some(&a), Some(&b)) = (c.first(), c.last()) else {
            continue;
        };
        if !(near(a, start) && near(b, end)) {
            return Err("sketched ramp side does not connect start and end run lines".to_string());
        }
    }
    let [one, other] = [two.swap_remove(0), two.swap_remove(0)];
    let mut ring = one.clone();
    ring.extend(other.iter().rev().copied());
    let (left, right) = if poly_area(&ring) > 0.0 {
        (other, one)
    } else {
        (one, other)
    };
    let (ll, lr) = (polyline_len(&left), polyline_len(&right));

    let mut across = Vec::new();
    for c in cuts {
        let [p, q] = *c;
        let a = (nearest_param(&left, p), nearest_param(&right, q));
        let b = (nearest_param(&left, q), nearest_param(&right, p));
        let (l, rr) = if a.0.1 + a.1.1 <= b.0.1 + b.1.1 {
            a
        } else {
            b
        };
        if l.1 > SKETCH_MEET_MM || rr.1 > SKETCH_MEET_MM {
            return Err("sketched ramp landing run line does not span both sides".to_string());
        }
        across.push((l.0, rr.0));
    }
    across.sort_by(|a, b| a.0.total_cmp(&b.0));
    if across.len() % 2 == 1 {
        return Err("sketched ramp has odd number of interior landing cut lines".to_string());
    }
    let mut cut_at = vec![(0.0, 0.0)];
    cut_at.extend(across);
    cut_at.push((ll, lr));

    let mut out = Vec::new();
    for (k, w) in cut_at.windows(2).enumerate() {
        let [(a0, b0), (a1, b1)] = [w[0], w[1]];
        if a1 < a0 - 1e-6 || b1 < b0 - 1e-6 {
            return Err("sketched ramp run lines cross each other".to_string());
        }
        let (l, rr) = paired_sides(&sub_polyline(&left, a0, a1), &sub_polyline(&right, b0, b1));
        let (Some(&l0), Some(&r0), Some(&l1), Some(&r1)) =
            (l.first(), rr.first(), l.last(), rr.last())
        else {
            continue;
        };
        let (sc, ec) = (vec![l0, r0], vec![l1, r1]);
        let walk = l
            .iter()
            .zip(&rr)
            .map(|(a, b)| a.add(*b).mul(0.5))
            .collect();
        out.push(RampPiece {
            landing: k % 2 == 1,
            ring: outline_from_sides(&l, &rr, &sc, &ec),
            start_cut: sc,
            end_cut: ec,
            left: l,
            right: rr,
            z: (0.0, 0.0),
            walk,
            arc_deg: 0.0,
            square_ends: false,
            from_arc: false,
        });
    }
    let total: f64 = out.iter().filter(|p| !p.landing).map(RampPiece::length).sum();
    let mut z = base_z;
    for p in &mut out {
        let rise = if p.landing || total <= 0.0 {
            0.0
        } else {
            (top_z - base_z) * p.length() / total
        };
        p.z = (z, z + rise);
        z += rise;
    }
    Ok(out)
}

/// Exact port of BIMCraft `stairs::offset`: offset 3D polyline `d` to its left in XY, mitring corners.
fn offset_walk_line(line: &[(P2, f64)], d: f64) -> Vec<[f64; 3]> {
    if line.is_empty() {
        return Vec::new();
    }
    let mut cleaned: Vec<(P2, f64)> = Vec::with_capacity(line.len());
    for &(p, z) in line {
        if cleaned
            .last()
            .is_none_or(|(q, _)| q.dist(p) >= 1e-6)
        {
            cleaned.push((p, z));
        }
    }
    if cleaned.len() < 2 {
        return cleaned.into_iter().map(|(p, z)| [p.0, p.1, z]).collect();
    }
    let dirs: Vec<P2> = cleaned
        .windows(2)
        .map(|w| w[1].0.sub(w[0].0).unit())
        .collect();
    let mut out = Vec::with_capacity(cleaned.len());
    for (i, &(p, z)) in cleaned.iter().enumerate() {
        let before = i.checked_sub(1).and_then(|j| dirs.get(j).copied());
        let after = dirs.get(i).copied();
        let q = match (before, after) {
            (Some(a), Some(b)) => {
                let cross = a.cross(b);
                if cross.abs() < 1e-6 {
                    p.add(a.perp().mul(d))
                } else {
                    meet(p.add(a.perp().mul(d)), a, p.add(b.perp().mul(d)), b)
                        .unwrap_or_else(|| p.add(a.perp().mul(d)))
                }
            }
            (Some(a), None) => p.add(a.perp().mul(d)),
            (None, Some(b)) => p.add(b.perp().mul(d)),
            (None, None) => p,
        };
        out.push([q.0, q.1, z]);
    }
    out
}

/// Exact port of BIMCraft `ramps::side` (going up the ramp, left or right).
fn ramp_side_line(pieces: &[RampPiece], flipped: bool, left: bool) -> Vec<(P2, f64)> {
    let drawn_left = left != flipped;
    let mut out: Vec<(P2, f64)> = Vec::new();
    for (i, p) in pieces.iter().enumerate() {
        let s = if drawn_left { &p.left } else { &p.right };
        let zs = p.heights(s);
        if i > 0 {
            let prev = &pieces[i - 1];
            let corner = if p.start_cut.len() > 2 {
                &p.start_cut
            } else {
                &prev.end_cut
            };
            let other = if drawn_left {
                p.right.first()
            } else {
                p.left.first()
            };
            let gap = out
                .last()
                .zip(s.first())
                .is_some_and(|(l, f)| l.0.dist(*f) > 1e-6);
            if corner.len() > 2 && gap {
                if let (Some(&(last, _)), Some(other)) = (out.last(), other) {
                    let mut pts: Vec<P2> = corner
                        .iter()
                        .copied()
                        .filter(|q| q.dist(*other) > 1e-6)
                        .collect();
                    if pts.last().is_some_and(|q| {
                        q.dist(last) < pts.first().map_or(f64::INFINITY, |f| f.dist(last))
                    }) {
                        pts.reverse();
                    }
                    let zc = if prev.landing { prev.z.1 } else { p.z.0 };
                    out.extend(pts.into_iter().map(|q| (q, zc)));
                }
            }
        }
        out.extend(s.iter().copied().zip(zs));
    }
    out.dedup_by(|b, a| a.0.dist(b.0) < 1e-6);
    if flipped {
        out.reverse();
    }
    out
}

#[derive(Clone, Debug)]
pub enum IrRampRun {
    Straight {
        start: [f64; 3],
        end: [f64; 3],
        width: f64,
        slope: f64,
    },
    Arc {
        start: [f64; 3],
        mid: [f64; 3],
        end: [f64; 3],
        width: f64,
        arc_len: f64,
        slope: f64,
    },
    Sketched {
        start: [f64; 3],
        end: [f64; 3],
        width: f64,
        slope: f64,
        boundary_xy: Vec<[f64; 2]>,
    },
}

#[derive(Clone, Debug)]
pub struct IrRampLanding {
    pub elevation: f64,
    pub thickness: f64,
    pub boundary_xy: Vec<[f64; 2]>,
}

#[derive(Clone, Debug)]
pub struct ExtractedRamp {
    pub level_name: String,
    pub level_elev: f64,
    pub base_offset: f64,
    pub top_offset: f64,
    pub top_level_name: Option<String>,
    pub type_name: Option<String>,
    pub height: f64,
    pub width: f64,
    pub thickness: f64,
    pub solid: bool,
    /// Tangent ratio `rise / run` (NOT percent).
    pub slope: f64,
    pub flights: Vec<([f64; 3], [f64; 3], f64)>,
    pub left_rail_line: Vec<[f64; 3]>,
    pub right_rail_line: Vec<[f64; 3]>,
    pub runs: Vec<IrRampRun>,
    pub landings: Vec<IrRampLanding>,
    pub warnings: Vec<Value>,
}

fn push_ramp_warning(
    warnings: &mut Vec<Value>,
    code: &str,
    id_str: &str,
    sync_key: &str,
    name: &str,
    detail: String,
) {
    warnings.push(json!({
        "filter": "bimmux-bimcraft",
        "level": "warn",
        "code": code,
        "message": format!(
            "Ramp '{}' (sync_key: {}, bimcraft_id: {}): {}",
            name, sync_key, id_str, detail
        ),
        "metrics": {
            "sync_key": sync_key,
            "bimcraft_id": id_str,
            "name": name
        }
    }));
}

fn is_rect_flight(p: &RampPiece) -> bool {
    if p.left.len() != 2 || p.right.len() != 2 || p.from_arc {
        return false;
    }
    let (l0, l1, r0, r1) = (p.left[0], p.left[1], p.right[0], p.right[1]);
    let w0 = l0.dist(r0);
    let w1 = l1.dist(r1);
    if w0 < 1.0 || (w0 - w1).abs() > 1.0 {
        return false;
    }
    let m0 = l0.add(r0).mul(0.5);
    let m1 = l1.add(r1).mul(0.5);
    let dir = m1.sub(m0).unit();
    let c0 = l0.sub(r0).unit();
    let c1 = l1.sub(r1).unit();
    dir.dot(c0).abs() < 1e-3 && dir.dot(c1).abs() < 1e-3
}

/// Split an arc flight's centerline points into one or more IR 3-point arcs (each <= 120° when |arc| > 180°).
fn arc_piece_to_ir_runs(p: &RampPiece, width: f64, slope_ratio: f64) -> Vec<IrRampRun> {
    let mid = p.middle();
    let total_len = polyline_len(&mid);
    if mid.len() < 3 || total_len < 1.0 {
        if let (Some(&a), Some(&b)) = (mid.first(), mid.last()) {
            let rise = (p.z.1 - p.z.0).abs();
            let len = a.dist(b).max(1.0);
            return vec![IrRampRun::Straight {
                start: [a.0, a.1, p.z.0],
                end: [b.0, b.1, p.z.1],
                width,
                slope: if rise > 1e-6 { rise / len } else { slope_ratio },
            }];
        }
        return Vec::new();
    }
    let exact_arc = bimmux_geom::fit_arc_2d(
        [mid[0].0, mid[0].1],
        [mid[mid.len() / 2].0, mid[mid.len() / 2].1],
        [mid[mid.len() - 1].0, mid[mid.len() - 1].1],
    );
    let sample_pt = |t: f64| -> P2 {
        if let Some(ref a) = exact_arc {
            let p = a.point_at_t(t);
            P2(p[0], p[1])
        } else {
            point_at_dist(&mid, t * total_len)
        }
    };
    let n_chunks = if p.arc_deg.abs() > 180.0 {
        (p.arc_deg.abs() / 120.0).ceil().max(2.0) as usize
    } else {
        1
    };
    let mut out = Vec::with_capacity(n_chunks);
    for ci in 0..n_chunks {
        let t0 = ci as f64 / n_chunks as f64;
        let t1 = (ci + 1) as f64 / n_chunks as f64;
        let tm = 0.5 * (t0 + t1);
        let p0 = sample_pt(t0);
        let pm = sample_pt(tm);
        let p1 = sample_pt(t1);
        let z0 = p.z.0 + (p.z.1 - p.z.0) * t0;
        let zm = p.z.0 + (p.z.1 - p.z.0) * tm;
        let z1 = p.z.0 + (p.z.1 - p.z.0) * t1;
        let sub_len = total_len * (t1 - t0);
        let rise = (z1 - z0).abs();
        let sl = if sub_len > 1e-3 && rise > 1e-6 {
            rise / sub_len
        } else {
            slope_ratio
        };
        if bimmux_geom::fit_arc_2d([p0.0, p0.1], [pm.0, pm.1], [p1.0, p1.1]).is_some() {
            out.push(IrRampRun::Arc {
                start: [p0.0, p0.1, z0],
                mid: [pm.0, pm.1, zm],
                end: [p1.0, p1.1, z1],
                width,
                arc_len: sub_len,
                slope: sl,
            });
        } else {
            out.push(IrRampRun::Straight {
                start: [p0.0, p0.1, z0],
                end: [p1.0, p1.1, z1],
                width,
                slope: sl,
            });
        }
    }
    out
}

/// Extract a BIMCraft `ramp` element into structured IR runs, landings, railing lines, and diagnostics.
#[allow(clippy::too_many_arguments)]
pub fn extract_bimc_ramp(
    id_str: &str,
    sync_key: &str,
    el: &Value,
    levels_by_guid: &HashMap<String, (String, f64)>,
    guid_to_name: &HashMap<String, String>,
    ramp_types: &HashMap<String, RampTypeInfo>,
    has_project_ramp_types: bool,
    default_level_name: &str,
    default_level_elev: f64,
) -> ExtractedRamp {
    let defs = bimmux_ir::defaults::geometry_defaults();
    let name = el.get("name").and_then(Value::as_str).unwrap_or("Ramp");

    let lvl_guid = el.get("level").and_then(Value::as_str).unwrap_or("");
    let (lvl_name, lvl_elev) = levels_by_guid
        .get(lvl_guid)
        .cloned()
        .unwrap_or_else(|| (default_level_name.to_string(), default_level_elev));
    let base_offset = el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0);
    let top_offset = el.get("top_offset").and_then(Value::as_f64).unwrap_or(0.0);
    let z_base = lvl_elev + base_offset;

    let top_lvl_info = el
        .get("top_level")
        .and_then(Value::as_str)
        .and_then(|g| levels_by_guid.get(g));

    let width = el
        .get("width")
        .and_then(Value::as_f64)
        .filter(|w| w.is_finite() && *w > 10.0)
        .unwrap_or(defs.ramp_width_mm);

    // Resolve ramp type (`types.ramp`: slab thickness or solid down to level).
    let raw_type_ref = el
        .get("type")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let resolved_type_name = raw_type_ref.and_then(|tg| {
        guid_to_name
            .get(tg)
            .cloned()
            .or_else(|| ramp_types.contains_key(tg).then(|| tg.to_string()))
    });
    let type_info = raw_type_ref.and_then(|tg| {
        ramp_types
            .get(tg)
            .or_else(|| guid_to_name.get(tg).and_then(|tn| ramp_types.get(tn)))
            .copied()
    });
    let (thickness, solid) = if let Some(info) = type_info {
        (info.thickness_mm, info.solid)
    } else if let Some(explicit_t) = el
        .get("thickness")
        .and_then(Value::as_f64)
        .filter(|t| t.is_finite() && *t > 1.0)
    {
        (explicit_t, false)
    } else if has_project_ramp_types {
        // In BIMCraft `view3d.rs`, an untyped ramp (`type: ""`) is solid down to its level.
        (200.0, true)
    } else {
        (defs.ramp_thickness_mm, false)
    };

    // BIMCraft `slope` is stored in PERCENT (`8.33` = 8.33% = 0.0833 rise/run).
    let raw_slope_pct = el
        .get("slope")
        .and_then(Value::as_f64)
        .filter(|s| s.is_finite() && *s > 1e-4);
    let slope_pct = raw_slope_pct.unwrap_or(defs.ramp_default_slope * 100.0);
    let mut slope_ratio = slope_pct / 100.0;

    let explicit_height = top_lvl_info
        .map(|(_, tz)| (*tz + top_offset) - z_base)
        .filter(|h| h.is_finite() && *h > 1.0)
        .or_else(|| {
            el.get("height")
                .and_then(Value::as_f64)
                .filter(|h| h.is_finite() && *h > 1.0)
        });
    let mut derived_height = explicit_height.unwrap_or(600.0);

    let flipped = el
        .get("flipped")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let line_mode = match el
        .get("line")
        .and_then(Value::as_str)
        .unwrap_or("centre")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "left" => BimcLine::Left,
        "right" => BimcLine::Right,
        _ => BimcLine::Centre,
    };

    let mut warnings: Vec<Value> = Vec::new();
    let mut pieces: Vec<RampPiece> = Vec::new();
    let mut chained_walk: Option<Vec<(P2, f64)>> = None;
    let mut is_path_or_sketch = false;

    let raw_path = el
        .get("path")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty());
    let raw_sketch = el
        .get("sketch")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty());

    if let Some(path_arr) = raw_path {
        is_path_or_sketch = true;
        let start = pt2_from_val(el.get("start")).unwrap_or(P2(0.0, 0.0));
        let segs: Vec<BimcPathSeg> = path_arr
            .iter()
            .filter_map(|s| {
                let to = pt2_from_val(s.get("to"))?;
                let landing = s.get("landing").and_then(Value::as_bool).unwrap_or(false);
                let arc = s.get("arc").and_then(Value::as_f64).unwrap_or(0.0);
                let slope = s
                    .get("slope")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite() && *v > 1e-4);
                Some(BimcPathSeg {
                    to,
                    landing,
                    arc,
                    slope,
                })
            })
            .collect();
        match build_path_pieces(z_base, start, width, slope_pct, line_mode, &segs) {
            Ok(ps) => {
                pieces = ps;
            }
            Err(err) => {
                push_ramp_warning(
                    &mut warnings,
                    "BIMCRAFT_RAMP_INVALID_PATH",
                    id_str,
                    sync_key,
                    name,
                    format!("could not lay out path ramp ({err}); skipped instead of emitting wrong geometry."),
                );
            }
        }
    } else if let Some(sketch_arr) = raw_sketch {
        is_path_or_sketch = true;
        match build_sketched_pieces(sketch_arr, z_base, z_base + derived_height) {
            Ok(ps) => {
                push_ramp_warning(
                    &mut warnings,
                    "BIMCRAFT_RAMP_SKETCH_APPROXIMATED",
                    id_str,
                    sync_key,
                    name,
                    "sketched ramp geometry cannot be represented identically in IR (arbitrary two-side boundaries and cuts are approximated as sloped run polygons and landings).".to_string(),
                );
                pieces = ps;
            }
            Err(err) => {
                push_ramp_warning(
                    &mut warnings,
                    "BIMCRAFT_RAMP_SKETCH_UNSUPPORTED",
                    id_str,
                    sync_key,
                    name,
                    format!("sketched ramp could not be decomposed ({err}); skipped instead of emitting wrong geometry."),
                );
            }
        }
    } else if let Some(raw_runs) = el
        .get("runs")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
    {
        // Legacy synthetic `.bimc` test format with explicit `runs` array (ratio slope if <= 1.0, percent if > 1.0).
        if let Some(rs) = raw_slope_pct {
            if rs <= 1.0 {
                slope_ratio = rs;
            }
        }
        let mut total_l = 0.0;
        let mut lens = Vec::with_capacity(raw_runs.len());
        for run in raw_runs {
            let l = pt2_from_val(run.get("start"))
                .zip(pt2_from_val(run.get("end")))
                .map(|(s, e)| s.dist(e))
                .unwrap_or(1000.0);
            lens.push(l);
            total_l += l;
        }
        derived_height = explicit_height.unwrap_or(total_l * slope_ratio);
        if total_l > 1.0 && raw_slope_pct.is_none() {
            slope_ratio = derived_height / total_l;
        }
        let mut cur_z = z_base;
        for (ri, run) in raw_runs.iter().enumerate() {
            let dh = if total_l > 1.0 {
                derived_height * (lens[ri] / total_l)
            } else {
                derived_height / raw_runs.len() as f64
            };
            let z0 = run
                .get("base_elevation")
                .and_then(Value::as_f64)
                .unwrap_or(cur_z);
            let z1 = z0 + dh;
            cur_z = z1;
            if let (Some(s), Some(e)) = (pt2_from_val(run.get("start")), pt2_from_val(run.get("end")))
            {
                let rw = run
                    .get("width")
                    .and_then(Value::as_f64)
                    .filter(|w| *w > 10.0)
                    .unwrap_or(width);
                let u = e.sub(s).unit();
                let n = u.perp().mul(rw * 0.5);
                pieces.push(RampPiece {
                    landing: false,
                    left: vec![s.add(n), e.add(n)],
                    right: vec![s.sub(n), e.sub(n)],
                    z: (z0, z1),
                    ring: vec![s.sub(n), e.sub(n), e.add(n), s.add(n)],
                    start_cut: vec![s.add(n), s.sub(n)],
                    end_cut: vec![e.add(n), e.sub(n)],
                    walk: vec![s, e],
                    arc_deg: 0.0,
                    square_ends: true,
                    from_arc: false,
                });
            }
        }
    } else if let Some(start) = pt2_from_val(el.get("start")) {
        // Standard BIMCraft chained ramp (`start`, `angle`, `height`/`top_level`, `width`, `slope` %, optional `landings`).
        let ang_deg = el
            .get("angle")
            .or_else(|| el.get("angle_deg"))
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let bimc_landings: Vec<BimcLanding> = el
            .get("landings")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|l| {
                        let at = l.get("at").and_then(Value::as_f64)?;
                        let turn = l.get("turn").and_then(Value::as_f64).unwrap_or(0.0);
                        let w = l.get("width").and_then(Value::as_f64).unwrap_or(0.0);
                        let len = l.get("length").and_then(Value::as_f64).unwrap_or(0.0);
                        Some(BimcLanding {
                            at,
                            turn,
                            width: w,
                            length: len,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        if bimc_landings.is_empty() && (el.get("end").is_some() || el.get("length").is_some()) {
            // Legacy synthetic shorthand (`end` or `length`)
            let end = pt2_from_val(el.get("end")).unwrap_or_else(|| {
                let len = el
                    .get("length")
                    .and_then(Value::as_f64)
                    .filter(|l| *l > 1.0)
                    .unwrap_or_else(|| (derived_height / slope_ratio.max(1e-4)).max(1.0));
                start.add(heading(ang_deg).mul(len))
            });
            let len = start.dist(end).max(1.0);
            if explicit_height.is_none() {
                derived_height = len * slope_ratio;
            } else if raw_slope_pct.is_none() {
                slope_ratio = derived_height / len;
            }
            let u = end.sub(start).unit();
            let n = u.perp().mul(width * 0.5);
            pieces.push(RampPiece {
                landing: false,
                left: vec![start.add(n), end.add(n)],
                right: vec![start.sub(n), end.sub(n)],
                z: (z_base, z_base + derived_height),
                ring: vec![start.sub(n), end.sub(n), end.add(n), start.add(n)],
                start_cut: vec![start.add(n), start.sub(n)],
                end_cut: vec![end.add(n), end.sub(n)],
                walk: vec![start, end],
                arc_deg: 0.0,
                square_ends: true,
                from_arc: false,
            });
            chained_walk = Some(vec![(start, z_base), (end, z_base + derived_height)]);
        } else {
            let (ps, walk) = build_chained_pieces(
                start,
                ang_deg,
                width,
                z_base,
                z_base + derived_height,
                slope_pct,
                &bimc_landings,
            );
            pieces = ps;
            chained_walk = Some(walk);
        }
    } else if let Some(c) = el.get("curve") {
        // Legacy synthetic `.bimc` with `curve`
        if let (Some(s), Some(e)) = (pt2_from_val(c.get("start")), pt2_from_val(c.get("end"))) {
            let len = s.dist(e).max(1.0);
            let z0 = c
                .get("start")
                .and_then(Value::as_array)
                .and_then(|a| a.get(2))
                .and_then(Value::as_f64)
                .unwrap_or(z_base);
            let z1 = c
                .get("end")
                .and_then(Value::as_array)
                .and_then(|a| a.get(2))
                .and_then(Value::as_f64)
                .filter(|z| (z - z0).abs() > 1.0)
                .unwrap_or(z0 + explicit_height.unwrap_or(len * slope_ratio));
            derived_height = (z1 - z0).abs().max(1.0);
            if raw_slope_pct.is_none() {
                slope_ratio = derived_height / len;
            }
            let u = e.sub(s).unit();
            let n = u.perp().mul(width * 0.5);
            pieces.push(RampPiece {
                landing: false,
                left: vec![s.add(n), e.add(n)],
                right: vec![s.sub(n), e.sub(n)],
                z: (z0, z1),
                ring: vec![s.sub(n), e.sub(n), e.add(n), s.add(n)],
                start_cut: vec![s.add(n), s.sub(n)],
                end_cut: vec![e.add(n), e.sub(n)],
                walk: vec![s, e],
                arc_deg: 0.0,
                square_ends: true,
                from_arc: false,
            });
        }
    }

    // Apply `flipped` (`ramps::laid`): invert heights between base_z and top across all pieces.
    let top_z = pieces
        .iter()
        .map(|p| p.z.0.max(p.z.1))
        .fold(z_base, f64::max);
    if !pieces.is_empty() && top_z > z_base + 1e-6 {
        derived_height = top_z - z_base;
    }
    if flipped && !pieces.is_empty() {
        for p in &mut pieces {
            p.z = (z_base + top_z - p.z.0, z_base + top_z - p.z.1);
        }
        if let Some(ref mut walk) = chained_walk {
            for (_, z) in walk.iter_mut() {
                *z = z_base + top_z - *z;
            }
            walk.reverse();
        }
    }

    // Derive continuous 3D left/right railing polylines following BIMCraft's exact `stairs::railing` / `ramps::side`.
    let (left_rail_line, right_rail_line) = if !pieces.is_empty() {
        if is_path_or_sketch {
            let l_side = ramp_side_line(&pieces, flipped, true);
            let r_side = ramp_side_line(&pieces, flipped, false);
            (
                offset_walk_line(&l_side, -RAILING_INSET_MM),
                offset_walk_line(&r_side, RAILING_INSET_MM),
            )
        } else if let Some(ref walk) = chained_walk {
            let d = (width * 0.5 - RAILING_INSET_MM).max(0.0);
            (offset_walk_line(walk, d), offset_walk_line(walk, -d))
        } else {
            (Vec::new(), Vec::new())
        }
    } else {
        (Vec::new(), Vec::new())
    };

    // Convert pieces into IR runs (oriented uphill: z0 <= z1) and landings.
    let mut runs: Vec<IrRampRun> = Vec::new();
    let mut landings: Vec<IrRampLanding> = Vec::new();
    let mut flights: Vec<([f64; 3], [f64; 3], f64)> = Vec::new();
    let mut warned_mitre = false;
    let mut warned_arc_landing = false;

    let piece_iter: Vec<&RampPiece> = if flipped {
        pieces.iter().rev().collect()
    } else {
        pieces.iter().collect()
    };

    for p in piece_iter {
        if p.landing {
            if p.from_arc && !warned_arc_landing {
                warned_arc_landing = true;
                push_ramp_warning(
                    &mut warnings,
                    "BIMCRAFT_RAMP_ARC_LANDING_TESSELLATED",
                    id_str,
                    sync_key,
                    name,
                    "curved landing in ramp path was tessellated to a polygonal IR landing boundary.".to_string(),
                );
            }
            let elev = p.z.0;
            let lt = if solid {
                (elev - z_base).max(1.0)
            } else {
                thickness
            };
            if p.ring.len() >= 3 {
                landings.push(IrRampLanding {
                    elevation: elev,
                    thickness: lt,
                    boundary_xy: p.ring.iter().map(|q| [q.0, q.1]).collect(),
                });
            }
            continue;
        }

        // Orient flight uphill (`z.0 <= z.1`) so IR `height > 0`, `slope > 0`, and Revit sloped_floor/direct_shape climb cleanly.
        let mut fp = p.clone();
        if fp.z.0 > fp.z.1 {
            let new_left: Vec<P2> = fp.right.iter().rev().copied().collect();
            let new_right: Vec<P2> = fp.left.iter().rev().copied().collect();
            fp.left = new_left;
            fp.right = new_right;
            fp.walk.reverse();
            fp.z = (fp.z.1, fp.z.0);
            fp.arc_deg = -fp.arc_deg;
        }
        let rise = (fp.z.1 - fp.z.0).abs();
        let fw = fp
            .left
            .first()
            .zip(fp.right.first())
            .map_or(width, |(l, r)| l.dist(*r));

        if fp.from_arc {
            if !fp.square_ends && !warned_mitre {
                warned_mitre = true;
                push_ramp_warning(
                    &mut warnings,
                    "BIMCRAFT_RAMP_MITRED_ARC",
                    id_str,
                    sync_key,
                    name,
                    "curved ramp flight has mitred corner end(s); IR arc run approximates ends square to the arc tangent.".to_string(),
                );
            }
            let arc_runs = arc_piece_to_ir_runs(&fp, fw, slope_ratio);
            for ar in &arc_runs {
                match ar {
                    IrRampRun::Arc {
                        start, end, width, ..
                    }
                    | IrRampRun::Straight {
                        start, end, width, ..
                    } => {
                        flights.push((*start, *end, *width));
                    }
                    IrRampRun::Sketched { .. } => {}
                }
            }
            runs.extend(arc_runs);
        } else if is_rect_flight(&fp) {
            let m0 = fp.left[0].add(fp.right[0]).mul(0.5);
            let m1 = fp.left[1].add(fp.right[1]).mul(0.5);
            let len = m0.dist(m1).max(1.0);
            let sl = if rise > 1e-6 { rise / len } else { slope_ratio };
            let p0 = [m0.0, m0.1, fp.z.0];
            let p1 = [m1.0, m1.1, fp.z.1];
            flights.push((p0, p1, fw));
            runs.push(IrRampRun::Straight {
                start: p0,
                end: p1,
                width: fw,
                slope: sl,
            });
        } else if fp.left.len() == 2 && fp.right.len() == 2 {
            // Single quad with mitred or non-parallel edges
            if raw_sketch.is_none() && !warned_mitre {
                warned_mitre = true;
                push_ramp_warning(
                    &mut warnings,
                    "BIMCRAFT_RAMP_MITRED_FLIGHT",
                    id_str,
                    sync_key,
                    name,
                    "mitred flight corner without a landing cannot be represented exactly as a straight rectangular run; emitted as a sketched boundary run.".to_string(),
                );
            }
            let m0 = fp.left[0].add(fp.right[0]).mul(0.5);
            let m1 = fp.left[1].add(fp.right[1]).mul(0.5);
            let len = m0.dist(m1).max(1.0);
            let sl = if rise > 1e-6 { rise / len } else { slope_ratio };
            let p0 = [m0.0, m0.1, fp.z.0];
            let p1 = [m1.0, m1.1, fp.z.1];
            flights.push((p0, p1, fw));
            runs.push(IrRampRun::Sketched {
                start: p0,
                end: p1,
                width: fw,
                slope: sl,
                boundary_xy: fp.ring.iter().map(|q| [q.0, q.1]).collect(),
            });
        } else if fp.left.len() >= 3 && fp.left.len() == fp.right.len() {
            // Multi-segment sketched flight: decompose paired quads
            let zl = fp.heights(&fp.left);
            let zr = fp.heights(&fp.right);
            for k in 0..fp.left.len() - 1 {
                let (l0, l1, r0, r1) = (fp.left[k], fp.left[k + 1], fp.right[k], fp.right[k + 1]);
                let za = 0.5 * (zl[k] + zr[k]);
                let zb = 0.5 * (zl[k + 1] + zr[k + 1]);
                let ring = ccw(dedup_ring(vec![l0, l1, r1, r0]));
                if ring.len() < 3 || poly_area(&ring).abs() < 1.0 {
                    continue;
                }
                let m0 = l0.add(r0).mul(0.5);
                let m1 = l1.add(r1).mul(0.5);
                let len = m0.dist(m1);
                if len < 1.0 {
                    continue;
                }
                let qw = 0.5 * (l0.dist(r0) + l1.dist(r1));
                let qrise = (zb - za).abs();
                let sl = if qrise > 1e-6 { qrise / len } else { slope_ratio };
                let p0 = [m0.0, m0.1, za];
                let p1 = [m1.0, m1.1, zb];
                flights.push((p0, p1, qw));
                runs.push(IrRampRun::Sketched {
                    start: p0,
                    end: p1,
                    width: qw,
                    slope: sl,
                    boundary_xy: ring.iter().map(|q| [q.0, q.1]).collect(),
                });
            }
        }
    }

    // Legacy synthetic landings (with explicit `boundary` instead of BIMCraft `at`/`turn`)
    if landings.is_empty() {
        if let Some(raw_landings) = el.get("landings").and_then(Value::as_array) {
            for landing in raw_landings {
                if landing.get("at").is_some() {
                    continue;
                }
                if let Some(bnd) = landing.get("boundary").and_then(Value::as_array) {
                    let pts: Vec<[f64; 2]> = bnd
                        .iter()
                        .filter_map(|p| pt2_from_val(Some(p)).map(|q| [q.0, q.1]))
                        .collect();
                    if pts.len() >= 3 {
                        let elev = landing
                            .get("elevation")
                            .and_then(Value::as_f64)
                            .unwrap_or(z_base + derived_height * 0.5);
                        let lt = landing
                            .get("thickness")
                            .and_then(Value::as_f64)
                            .unwrap_or(thickness);
                        landings.push(IrRampLanding {
                            elevation: elev,
                            thickness: lt,
                            boundary_xy: pts,
                        });
                    }
                }
            }
        }
    }

    ExtractedRamp {
        level_name: lvl_name,
        level_elev: lvl_elev,
        base_offset,
        top_offset,
        top_level_name: top_lvl_info.map(|(n, _)| n.clone()),
        type_name: resolved_type_name,
        height: derived_height,
        width,
        thickness,
        solid,
        slope: slope_ratio,
        flights,
        left_rail_line,
        right_rail_line,
        runs,
        landings,
        warnings,
    }
}

fn ring_xy_to_curve_loop(pts: &[[f64; 2]], z: f64, origin_shift: [f64; 3]) -> Vec<Value> {
    if pts.len() < 3 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(pts.len());
    for i in 0..pts.len() {
        let a = pts[i];
        let b = pts[(i + 1) % pts.len()];
        if (b[0] - a[0]).hypot(b[1] - a[1]) < 1e-6 {
            continue;
        }
        out.push(json!({
            "type": "line",
            "start": [a[0] - origin_shift[0], a[1] - origin_shift[1], z - origin_shift[2]],
            "end": [b[0] - origin_shift[0], b[1] - origin_shift[1], z - origin_shift[2]]
        }));
    }
    out
}

/// Populate IR v0.3 `ramp` geometry fields (`curve` / `runs` / `landings` / `boundary` / `solid`).
/// Returns `true` if geometry was populated.
pub fn populate_ir_ramp_geometry(
    obj: &mut Map<String, Value>,
    ramp: &ExtractedRamp,
    el: &Value,
    origin_shift: [f64; 3],
) -> bool {
    if ramp.solid {
        obj.insert("solid".to_string(), json!(true));
    }

    let shift_pt = |p: [f64; 3]| -> [f64; 3] {
        [
            p[0] - origin_shift[0],
            p[1] - origin_shift[1],
            p[2] - origin_shift[2],
        ]
    };

    if ramp.runs.len() == 1 && ramp.landings.is_empty() {
        match &ramp.runs[0] {
            IrRampRun::Straight { start, end, .. } => {
                let s = shift_pt(*start);
                let e = shift_pt(*end);
                let len = (end[0] - start[0]).hypot(end[1] - start[1]);
                let ang_deg = (end[1] - start[1]).atan2(end[0] - start[0]).to_degrees();
                obj.insert(
                    "curve".to_string(),
                    json!({ "type": "line", "start": s, "end": e }),
                );
                obj.insert("start".to_string(), json!(s));
                obj.insert("end".to_string(), json!(e));
                obj.insert("angle_deg".to_string(), json!(ang_deg));
                obj.insert("length".to_string(), json!(len));
                return true;
            }
            IrRampRun::Arc {
                start,
                mid,
                end,
                arc_len,
                ..
            } => {
                let s = shift_pt(*start);
                let m = shift_pt(*mid);
                let e = shift_pt(*end);
                obj.insert(
                    "curve".to_string(),
                    json!({ "type": "arc", "start": s, "mid": m, "end": e }),
                );
                obj.insert("start".to_string(), json!(s));
                obj.insert("end".to_string(), json!(e));
                obj.insert("length".to_string(), json!(*arc_len));
                return true;
            }
            IrRampRun::Sketched {
                start,
                end,
                boundary_xy,
                ..
            } => {
                let bnd = ring_xy_to_curve_loop(boundary_xy, start[2], origin_shift);
                if bnd.len() >= 3 {
                    let s = shift_pt(*start);
                    let e = shift_pt(*end);
                    obj.insert("boundary".to_string(), Value::Array(bnd));
                    obj.insert(
                        "slope_arrow".to_string(),
                        json!({ "type": "line", "start": s, "end": e }),
                    );
                    obj.insert("start".to_string(), json!(s));
                    obj.insert("end".to_string(), json!(e));
                    return true;
                }
            }
        }
    }

    let mut has_geom = false;
    if !ramp.runs.is_empty() {
        let mut ir_runs = Vec::with_capacity(ramp.runs.len());
        for run in &ramp.runs {
            match run {
                IrRampRun::Straight {
                    start,
                    end,
                    width,
                    slope,
                } => {
                    let s = shift_pt(*start);
                    let e = shift_pt(*end);
                    let mut ro = Map::new();
                    ro.insert("type".to_string(), json!("straight"));
                    ro.insert("start".to_string(), json!(s));
                    ro.insert("end".to_string(), json!(e));
                    ro.insert("width".to_string(), json!(*width));
                    ro.insert("base_elevation".to_string(), json!(s[2]));
                    let dh = end[2] - start[2];
                    if dh.abs() > 1e-6 {
                        ro.insert("height".to_string(), json!(dh));
                    }
                    if *slope > 1e-6 {
                        ro.insert("slope".to_string(), json!(*slope));
                    }
                    ir_runs.push(Value::Object(ro));
                }
                IrRampRun::Arc {
                    start,
                    mid,
                    end,
                    width,
                    slope,
                    ..
                } => {
                    let s = shift_pt(*start);
                    let m = shift_pt(*mid);
                    let e = shift_pt(*end);
                    let mut ro = Map::new();
                    ro.insert("type".to_string(), json!("straight"));
                    ro.insert("start".to_string(), json!(s));
                    ro.insert("end".to_string(), json!(e));
                    ro.insert(
                        "curve".to_string(),
                        json!({ "type": "arc", "start": s, "mid": m, "end": e }),
                    );
                    ro.insert("width".to_string(), json!(*width));
                    ro.insert("base_elevation".to_string(), json!(s[2]));
                    let dh = end[2] - start[2];
                    if dh.abs() > 1e-6 {
                        ro.insert("height".to_string(), json!(dh));
                    }
                    if *slope > 1e-6 {
                        ro.insert("slope".to_string(), json!(*slope));
                    }
                    ir_runs.push(Value::Object(ro));
                }
                IrRampRun::Sketched {
                    start,
                    end,
                    width,
                    slope,
                    boundary_xy,
                } => {
                    let s = shift_pt(*start);
                    let e = shift_pt(*end);
                    let bnd = ring_xy_to_curve_loop(boundary_xy, start[2], origin_shift);
                    if bnd.len() >= 3 {
                        let mut ro = Map::new();
                        ro.insert("type".to_string(), json!("sketched"));
                        ro.insert("start".to_string(), json!(s));
                        ro.insert("end".to_string(), json!(e));
                        ro.insert("boundary".to_string(), Value::Array(bnd));
                        ro.insert("width".to_string(), json!(*width));
                        ro.insert("base_elevation".to_string(), json!(s[2]));
                        let dh = end[2] - start[2];
                        if dh.abs() > 1e-6 {
                            ro.insert("height".to_string(), json!(dh));
                        }
                        if *slope > 1e-6 {
                            ro.insert("slope".to_string(), json!(*slope));
                        }
                        ir_runs.push(Value::Object(ro));
                    }
                }
            }
        }
        if !ir_runs.is_empty() {
            obj.insert("runs".to_string(), Value::Array(ir_runs));
            has_geom = true;
        }
    } else if el.get("boundary").is_some() {
        // Legacy synthetic `.bimc` with direct `boundary`
        if let Some(arr) = el.get("boundary").and_then(Value::as_array) {
            let pts: Vec<[f64; 2]> = arr
                .iter()
                .filter_map(|p| pt2_from_val(Some(p)).map(|q| [q.0, q.1]))
                .collect();
            let z_base = ramp.level_elev + ramp.base_offset;
            let bnd = ring_xy_to_curve_loop(&pts, z_base, origin_shift);
            if bnd.len() >= 3 {
                obj.insert("boundary".to_string(), Value::Array(bnd));
                has_geom = true;
            }
        }
    }

    if !ramp.landings.is_empty() {
        let mut ir_landings = Vec::with_capacity(ramp.landings.len());
        for landing in &ramp.landings {
            let bnd = ring_xy_to_curve_loop(&landing.boundary_xy, landing.elevation, origin_shift);
            if bnd.len() >= 3 {
                ir_landings.push(json!({
                    "elevation": landing.elevation - origin_shift[2],
                    "thickness": landing.thickness,
                    "boundary": bnd
                }));
            }
        }
        if !ir_landings.is_empty() {
            obj.insert("landings".to_string(), Value::Array(ir_landings));
        }
    }

    has_geom
}

// ---------------------------------------------------------------------------
// IR -> BIMCraft (`write`) ramp reconstruction
// ---------------------------------------------------------------------------

struct WriteFlight {
    start: [f64; 3],
    end: [f64; 3],
    mid_arc: Option<[f64; 2]>,
    width: f64,
    slope_pct: f64,
}

fn read_pt3_mm(v: Option<&Value>, unit_scale: f64) -> Option<[f64; 3]> {
    let arr = v?.as_array()?;
    if arr.len() < 3 {
        return None;
    }
    let x = arr[0].as_f64()? * unit_scale;
    let y = arr[1].as_f64()? * unit_scale;
    let z = arr[2].as_f64()? * unit_scale;
    if x.is_finite() && y.is_finite() && z.is_finite() {
        Some([x, y, z])
    } else {
        None
    }
}

fn read_curve_loop_xy_mm(v: Option<&Value>, unit_scale: f64) -> Vec<P2> {
    let Some(arr) = v.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut pts = Vec::new();
    for seg in arr {
        if let Some(p) = read_pt3_mm(seg.get("start"), unit_scale) {
            pts.push(P2(p[0], p[1]));
        }
    }
    pts
}

/// Try to represent straight flights + landings as BIMCraft chained `landings: [{at, turn, ...}]`.
/// Verifies that `build_chained_pieces` reproduces every flight endpoint and landing bbox within 1 mm.
fn try_reconstruct_chained_landings(
    flights: &[WriteFlight],
    landings_xy: &[Vec<P2>],
    base_z: f64,
    total_height: f64,
    base_width: f64,
    base_slope_pct: f64,
) -> Option<(P2, f64, Vec<Value>)> {
    if flights.len() < 2 || landings_xy.len() + 1 != flights.len() {
        return None;
    }
    if flights.iter().any(|f| f.mid_arc.is_some()) {
        return None;
    }
    // Chained ramps share one global slope across all flights.
    if flights
        .iter()
        .any(|f| (f.slope_pct - base_slope_pct).abs() > 0.05)
    {
        return None;
    }

    let start = P2(flights[0].start[0], flights[0].start[1]);
    let dir0 = P2(
        flights[0].end[0] - flights[0].start[0],
        flights[0].end[1] - flights[0].start[1],
    );
    if dir0.length() < 1.0 {
        return None;
    }
    let angle_deg = dir0.1.atan2(dir0.0).to_degrees();

    let mut parsed_landings = Vec::with_capacity(landings_xy.len());
    let mut json_landings = Vec::with_capacity(landings_xy.len());

    for i in 0..landings_xy.len() {
        let f0 = &flights[i];
        let f1 = &flights[i + 1];
        let u0 = P2(f0.end[0] - f0.start[0], f0.end[1] - f0.start[1]).unit();
        let u1 = P2(f1.end[0] - f1.start[0], f1.end[1] - f1.start[1]).unit();
        let n0 = u0.perp();
        let dot = u0.dot(u1).clamp(-1.0, 1.0);
        let cross = u0.cross(u1);
        let mut turn = cross.atan2(dot).to_degrees();
        if (turn.abs() - 180.0).abs() < 1.0 {
            let e0 = P2(f0.end[0], f0.end[1]);
            let s1 = P2(f1.start[0], f1.start[1]);
            turn = if s1.sub(e0).dot(n0) >= 0.0 {
                180.0
            } else {
                -180.0
            };
        } else if turn.abs() < 1e-3 {
            turn = 0.0;
        } else if (turn - 90.0).abs() < 0.2 {
            turn = 90.0;
        } else if (turn + 90.0).abs() < 0.2 {
            turn = -90.0;
        }

        let at = f0.end[2] - base_z;
        let e0 = P2(f0.end[0], f0.end[1]);
        let depth = landings_xy[i]
            .iter()
            .map(|p| p.sub(e0).dot(u0))
            .fold(0.0_f64, f64::max);
        let default_d = if (turn.abs() - 90.0).abs() < 1e-9 {
            f1.width
        } else {
            f0.width
        };
        let custom_len = if (depth - default_d).abs() > 1.0 && depth > 10.0 {
            depth
        } else {
            0.0
        };
        let custom_w = if (f1.width - f0.width).abs() > 1.0 {
            f1.width
        } else {
            0.0
        };

        parsed_landings.push(BimcLanding {
            at,
            turn,
            width: custom_w,
            length: custom_len,
        });
        let mut lo = Map::new();
        lo.insert("at".to_string(), json!(at));
        lo.insert("turn".to_string(), json!(turn));
        if custom_len > 0.0 {
            lo.insert("length".to_string(), json!(custom_len));
        }
        if custom_w > 0.0 {
            lo.insert("width".to_string(), json!(custom_w));
        }
        json_landings.push(Value::Object(lo));
    }

    // Verify reconstructed chain matches all flight endpoints within 1.0 mm.
    let (sim_pieces, _) = build_chained_pieces(
        start,
        angle_deg,
        base_width,
        base_z,
        base_z + total_height,
        base_slope_pct,
        &parsed_landings,
    );
    let sim_flights: Vec<&RampPiece> = sim_pieces.iter().filter(|p| !p.landing).collect();
    if sim_flights.len() != flights.len() {
        return None;
    }
    for (sf, wf) in sim_flights.iter().zip(flights.iter()) {
        let sm0 = sf.left[0].add(sf.right[0]).mul(0.5);
        let sm1 = sf.left[1].add(sf.right[1]).mul(0.5);
        let w0 = P2(wf.start[0], wf.start[1]);
        let w1 = P2(wf.end[0], wf.end[1]);
        if sm0.dist(w0) > 1.0
            || sm1.dist(w1) > 1.0
            || (sf.z.0 - wf.start[2]).abs() > 1.0
            || (sf.z.1 - wf.end[2]).abs() > 1.0
        {
            return None;
        }
    }
    Some((start, angle_deg, json_landings))
}

/// Write a Scene IR v0.3 `ramp` element into a BIMCraft `.bimc` element record (`rec`) and
/// register its ramp type in `project["types"]["ramp"]` when needed.
///
/// A BIMCraft ramp rises from its level to `top_level`, or by `height`. It has no offsets and ignores such fields, so a
/// ramp that ends between levels is written by its height, and a base offset is kept for bimmux only and reported.
#[allow(clippy::too_many_arguments)]
pub fn write_ir_ramp_to_bimc(
    rec: &mut Map<String, Value>,
    el: &Value,
    project: &mut Map<String, Value>,
    level_guid_by_name: &HashMap<String, (String, f64)>,
    lvl_guid: &str,
    lvl_elev: f64,
    unit_scale: f64,
    diagnostics: &mut Vec<Value>,
) {
    let sync_key = el.get("sync_key").and_then(Value::as_str).unwrap_or("");
    let ramp_name = el.get("name").and_then(Value::as_str).unwrap_or("Ramp");
    let mut warn = |code: &str, detail: String| {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": code,
            "message": format!("Ramp '{}' (sync_key: {}): {}", ramp_name, sync_key, detail),
            "metrics": { "kind": "ramp", "sync_key": sync_key }
        }));
    };
    // Clear legacy/conflicting geometry keys so updates never leave stale fields.
    for stale in [
        "end",
        "length",
        "thickness",
        "representation",
        "runs",
        "boundary",
        "slope_arrow",
        "landings",
        "path",
        "sketch",
        "flipped",
        "line",
        "top_offset",
    ] {
        rec.remove(stale);
    }

    rec.insert("category".to_string(), json!("ramp"));
    rec.insert("level".to_string(), json!(lvl_guid));
    if let Some(name) = el.get("name").and_then(Value::as_str) {
        rec.insert("name".to_string(), json!(name));
    }
    let base_offset = el
        .get("base_offset")
        .and_then(Value::as_f64)
        .map(|v| v * unit_scale)
        .unwrap_or(0.0);
    if base_offset.abs() > 1e-6 {
        rec.insert("base_offset".to_string(), json!(base_offset));
        warn(
            "BIMCRAFT_RAMP_BASE_OFFSET_UNSUPPORTED",
            format!(
                "BIMCraft has no base offset for ramps and shows it on its level, {:.0} mm {} than it is.",
                base_offset.abs(),
                if base_offset > 0.0 { "lower" } else { "higher" }
            ),
        );
    } else {
        rec.remove("base_offset");
    }

    let defs = bimmux_ir::defaults::geometry_defaults();
    let base_z = lvl_elev + base_offset;
    let width = el
        .get("width")
        .and_then(Value::as_f64)
        .map(|w| w * unit_scale)
        .filter(|w| w.is_finite() && *w > 1.0)
        .unwrap_or(defs.ramp_width_mm);
    let thickness = el
        .get("thickness")
        .and_then(Value::as_f64)
        .map(|t| t * unit_scale)
        .filter(|t| t.is_finite() && *t > 1.0)
        .unwrap_or(200.0);
    let solid = el.get("solid").and_then(Value::as_bool).unwrap_or(false);
    let ir_slope_ratio = el
        .get("slope")
        .and_then(Value::as_f64)
        .filter(|s| s.is_finite() && *s > 1e-6)
        .unwrap_or(defs.ramp_default_slope);
    let base_slope_pct = ir_slope_ratio * 100.0;

    // Resolve or register BIMCraft ramp type (`types.ramp`).
    let desired_type_name = el
        .get("type_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            if solid {
                "Ramp - Solid".to_string()
            } else {
                format!("Ramp - {}mm", thickness.round() as i64)
            }
        });
    let existing_type_guid = project
        .get("library")
        .and_then(Value::as_object)
        .and_then(|lib| {
            lib.values().find_map(|entry| {
                let kind = entry.get("kind").and_then(Value::as_str)?;
                let name = entry.get("name").and_then(Value::as_str)?;
                if kind == "type:ramp" && name == desired_type_name {
                    entry.get("guid").and_then(Value::as_str).map(str::to_string)
                } else {
                    None
                }
            })
        });
    if let Some(types_obj) = project.get_mut("types").and_then(Value::as_object_mut) {
        let ramp_types_entry = types_obj
            .entry("ramp".to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        if let Some(rmap) = ramp_types_entry.as_object_mut() {
            rmap.entry(desired_type_name.clone()).or_insert_with(|| {
                if solid {
                    json!({ "thickness": thickness, "solid": true })
                } else {
                    json!({ "thickness": thickness })
                }
            });
        }
    }
    rec.insert(
        "type".to_string(),
        json!(existing_type_guid.unwrap_or(desired_type_name)),
    );

    // Collect flights from IR `runs` or top-level `curve`/`start`+`end`.
    let mut flights: Vec<WriteFlight> = Vec::new();
    if let Some(runs) = el
        .get("runs")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
    {
        for run in runs {
            let rw = run
                .get("width")
                .and_then(Value::as_f64)
                .map(|w| w * unit_scale)
                .filter(|w| w.is_finite() && *w > 1.0)
                .unwrap_or(width);
            let curve = run.get("curve");
            let is_arc = curve
                .and_then(|c| c.get("type"))
                .and_then(Value::as_str)
                .is_some_and(|t| t.eq_ignore_ascii_case("arc"));
            let s_opt = curve
                .and_then(|c| read_pt3_mm(c.get("start"), unit_scale))
                .or_else(|| read_pt3_mm(run.get("start"), unit_scale));
            let e_opt = curve
                .and_then(|c| read_pt3_mm(c.get("end"), unit_scale))
                .or_else(|| read_pt3_mm(run.get("end"), unit_scale));
            let m_opt = if is_arc {
                curve
                    .and_then(|c| read_pt3_mm(c.get("mid"), unit_scale))
                    .map(|p| [p[0], p[1]])
            } else {
                None
            };
            if let (Some(s), Some(e)) = (s_opt, e_opt) {
                let horiz = if let Some(m) = m_opt {
                    bimmux_geom::fit_arc_2d([s[0], s[1]], m, [e[0], e[1]])
                        .map(|a| a.radius * a.sweep.abs())
                        .unwrap_or_else(|| (e[0] - s[0]).hypot(e[1] - s[1]))
                } else {
                    (e[0] - s[0]).hypot(e[1] - s[1])
                };
                let sl_pct = run
                    .get("slope")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite() && *v > 1e-6)
                    .map(|v| v * 100.0)
                    .unwrap_or_else(|| {
                        let dh = (e[2] - s[2]).abs();
                        if horiz > 1.0 && dh > 1e-6 {
                            dh / horiz * 100.0
                        } else {
                            base_slope_pct
                        }
                    });
                flights.push(WriteFlight {
                    start: s,
                    end: e,
                    mid_arc: m_opt,
                    width: rw,
                    slope_pct: sl_pct,
                });
            }
        }
    } else {
        let curve = el.get("curve");
        let is_arc = curve
            .and_then(|c| c.get("type"))
            .and_then(Value::as_str)
            .is_some_and(|t| t.eq_ignore_ascii_case("arc"));
        let s_opt = curve
            .and_then(|c| read_pt3_mm(c.get("start"), unit_scale))
            .or_else(|| read_pt3_mm(el.get("start"), unit_scale));
        let e_opt = curve
            .and_then(|c| read_pt3_mm(c.get("end"), unit_scale))
            .or_else(|| read_pt3_mm(el.get("end"), unit_scale));
        let m_opt = if is_arc {
            curve
                .and_then(|c| read_pt3_mm(c.get("mid"), unit_scale))
                .map(|p| [p[0], p[1]])
        } else {
            None
        };
        if let (Some(s), Some(e)) = (s_opt, e_opt) {
            flights.push(WriteFlight {
                start: s,
                end: e,
                mid_arc: m_opt,
                width,
                slope_pct: base_slope_pct,
            });
        }
    }

    let landings_xy: Vec<Vec<P2>> = el
        .get("landings")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|l| read_curve_loop_xy_mm(l.get("boundary"), unit_scale))
                .filter(|pts| pts.len() >= 3)
                .collect()
        })
        .unwrap_or_default();

    let top_level = el
        .get("top_level")
        .and_then(Value::as_str)
        .and_then(|name| level_guid_by_name.get(name));
    let top_offset = el.get("top_offset").and_then(Value::as_f64).unwrap_or(0.0) * unit_scale;
    let rise_to_level = top_level
        .map(|(_, elev)| elev + top_offset - base_z)
        .filter(|h| h.is_finite() && *h > 1.0);
    let own_height = el
        .get("height")
        .and_then(Value::as_f64)
        .map(|h| h * unit_scale)
        .filter(|h| h.is_finite() && *h > 1.0);
    if let (Some(h), Some(to_level)) = (own_height, rise_to_level) {
        if (h - to_level).abs() > 1.0 {
            warn(
                "BIMCRAFT_RAMP_HEIGHT_CONFLICT",
                format!(
                    "its height is {:.0} mm, but its top level gives {:.0} mm; the height was written.",
                    h, to_level
                ),
            );
        }
    }
    let total_height = own_height
        .or(rise_to_level)
        .unwrap_or_else(|| {
            flights
                .iter()
                .map(|f| f.end[2].max(f.start[2]) - base_z)
                .fold(0.0_f64, f64::max)
                .max(600.0)
        });

    // The width of a flight wins over the ramp's; BIMCraft keeps the first one as the ramp's own.
    let width = flights.first().map_or(width, |f| f.width);
    let ends_on_level = top_level
        .filter(|(_, elev)| base_offset.abs() < 1e-6 && (elev - lvl_elev - total_height).abs() <= 0.5)
        .map(|(guid, _)| guid);
    rec.insert("top_level".to_string(), json!(ends_on_level));
    rec.insert("height".to_string(), json!(total_height));
    rec.insert("width".to_string(), json!(width));
    rec.insert("slope".to_string(), json!(base_slope_pct));

    if flights.is_empty() {
        rec.insert("start".to_string(), json!([0.0, 0.0]));
        rec.insert("angle".to_string(), json!(0.0));
        return;
    }

    // 1. Single straight flight with no landings -> plain BIMCraft chained ramp.
    if flights.len() == 1 && landings_xy.is_empty() && flights[0].mid_arc.is_none() {
        let f = &flights[0];
        let ang = (f.end[1] - f.start[1])
            .atan2(f.end[0] - f.start[0])
            .to_degrees();
        rec.insert("start".to_string(), json!([f.start[0], f.start[1]]));
        rec.insert("angle".to_string(), json!(ang));
        // BIMCraft gets the length from the height and the slope.
        let run = (f.end[0] - f.start[0]).hypot(f.end[1] - f.start[1]);
        if run > 1.0 && (total_height / (base_slope_pct * 0.01) - run).abs() > 1.0 {
            rec.insert("slope".to_string(), json!(total_height / run * 100.0));
        }
        return;
    }

    // 2. Uniform-slope chained ramp with landings -> BIMCraft `landings: [{at, turn, ...}]`.
    if let Some((start, angle_deg, json_landings)) = try_reconstruct_chained_landings(
        &flights,
        &landings_xy,
        base_z,
        total_height,
        width,
        base_slope_pct,
    ) {
        rec.insert("start".to_string(), json!([start.0, start.1]));
        rec.insert("angle".to_string(), json!(angle_deg));
        rec.insert("landings".to_string(), Value::Array(json_landings));
        return;
    }

    // 3. General path ramp (per-flight slopes, corner landings, arcs) -> BIMCraft `path`.
    if let Some(f) = flights.iter().find(|f| (f.width - width).abs() > 1.0) {
        warn(
            "BIMCRAFT_RAMP_FLIGHT_WIDTHS_UNSUPPORTED",
            format!(
                "BIMCraft gives this ramp one width: {:.0} mm was written, and its {:.0} mm flight got it too.",
                width, f.width
            ),
        );
    }
    let f0 = &flights[0];
    let ang0 = (f0.end[1] - f0.start[1])
        .atan2(f0.end[0] - f0.start[0])
        .to_degrees();
    rec.insert("start".to_string(), json!([f0.start[0], f0.start[1]]));
    rec.insert("angle".to_string(), json!(ang0));

    let mut path_segs: Vec<Value> = Vec::new();
    for i in 0..flights.len() {
        let f = &flights[i];
        let mut seg = Map::new();
        seg.insert("to".to_string(), json!([f.end[0], f.end[1]]));
        if let Some(m) = f.mid_arc {
            if let Some(arc) =
                bimmux_geom::fit_arc_2d([f.start[0], f.start[1]], m, [f.end[0], f.end[1]])
            {
                let sweep_deg = arc.sweep.to_degrees();
                if sweep_deg.abs() > 1e-4 {
                    seg.insert("arc".to_string(), json!(sweep_deg));
                }
            }
        }
        if (f.slope_pct - base_slope_pct).abs() > 1e-4 {
            seg.insert("slope".to_string(), json!(f.slope_pct));
        }
        let flight_idx = path_segs.len();
        path_segs.push(Value::Object(seg));

        if i + 1 < flights.len() {
            let next_f = &flights[i + 1];
            let e0 = P2(f.end[0], f.end[1]);
            let s1 = P2(next_f.start[0], next_f.start[1]);
            if e0.dist(s1) >= 1.0 {
                let a = P2(f.end[0] - f.start[0], f.end[1] - f.start[1]).unit();
                let b = P2(
                    next_f.end[0] - next_f.start[0],
                    next_f.end[1] - next_f.start[1],
                )
                .unit();
                let cross = a.cross(b);
                if cross.abs() >= 1e-6 {
                    if let Some(corner) = meet(e0, a, s1, b) {
                        let da = corner.sub(e0).dot(a);
                        let db = s1.sub(corner).dot(b);
                        let theta = a.dot(b).clamp(-1.0, 1.0).acos();
                        let setback = (width * 0.5) * (theta * 0.5).tan();
                        if da >= -1.0 && db >= -1.0 {
                            if da <= setback + 1.0 && db > setback + 1.0 {
                                // Previous flight ended square at the inside corner; landing runs corner -> s1.
                                if let Some(prev_obj) =
                                    path_segs.get_mut(flight_idx).and_then(Value::as_object_mut)
                                {
                                    prev_obj.insert("to".to_string(), json!([corner.0, corner.1]));
                                }
                                path_segs.push(json!({
                                    "to": [s1.0, s1.1],
                                    "landing": true
                                }));
                            } else if db <= setback + 1.0 && da > setback + 1.0 {
                                // Next flight starts square at the inside corner; landing runs e0 -> corner.
                                path_segs.push(json!({
                                    "to": [corner.0, corner.1],
                                    "landing": true
                                }));
                            } else if da > setback + 1.0 && db > setback + 1.0 {
                                // Two-segment L-landing around the corner.
                                path_segs.push(json!({
                                    "to": [corner.0, corner.1],
                                    "landing": true
                                }));
                                path_segs.push(json!({
                                    "to": [s1.0, s1.1],
                                    "landing": true
                                }));
                            } else {
                                path_segs.push(json!({
                                    "to": [corner.0, corner.1],
                                    "landing": true
                                }));
                            }
                            continue;
                        }
                    }
                }
                path_segs.push(json!({
                    "to": [s1.0, s1.1],
                    "landing": true
                }));
            }
        }
    }
    if !path_segs.is_empty() {
        rec.insert("path".to_string(), Value::Array(path_segs));
    }
}

#[cfg(test)]
mod write_tests {
    use crate::bimcraft::{convert_bimc_project, convert_ir_to_bimc_project_with_diagnostics};
    use serde_json::{json, Value};

    fn project(ramp: Value) -> Value {
        json!({
            "uid": 1,
            "types": { "ramp": { "Slab": { "thickness": 150.0 } } },
            "library": { "3": { "kind": "type:ramp", "name": "Slab", "guid": "tr" } },
            "elements": {
                "1": { "guid": "l1", "category": "level", "name": "L1", "elevation": 0.0 },
                "2": { "guid": "l2", "category": "level", "name": "L2", "elevation": 1000.0 },
                "10": ramp
            }
        })
    }

    fn native(top_level: Value, height: f64) -> Value {
        json!({ "guid": "r", "category": "ramp", "type": "tr", "level": "l1", "top_level": top_level, "height": height,
                "start": [0.0, 0.0], "angle": 0.0, "width": 1500.0, "slope": 10.0 })
    }

    fn read(p: &Value) -> Value {
        convert_bimc_project(p, None, None, "internal", None, false).unwrap()
    }

    fn ramp_mut(ir: &mut Value) -> &mut Value {
        ir["elements"].as_array_mut().unwrap().iter_mut().find(|e| e["kind"] == "ramp").unwrap()
    }

    /// Written BIMCraft record, warning codes, and `(height, length)` after reading it again.
    fn save(ir: &Value, base: Option<Value>) -> (Value, Vec<String>, (i64, i64)) {
        let r = convert_ir_to_bimc_project_with_diagnostics(ir, base, Some("t")).unwrap();
        let rec = r.project["elements"].as_object().unwrap().values().find(|e| e["category"] == "ramp").unwrap().clone();
        let codes = r.diagnostics.iter().filter_map(|d| d["code"].as_str().map(str::to_string)).collect();
        let mut again = read(&r.project);
        (rec, codes, size(ramp_mut(&mut again)))
    }

    fn size(ramp: &Value) -> (i64, i64) {
        let run = ramp.get("curve").unwrap_or(&ramp["runs"][0]);
        let run = run.get("curve").unwrap_or(run);
        let at = |end: &str, i: usize| run[end][i].as_f64().unwrap();
        let len = (at("end", 0) - at("start", 0)).hypot(at("end", 1) - at("start", 1));
        (ramp["height"].as_f64().unwrap().round() as i64, len.round() as i64)
    }

    #[test]
    fn ramp_ending_between_levels_keeps_its_height_and_length() {
        let mut rec = native(json!("l2"), 0.0);
        rec["top_offset"] = json!(-400.0);
        let p = project(rec);
        let mut ir = read(&p);
        assert_eq!(size(ramp_mut(&mut ir)), (600, 6000));
        assert_eq!(ramp_mut(&mut ir)["top_offset"], -400.0);
        for base in [None, Some(p)] {
            let (rec, codes, again) = save(&ir, base);
            assert_eq!(again, (600, 6000));
            // BIMCraft knows no top offset, so the level must not define the height.
            assert_eq!((&rec["top_level"], &rec["height"]), (&Value::Null, &json!(600.0)));
            assert!(rec.get("top_offset").is_none());
            assert!(codes.is_empty(), "{:?}", codes);
        }
    }

    #[test]
    fn ramp_ending_on_a_level_stays_bound_to_it() {
        let p = project(native(json!("l2"), 0.0));
        for base in [None, Some(p.clone())] {
            let (rec, codes, again) = save(&read(&p), base);
            assert!(rec["top_level"].is_string());
            assert_eq!(again, (1000, 10000));
            assert!(codes.is_empty(), "{:?}", codes);
        }
    }

    #[test]
    fn edited_ramp_height_and_length_are_written() {
        let p = project(native(json!("l2"), 0.0));
        let mut ir = read(&p);
        ramp_mut(&mut ir)["height"] = json!(800.0);
        let (_, codes, again) = save(&ir, Some(p));
        assert_eq!(again, (800, 10000));
        assert_eq!(codes, ["BIMCRAFT_RAMP_HEIGHT_CONFLICT"]);
    }

    #[test]
    fn ramp_base_offset_is_reported() {
        let mut rec = native(json!("l2"), 0.0);
        rec["base_offset"] = json!(300.0);
        let (rec, codes, again) = save(&read(&project(rec)), None);
        assert_eq!(again, (700, 7000));
        assert_eq!((&rec["top_level"], &rec["height"]), (&Value::Null, &json!(700.0)));
        assert_eq!(codes, ["BIMCRAFT_RAMP_BASE_OFFSET_UNSUPPORTED"]);
    }

    #[test]
    fn ramp_in_metres_keeps_its_sizes() {
        let run = |x0: f64, x1: f64, z0: f64, z1: f64| {
            json!({ "type": "straight", "width": 0.9, "start": [x0, 0.0, z0], "end": [x1, 0.0, z1], "slope": 0.1 })
        };
        for geometry in [
            json!({ "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [6.0, 0.0, 0.6] } }),
            json!({ "runs": [run(0.0, 3.0, 0.0, 0.3), run(4.5, 7.5, 0.3, 0.6)],
                    "landings": [{ "elevation": 0.3, "boundary": [
                        { "type": "line", "start": [3.0, -0.45, 0.3], "end": [4.5, -0.45, 0.3] },
                        { "type": "line", "start": [4.5, -0.45, 0.3], "end": [4.5, 0.45, 0.3] },
                        { "type": "line", "start": [4.5, 0.45, 0.3], "end": [3.0, 0.45, 0.3] },
                        { "type": "line", "start": [3.0, 0.45, 0.3], "end": [3.0, -0.45, 0.3] }] }] }),
        ] {
            let mut ramp = json!({ "kind": "ramp", "sync_key": "r", "level": "L1", "height": 0.6, "slope": 0.1, "thickness": 0.15 });
            ramp.as_object_mut().unwrap().extend(geometry.as_object().unwrap().clone());
            if ramp.get("curve").is_some() {
                ramp["width"] = json!(0.9);
            }
            let ir = json!({ "schema_version": "0.3", "units": "m", "elements": [
                { "kind": "level", "sync_key": "l", "name": "L1", "elevation": 0.0 }, ramp] });
            let r = convert_ir_to_bimc_project_with_diagnostics(&ir, None, Some("t")).unwrap();
            assert_eq!(r.project["types"]["ramp"]["Ramp - 150mm"]["thickness"], 150.0);
            let back = read(&r.project);
            let back = back["elements"].as_array().unwrap().iter().find(|e| e["kind"] == "ramp").unwrap().clone();
            assert_eq!((back["height"].as_f64(), back["thickness"].as_f64()), (Some(600.0), Some(150.0)));
            let widths: Vec<f64> = match back["runs"].as_array() {
                Some(runs) if !runs.is_empty() => runs.iter().map(|r| r["width"].as_f64().unwrap()).collect(),
                _ => vec![back["width"].as_f64().unwrap()],
            };
            assert!(widths.iter().all(|w| (w - 900.0).abs() < 1.0), "{:?} in {}", widths, back);
        }
    }
    #[test]
    fn flight_widths_are_kept_or_reported() {
        // One slope gives a chain, where a landing can change the width; two slopes give a path, which has one width.
        for (z, widths, codes) in [
            (600.0, [1000.0, 1300.0], vec![]),
            (450.0, [1000.0, 1000.0], vec!["BIMCRAFT_RAMP_FLIGHT_WIDTHS_UNSUPPORTED"]),
        ] {
            let ir = json!({ "schema_version": "0.3", "units": "mm", "elements": [
                { "kind": "level", "sync_key": "l", "name": "L1", "elevation": 0.0 },
                { "kind": "ramp", "sync_key": "r", "level": "L1", "height": z, "slope": 0.1, "runs": [
                    { "type": "straight", "width": 1000.0, "start": [0.0, 0.0, 0.0], "end": [3000.0, 0.0, 300.0], "slope": 0.1 },
                    { "type": "straight", "width": 1300.0, "start": [4500.0, 0.0, 300.0], "end": [7500.0, 0.0, z],
                      "slope": (z - 300.0) / 3000.0 }],
                  "landings": [{ "elevation": 300.0, "boundary": [
                    { "type": "line", "start": [3000.0, -650.0, 300.0], "end": [4500.0, -650.0, 300.0] },
                    { "type": "line", "start": [4500.0, -650.0, 300.0], "end": [4500.0, 650.0, 300.0] },
                    { "type": "line", "start": [4500.0, 650.0, 300.0], "end": [3000.0, 650.0, 300.0] },
                    { "type": "line", "start": [3000.0, 650.0, 300.0], "end": [3000.0, -650.0, 300.0] }] }] }] });
            let r = convert_ir_to_bimc_project_with_diagnostics(&ir, None, Some("t")).unwrap();
            let got: Vec<&str> = r.diagnostics.iter().filter_map(|d| d["code"].as_str()).collect();
            assert_eq!(got, codes);
            let mut back = read(&r.project);
            let runs = ramp_mut(&mut back)["runs"].as_array().unwrap().clone();
            assert_eq!(runs.iter().map(|r| r["width"].as_f64().unwrap()).collect::<Vec<_>>(), widths);
        }
    }
}
