//! Site boundaries (`property_line`): a vertical strip of constant height and zero thickness
//! whose lower edge follows the terrain.

use crate::primitives::{extract_curve_loop_xy, fit_arc_2d, parse_pt3, positive_f64, RawMesh};
use crate::toposolid::{parse_toposolid_points, parse_toposolid_split_lines, triangulate_toposolid_surface};
use serde_json::{json, Value};
use std::collections::HashMap;

/// Strip height when the element has no `height`.
pub const PROPERTY_LINE_DEFAULT_HEIGHT_MM: f64 = 1000.0;
/// Largest allowed distance between the strip and the terrain below it.
const DRAPE_TOL_MM: f64 = 5.0;
/// A boundary this close to the terrain edge still lies on that terrain.
const EDGE_TOL_MM: f64 = 20.0;
/// Horizontal length of the slope that replaces a vertical step of the terrain (a curb).
const STEP_RUN_MM: f64 = 5.0;
const SAME_POINT_MM: f64 = 1.0;
/// Largest distance between an arc of the boundary and its chords.
const ARC_TOL_MM: f64 = 5.0;

/// Points of an arc without its end. The Revit add-in uses the same rule (`PropertyLineArc`).
fn arc_points(a: [f64; 3], mid: [f64; 3], b: [f64; 3]) -> Vec<[f64; 3]> {
    let Some(arc) = fit_arc_2d([a[0], a[1]], [mid[0], mid[1]], [b[0], b[1]]) else {
        return vec![a];
    };
    let step = 2.0 * (1.0 - (ARC_TOL_MM / arc.radius).min(1.0)).acos();
    let n = (arc.sweep.abs() / step).ceil().clamp(8.0, 720.0);
    let mut out = vec![a];
    out.extend((1..n as usize).map(|i| {
        let t = i as f64 / n;
        let p = arc.point_at_t(t);
        [p[0], p[1], a[2] + (b[2] - a[2]) * t]
    }));
    out
}

/// Boundary ring in mm without the repeated closing point. Accepts points and loops of lines and arcs.
/// Any other curve gives an empty ring, so a boundary is never built with a missing part.
pub fn parse_property_line_ring(el: &Value, scale: f64) -> Vec<[f64; 3]> {
    let Some(bnd) = el.get("boundary").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut ring: Vec<[f64; 3]> = Vec::with_capacity(bnd.len());
    let mut push = |p: [f64; 3]| {
        if p.iter().all(|c| c.is_finite())
            && ring.last().is_none_or(|q| (q[0] - p[0]).hypot(q[1] - p[1]) > SAME_POINT_MM)
        {
            ring.push(p);
        }
    };
    for item in bnd {
        if item.is_array() {
            if let Some(p) = parse_pt3(item, scale) {
                push(p);
            }
        } else {
            let kind = item.get("type").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
            let pt = |key: &str| item.get(key).and_then(|p| parse_pt3(p, scale));
            match (kind.as_str(), pt("start"), pt("mid"), pt("end")) {
                ("line", Some(start), _, _) => push(start),
                ("arc", Some(start), Some(mid), Some(end)) => {
                    arc_points(start, mid, end).into_iter().for_each(&mut push)
                }
                _ => return Vec::new(),
            }
        }
    }
    while ring.len() > 1 {
        let (a, b) = (ring[0], ring[ring.len() - 1]);
        if (a[0] - b[0]).hypot(a[1] - b[1]) > SAME_POINT_MM {
            break;
        }
        ring.pop();
    }
    if ring.len() < 3 {
        ring.clear();
    }
    ring
}

/// Strip height in mm.
pub fn property_line_height_mm(el: &Value, scale: f64) -> f64 {
    positive_f64(el.get("height")).map_or(PROPERTY_LINE_DEFAULT_HEIGHT_MM, |h| h * scale)
}

/// Open vertical strip: two triangles for every boundary segment.
pub fn build_property_line_mesh(el: &Value, scale: f64) -> Option<RawMesh> {
    let ring = parse_property_line_ring(el, scale);
    if ring.is_empty() {
        return None;
    }
    let h = property_line_height_mm(el, scale);
    let n = ring.len();
    let mut verts = ring.clone();
    verts.extend(ring.iter().map(|p| [p[0], p[1], p[2] + h]));
    let mut tris = Vec::with_capacity(n * 2);
    for i in 0..n {
        let j = (i + 1) % n;
        let (a, b, c, d) = (i as u32, j as u32, (j + n) as u32, (i + n) as u32);
        tris.push([a, b, c]);
        tris.push([a, c, d]);
    }
    Some((verts, tris))
}

struct TerrainTriangle {
    p: [[f64; 3]; 3],
    min: [f64; 2],
    max: [f64; 2],
}

impl TerrainTriangle {
    /// Horizontal distance from `q` to the triangle and the height of the nearest point on it.
    fn sample(&self, q: [f64; 2]) -> (f64, f64) {
        let [a, b, c] = self.p;
        let cross = |o: [f64; 3], u: [f64; 3], v: [f64; 2]| {
            (u[0] - o[0]) * (v[1] - o[1]) - (u[1] - o[1]) * (v[0] - o[0])
        };
        let area = cross(a, b, [c[0], c[1]]);
        let (wa, wb, wc) = (cross(b, c, q) / area, cross(c, a, q) / area, cross(a, b, q) / area);
        if wa >= 0.0 && wb >= 0.0 && wc >= 0.0 {
            return (0.0, wa * a[2] + wb * b[2] + wc * c[2]);
        }
        let mut best = (f64::INFINITY, a[2]);
        for (u, v) in [(a, b), (b, c), (c, a)] {
            let d = [v[0] - u[0], v[1] - u[1]];
            let len_sq = d[0] * d[0] + d[1] * d[1];
            let t = (((q[0] - u[0]) * d[0] + (q[1] - u[1]) * d[1]) / len_sq).clamp(0.0, 1.0);
            let dist = (q[0] - u[0] - t * d[0]).hypot(q[1] - u[1] - t * d[1]);
            if dist < best.0 {
                best = (dist, u[2] + t * (v[2] - u[2]));
            }
        }
        best
    }
}

fn terrain_triangles(elements: &[Value], scale: f64) -> Vec<TerrainTriangle> {
    let level_z: HashMap<String, f64> = elements
        .iter()
        .filter(|e| e.get("kind").and_then(Value::as_str) == Some("level"))
        .filter_map(|e| {
            Some((
                e.get("name")?.as_str()?.to_lowercase(),
                e.get("elevation")?.as_f64()? * scale,
            ))
        })
        .collect();
    let mut out = Vec::new();
    for el in elements {
        if el.get("kind").and_then(Value::as_str) != Some("toposolid") {
            continue;
        }
        let Some(bnd) = el.get("boundary").and_then(Value::as_array) else {
            continue;
        };
        let (outer, first_z) = extract_curve_loop_xy(bnd, scale);
        let holes: Vec<Vec<[f64; 2]>> = el
            .get("openings")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|op| op.as_array().or_else(|| op.get("boundary").and_then(Value::as_array)))
            .map(|segs| extract_curve_loop_xy(segs, scale).0)
            .filter(|h| h.len() >= 3)
            .collect();
        let base = el
            .get("level")
            .and_then(Value::as_str)
            .and_then(|l| level_z.get(&l.to_lowercase()).copied())
            .or(first_z)
            .unwrap_or(0.0);
        let z_top = base + el.get("offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
        let Some(surf) = triangulate_toposolid_surface(
            &outer,
            &holes,
            &parse_toposolid_points(el, scale),
            &parse_toposolid_split_lines(el, scale),
            z_top,
        ) else {
            continue;
        };
        for t in &surf.tris {
            let p = t.map(|i| [surf.verts_2d[i][0], surf.verts_2d[i][1], surf.verts_z[i]]);
            out.push(TerrainTriangle {
                p,
                min: [0, 1].map(|k| p.iter().map(|v| v[k]).fold(f64::INFINITY, f64::min)),
                max: [0, 1].map(|k| p.iter().map(|v| v[k]).fold(f64::NEG_INFINITY, f64::max)),
            });
        }
    }
    out
}

/// Terrain profile along `a -> b` as `(distance, height)`; `None` where there is no terrain.
fn terrain_profile(a: [f64; 2], b: [f64; 2], terrain: &[TerrainTriangle]) -> Vec<(f64, Option<f64>)> {
    let len = (b[0] - a[0]).hypot(b[1] - a[1]);
    let dir = [(b[0] - a[0]) / len, (b[1] - a[1]) / len];
    let at = |s: f64| [a[0] + dir[0] * s, a[1] + dir[1] * s];
    // (along, across) coordinates of a terrain point relative to the segment
    let local = |p: [f64; 3]| {
        let d = [p[0] - a[0], p[1] - a[1]];
        (d[0] * dir[0] + d[1] * dir[1], d[1] * dir[0] - d[0] * dir[1])
    };
    let near: Vec<&TerrainTriangle> = terrain
        .iter()
        .filter(|t| (0..2).all(|k| {
            t.min[k] <= a[k].max(b[k]) + EDGE_TOL_MM && t.max[k] >= a[k].min(b[k]) - EDGE_TOL_MM
        }))
        .collect();

    let mut stations = vec![0.0, len];
    for t in &near {
        let l = t.p.map(local);
        for i in 0..3 {
            let ((s0, d0), (s1, d1)) = (l[i], l[(i + 1) % 3]);
            if d0.abs() <= EDGE_TOL_MM {
                stations.push(s0);
            }
            if (d0 < 0.0) != (d1 < 0.0) {
                stations.push(s0 + (s1 - s0) * d0 / (d0 - d1));
            }
        }
    }
    stations.retain(|s| (0.0..=len).contains(s));
    stations.sort_by(f64::total_cmp);
    stations.dedup_by(|x, y| *x - *y <= SAME_POINT_MM);
    if len - stations[stations.len() - 1] > 0.0 {
        // `dedup` keeps the first of two close stations; the segment end must stay exact.
        if stations.len() > 1 {
            stations.pop();
        }
        stations.push(len);
    }

    let mut out: Vec<(f64, Option<f64>)> = Vec::with_capacity(stations.len() + 4);
    for w in stations.windows(2) {
        let (s0, s1) = (w[0], w[1]);
        let mid = at((s0 + s1) * 0.5);
        // Terrain exactly under the line wins over terrain that only comes close to it.
        let hits: Vec<(f64, f64, &TerrainTriangle)> = near
            .iter()
            .map(|t| {
                let (d, z) = t.sample(mid);
                (d, z, *t)
            })
            .filter(|h| h.0 <= EDGE_TOL_MM)
            .collect();
        let exact = hits.iter().any(|h| h.0 <= 0.0);
        let top = hits
            .iter()
            .filter(|h| !exact || h.0 <= 0.0)
            .max_by(|x, y| x.1.total_cmp(&y.1));
        let (z0, z1) = match top {
            Some((_, _, t)) => (Some(t.sample(at(s0)).1), Some(t.sample(at(s1)).1)),
            None => (None, None),
        };
        match out.last().copied() {
            Some((s, prev)) => {
                let step = match (prev, z0) {
                    (Some(p), Some(z)) => (p - z).abs() > DRAPE_TOL_MM,
                    _ => false,
                };
                if step && s1 - s0 > 2.0 * STEP_RUN_MM {
                    out.push((s + STEP_RUN_MM, z0));
                } else if prev.is_none() {
                    out.last_mut().unwrap().1 = z0;
                }
            }
            None => out.push((s0, z0)),
        }
        out.push((s1, z1));
    }
    out
}

/// Indices kept by Douglas-Peucker with a height tolerance.
fn simplify_profile(profile: &[(f64, f64)], tol: f64) -> Vec<usize> {
    let mut keep = vec![0, profile.len() - 1];
    let mut stack = vec![(0, profile.len() - 1)];
    while let Some((i, j)) = stack.pop() {
        let ((s0, z0), (s1, z1)) = (profile[i], profile[j]);
        let worst = (i + 1..j)
            .map(|k| {
                let (s, z) = profile[k];
                (k, (z - z0 - (z1 - z0) * (s - s0) / (s1 - s0)).abs())
            })
            .max_by(|x, y| x.1.total_cmp(&y.1));
        if let Some((k, _)) = worst.filter(|w| w.1 > tol) {
            keep.push(k);
            stack.push((i, k));
            stack.push((k, j));
        }
    }
    keep.sort_unstable();
    keep
}

/// Ring that follows the top of the terrain, or `None` when no terrain lies under the ring.
fn drape_ring(ring: &[[f64; 3]], terrain: &[TerrainTriangle]) -> Option<Vec<[f64; 3]>> {
    let n = ring.len();
    let mut pts: Vec<([f64; 2], Option<f64>)> = Vec::new();
    let mut corners = Vec::with_capacity(n + 1);
    for i in 0..n {
        let (p, q) = (ring[i], ring[(i + 1) % n]);
        let (a, b) = ([p[0], p[1]], [q[0], q[1]]);
        let len = (b[0] - a[0]).hypot(b[1] - a[1]);
        let mut profile = terrain_profile(a, b, terrain);
        // The next segment starts at the same corner.
        let end_z = profile.pop().and_then(|e| e.1);
        if let Some((_, z)) = pts.last_mut().filter(|_| i > 0) {
            // `pts` ends with the corner shared with the previous segment.
            *z = match (*z, profile[0].1) {
                (Some(u), Some(v)) => Some(u.max(v)),
                (u, v) => u.or(v),
            };
            profile.remove(0);
        }
        corners.push(if i == 0 { 0 } else { pts.len() - 1 });
        pts.extend(
            profile
                .iter()
                .map(|&(s, z)| ([a[0] + (b[0] - a[0]) * s / len, a[1] + (b[1] - a[1]) * s / len], z)),
        );
        pts.push((b, end_z));
    }
    // Close: the last point repeats the first corner.
    let last = pts.pop()?;
    pts[0].1 = match (pts[0].1, last.1) {
        (Some(u), Some(v)) => Some(u.max(v)),
        (u, v) => u.or(v),
    };

    // Bridge stretches without terrain between their neighbours.
    let m = pts.len();
    let dist = |i: usize, j: usize| {
        let (p, q) = (pts[i % m].0, pts[j % m].0);
        (p[0] - q[0]).hypot(p[1] - q[1])
    };
    let start = pts.iter().position(|p| p.1.is_some())?;
    let mut z: Vec<f64> = pts.iter().map(|p| p.1.unwrap_or(0.0)).collect();
    let mut i = start;
    while i < start + m {
        let mut j = i + 1;
        while j < start + m && pts[j % m].1.is_none() {
            j += 1;
        }
        if j > i + 1 {
            let total: f64 = (i..j).map(|k| dist(k, k + 1)).sum();
            let (z0, z1) = (z[i % m], z[j % m]);
            let mut run = 0.0;
            for k in i + 1..j {
                run += dist(k - 1, k);
                z[k % m] = z0 + (z1 - z0) * run / total;
            }
        }
        i = j;
    }

    let mut out = Vec::new();
    for (c, &from) in corners.iter().enumerate() {
        let to = corners.get(c + 1).copied().unwrap_or(m);
        let mut s = 0.0;
        let profile: Vec<(f64, f64)> = (from..=to)
            .map(|k| {
                if k > from {
                    s += dist(k - 1, k);
                }
                (s, z[k % m])
            })
            .collect();
        for k in simplify_profile(&profile, DRAPE_TOL_MM) {
            if from + k < to {
                let p = pts[from + k].0;
                out.push([p[0], p[1], z[from + k]]);
            }
        }
    }
    Some(out)
}

/// Lay every `property_line` on the toposolids of the same model.
///
/// New vertices appear where the terrain bends, so the strip stays within 5 mm of it. Boundaries
/// without terrain below keep their own heights. Returns the number of changed boundaries.
pub fn drape_property_lines(elements: &mut [Value], scale: f64) -> usize {
    if !elements
        .iter()
        .any(|e| e.get("kind").and_then(Value::as_str) == Some("property_line"))
    {
        return 0;
    }
    let terrain = terrain_triangles(elements, scale);
    if terrain.is_empty() {
        return 0;
    }
    let mut changed = 0;
    for el in elements.iter_mut() {
        if el.get("kind").and_then(Value::as_str) != Some("property_line") {
            continue;
        }
        let ring = parse_property_line_ring(el, scale);
        if ring.is_empty() {
            continue;
        }
        if let Some(draped) = drape_ring(&ring, &terrain) {
            let round = |v: f64| (v / scale * 1e4).round() / 1e4;
            el["boundary"] = draped
                .iter()
                .map(|p| json!([round(p[0]), round(p[1]), round(p[2])]))
                .collect();
            changed += 1;
        }
    }
    changed
}

/// Remove vertices that only carry heights: the plan outline keeps its corners.
pub fn drop_collinear_xy(ring: &mut Vec<[f64; 2]>, tol_mm: f64) {
    let mut i = 0;
    while ring.len() > 3 && i < ring.len() {
        let n = ring.len();
        let (a, p, b) = (ring[(i + n - 1) % n], ring[i], ring[(i + 1) % n]);
        let d = [b[0] - a[0], b[1] - a[1]];
        let len = d[0].hypot(d[1]);
        let along = ((p[0] - a[0]) * d[0] + (p[1] - a[1]) * d[1]) / len.max(1e-9);
        let off = ((p[0] - a[0]) * d[1] - (p[1] - a[1]) * d[0]).abs() / len.max(1e-9);
        if len > 1e-6 && off <= tol_mm && along > 0.0 && along < len {
            ring.remove(i);
        } else {
            i += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loop_xy(pts: &[[f64; 2]]) -> Value {
        (0..pts.len())
            .map(|i| {
                let (a, b) = (pts[i], pts[(i + 1) % pts.len()]);
                json!({ "type": "line", "start": [a[0], a[1], 0.0], "end": [b[0], b[1], 0.0] })
            })
            .collect()
    }

    fn topo(key: &str, outer: &[[f64; 2]], points: Value) -> Value {
        json!({ "sync_key": key, "kind": "toposolid", "level": "L1", "thickness_mm": 100.0,
                "boundary": loop_xy(outer), "points": points })
    }

    fn plot(pts: Value) -> Value {
        json!({ "sync_key": "plot", "kind": "property_line", "level": "L1", "boundary": pts })
    }

    fn level() -> Value {
        json!({ "sync_key": "l1", "kind": "level", "name": "L1", "elevation": 500.0 })
    }

    fn ring_z_at(ring: &[[f64; 3]], q: [f64; 2]) -> f64 {
        for i in 0..ring.len() {
            let (a, b) = (ring[i], ring[(i + 1) % ring.len()]);
            let len = (b[0] - a[0]).hypot(b[1] - a[1]);
            let t = ((q[0] - a[0]) * (b[0] - a[0]) + (q[1] - a[1]) * (b[1] - a[1])) / (len * len);
            let off = (a[0] + t * (b[0] - a[0]) - q[0]).hypot(a[1] + t * (b[1] - a[1]) - q[1]);
            if (-1e-9..=1.0 + 1e-9).contains(&t) && off < 0.01 {
                return a[2] + t * (b[2] - a[2]);
            }
        }
        panic!("{q:?} is not on the ring");
    }

    const SQUARE: [[f64; 2]; 4] = [[0.0, 0.0], [10000.0, 0.0], [10000.0, 10000.0], [0.0, 10000.0]];

    #[test]
    fn strip_has_constant_height_and_no_volume() {
        let el = plot(json!([[0, 0, 100], [10000, 0, 300], [10000, 10000, 200], [0, 10000, 0], [0, 0, 100]]));
        let (v, t) = build_property_line_mesh(&el, 1.0).unwrap();
        assert_eq!((v.len(), t.len()), (8, 8));
        for i in 0..4 {
            assert_eq!(v[i + 4][2] - v[i][2], PROPERTY_LINE_DEFAULT_HEIGHT_MM);
        }
        assert!(!crate::csg::mesh_is_closed(&(v, t)));
        let mut metres = plot(json!([[0, 0, 0], [10, 0, 0], [10, 10, 0]]));
        assert_eq!(build_property_line_mesh(&metres, 1000.0).unwrap().0[3][2], 1000.0);
        metres["height"] = json!(0.5);
        assert_eq!(property_line_height_mm(&metres, 1000.0), 500.0);
    }

    #[test]
    fn arcs_are_followed_and_other_curves_are_refused() {
        let line = |a: [f64; 3], b: [f64; 3]| json!({ "type": "line", "start": a, "end": b });
        let arc = |a: [f64; 3], m: [f64; 3], b: [f64; 3]| json!({ "type": "arc", "start": a, "mid": m, "end": b });
        // A 10 x 10 m plot with a half circle to x = 15000; the ground rises 800 mm along it.
        let bulge = plot(json!([
            line([0.0, 0.0, 0.0], [10000.0, 0.0, 0.0]),
            arc([10000.0, 0.0, 0.0], [15000.0, 5000.0, 400.0], [10000.0, 10000.0, 800.0]),
            line([10000.0, 10000.0, 800.0], [0.0, 10000.0, 0.0]),
            line([0.0, 10000.0, 0.0], [0.0, 0.0, 0.0]),
        ]));
        let ring = parse_property_line_ring(&bulge, 1.0);
        // Half a turn with R = 5000 and 5 mm tolerance: 36 chords. The add-in test expects the same number.
        assert_eq!(ring.len(), 39);
        let top = ring.iter().find(|p| (p[0] - 15000.0).abs() < 1e-6).expect("arc middle");
        assert!((top[1] - 5000.0).abs() < 1e-6 && (top[2] - 400.0).abs() < 1e-6, "{top:?}");

        let circle = plot(json!([
            arc([0.0, 0.0, 0.0], [5.0, 5.0, 0.0], [10.0, 0.0, 0.0]),
            arc([10.0, 0.0, 0.0], [5.0, -5.0, 0.0], [0.0, 0.0, 0.0]),
        ]));
        assert_eq!(parse_property_line_ring(&circle, 1000.0).len(), 72);

        let mut spline = bulge.clone();
        spline["boundary"][1] = json!({ "type": "nurbs", "degree": 1, "knots": [0, 0, 1, 1],
            "control_points": [[10000, 0, 0], [10000, 10000, 0]] });
        assert!(build_property_line_mesh(&spline, 1.0).is_none());
    }

    #[test]
    fn boundary_follows_a_ridge_between_its_corners() {
        // The ridge x = 5000 rises 600 mm; the plot runs across it well inside the terrain.
        let ground = topo(
            "ground",
            &SQUARE,
            json!([[0, 0, 0], [10000, 0, 0], [10000, 10000, 0], [0, 10000, 0], [5000, 0, 600], [5000, 10000, 600]]),
        );
        let mut els = vec![level(), ground, plot(json!([[1000, 1000, 0], [9000, 1000, 0], [9000, 9000, 0], [1000, 9000, 0]]))];
        assert_eq!(drape_property_lines(&mut els, 1.0), 1);
        let ring = parse_property_line_ring(&els[2], 1.0);
        for y in [1000.0, 9000.0] {
            assert!((ring_z_at(&ring, [5000.0, y]) - 600.0).abs() <= DRAPE_TOL_MM, "{ring:?}");
            assert!((ring_z_at(&ring, [3000.0, y]) - 360.0).abs() <= DRAPE_TOL_MM, "{ring:?}");
        }
        assert!(ring.len() <= 8, "{ring:?}");
        // The outline in plan does not change.
        let mut xy: Vec<[f64; 2]> = ring.iter().map(|p| [p[0], p[1]]).collect();
        drop_collinear_xy(&mut xy, 0.5);
        assert_eq!(xy.len(), 4);
    }

    #[test]
    fn boundary_on_the_terrain_edge_takes_the_top_surface_and_crosses_a_curb() {
        // A lawn 150 mm above the road; the plot edge y = 0 is the edge of both.
        let road = topo(
            "road",
            &[[0.0, 0.0], [5000.0, 0.0], [5000.0, 10000.0], [0.0, 10000.0]],
            json!([[0, 0, 0], [5000, 0, 0], [5000, 10000, 0], [0, 10000, 0]]),
        );
        let lawn = topo(
            "lawn",
            &[[5000.0, 0.0], [10000.0, 0.0], [10000.0, 10000.0], [5000.0, 10000.0]],
            json!([[5000, 0, 150], [10000, 0, 150], [10000, 10000, 150], [5000, 10000, 150]]),
        );
        let mut els = vec![level(), road, lawn, plot(json!([[0, 0, 0], [10000, 0, 0], [10000, 10000, 0], [0, 10000, 0]]))];
        drape_property_lines(&mut els, 1.0);
        let ring = parse_property_line_ring(&els[3], 1.0);
        for y in [0.0, 10000.0] {
            for (x, z) in [(2500.0, 0.0), (4980.0, 0.0), (5020.0, 150.0), (7500.0, 150.0)] {
                assert!((ring_z_at(&ring, [x, y]) - z).abs() <= DRAPE_TOL_MM, "x={x} y={y} {ring:?}");
            }
        }
    }

    #[test]
    fn flat_terrain_uses_level_and_offset_and_gaps_are_bridged() {
        let mut pad = topo("pad", &[[0.0, 0.0], [4000.0, 0.0], [4000.0, 10000.0], [0.0, 10000.0]], json!([]));
        pad["offset"] = json!(-200.0);
        let mut els = vec![level(), pad, plot(json!([[1000, 1000, 0], [9000, 1000, 0], [9000, 9000, 0], [1000, 9000, 0]]))];
        drape_property_lines(&mut els, 1.0);
        for p in parse_property_line_ring(&els[2], 1.0) {
            assert!((p[2] - 300.0).abs() < 1e-6, "{p:?}");
        }
    }

    #[test]
    fn boundary_without_terrain_keeps_its_heights() {
        let own = json!([[0, 0, 7], [1000, 0, 7], [1000, 1000, 7]]);
        let mut els = vec![level(), plot(own.clone())];
        assert_eq!(drape_property_lines(&mut els, 1.0), 0);
        assert_eq!(els[1]["boundary"], own);
        let far = topo("far", &SQUARE.map(|p| [p[0] + 1e6, p[1]]), json!([]));
        els.push(far);
        assert_eq!(drape_property_lines(&mut els, 1.0), 0);
        assert_eq!(els[1]["boundary"], own);
    }
}
