use super::helpers::{get_point2, normalize_angle_rad, polygon_to_curve_loop, LevelInfo};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap, HashSet};

pub(super) fn bimc_pts2_to_curve_loop(
    raw: Option<&Value>,
    z: f64,
    origin_shift: [f64; 3],
) -> Vec<Value> {
    let Some(arr) = raw.and_then(Value::as_array) else {
        return Vec::new();
    };
    if arr.is_empty() {
        return Vec::new();
    }
    // Already IR-style curve objects
    if arr[0].is_object() {
        let mut out = Vec::with_capacity(arr.len());
        for seg in arr {
            let mut s = seg.clone();
            if let Some(obj) = s.as_object_mut() {
                for key in ["start", "mid", "end"] {
                    if let Some(pt_val) = obj.get(key) {
                        if let Some(p2) = get_point2(Some(pt_val)) {
                            let pz = pt_val
                                .as_array()
                                .and_then(|a| a.get(2))
                                .and_then(Value::as_f64)
                                .unwrap_or(z);
                            obj.insert(
                                key.to_string(),
                                json!([
                                    p2[0] - origin_shift[0],
                                    p2[1] - origin_shift[1],
                                    pz - origin_shift[2]
                                ]),
                            );
                        }
                    }
                }
            }
            out.push(s);
        }
        return out;
    }
    let pts = extract_points2_mm(raw);
    if pts.len() < 3 {
        return Vec::new();
    }
    let mut loop_curves = Vec::with_capacity(pts.len());
    for i in 0..pts.len() {
        let a = pts[i];
        let b = pts[(i + 1) % pts.len()];
        loop_curves.push(json!({
            "type": "line",
            "start": [a[0] - origin_shift[0], a[1] - origin_shift[1], z - origin_shift[2]],
            "end": [b[0] - origin_shift[0], b[1] - origin_shift[1], z - origin_shift[2]]
        }));
    }
    loop_curves
}

#[allow(clippy::type_complexity)]
pub(super) fn extract_bimc_stair_flights(
    el: &Value,
    levels_by_guid: &HashMap<String, LevelInfo>,
    guid_to_name: &HashMap<String, String>,
    stair_type_waist_mm: &HashMap<String, f64>,
    default_level_name: &str,
    default_level_elev: f64,
) -> (
    String,
    f64,
    f64,
    f64,
    Option<String>,
    f64,
    f64,
    u64,
    f64,
    f64,
    Vec<([f64; 3], [f64; 3], f64)>,
) {
    let defs = bimmux_ir::defaults::geometry_defaults();
    let lvl_guid = el.get("level").and_then(Value::as_str).unwrap_or("");
    let (lvl_name, lvl_elev) = levels_by_guid
        .get(lvl_guid)
        .map(|l| (l.name.clone(), l.elevation))
        .unwrap_or_else(|| (default_level_name.to_string(), default_level_elev));
    // BIMCraft stair offsets measure DOWN from their level (model.rs: stair_span = elev - offset);
    // IR and Revit offsets measure UP from their level (z = elev + offset).
    let raw_base_offset = el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0);
    let raw_top_offset = el.get("top_offset").and_then(Value::as_f64).unwrap_or(0.0);
    let base_offset = if raw_base_offset == 0.0 { 0.0 } else { -raw_base_offset };
    let top_offset = if raw_top_offset == 0.0 { 0.0 } else { -raw_top_offset };
    let z_base = lvl_elev + base_offset;
    let top_lvl_info = el
        .get("top_level")
        .and_then(Value::as_str)
        .and_then(|g| levels_by_guid.get(g));
    let height = top_lvl_info
        .map(|tl| (tl.elevation + top_offset) - z_base)
        .filter(|h| *h > 10.0)
        .or_else(|| el.get("height").and_then(Value::as_f64).filter(|h| *h > 10.0))
        .unwrap_or(defs.wall_default_height_mm);
    let width = el
        .get("width")
        .and_then(Value::as_f64)
        .filter(|w| *w > 10.0)
        .unwrap_or(defs.stair_width_mm);
    let tread_depth = el
        .get("tread_depth")
        .or_else(|| el.get("tread"))
        .and_then(Value::as_f64)
        .filter(|t| *t > 10.0)
        .unwrap_or(defs.stair_tread_depth_mm);
    let riser_count = el
        .get("riser_count")
        .or_else(|| el.get("risers").filter(|v| v.is_u64() || v.is_f64()))
        .and_then(Value::as_u64)
        .filter(|&n| n >= 1)
        .or_else(|| {
            el.get("riser")
                .and_then(Value::as_f64)
                .filter(|&r| r > 1.0)
                .map(|r| ((height / r) - 1e-9).ceil().clamp(1.0, 1e6) as u64)
        })
        .unwrap_or_else(|| (height / defs.stair_riser_height_mm).round().max(1.0) as u64);
    let type_waist_mm = el.get("type").and_then(Value::as_str).and_then(|tg| {
        stair_type_waist_mm
            .get(tg)
            .or_else(|| guid_to_name.get(tg).and_then(|tn| stair_type_waist_mm.get(tn)))
            .copied()
    });
    let waist = el
        .get("waist_thickness")
        .or_else(|| el.get("thickness"))
        .and_then(Value::as_f64)
        .filter(|t| *t > 10.0)
        .or(type_waist_mm)
        .unwrap_or(defs.stair_waist_mm);

    let mut flights = Vec::new();
    if let Some(runs) = el.get("runs").and_then(Value::as_array).filter(|a| !a.is_empty()) {
        let mut weights = Vec::with_capacity(runs.len());
        for run in runs {
            let w = run
                .get("riser_count")
                .and_then(Value::as_f64)
                .filter(|&v| v > 0.0)
                .or_else(|| {
                    let s = get_point2(run.get("start"))?;
                    let e = get_point2(run.get("end"))?;
                    let l = (e[0] - s[0]).hypot(e[1] - s[1]);
                    (l > 1.0).then_some(l / tread_depth)
                })
                .unwrap_or(1.0);
            weights.push(w);
        }
        let wsum: f64 = weights.iter().sum::<f64>().max(1e-6);
        let mut cur_z = z_base;
        for (ri, run) in runs.iter().enumerate() {
            let z0 = run
                .get("base_elevation")
                .and_then(Value::as_f64)
                .unwrap_or(cur_z);
            let z1 = if ri + 1 == runs.len() {
                (z_base + height).max(z0 + 50.0)
            } else {
                z0 + height * (weights[ri] / wsum)
            };
            cur_z = z1;
            if let (Some(s), Some(e)) = (get_point2(run.get("start")), get_point2(run.get("end"))) {
                let rw = run
                    .get("width")
                    .and_then(Value::as_f64)
                    .filter(|w| *w > 10.0)
                    .unwrap_or(width);
                flights.push(([s[0], s[1], z0], [e[0], e[1], z1], rw));
            }
        }
    } else if let Some(s) = get_point2(el.get("start")) {
        let e = get_point2(el.get("end")).unwrap_or_else(|| {
            let ang_deg = el
                .get("angle_deg")
                .or_else(|| el.get("angle"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let len = el
                .get("length")
                .and_then(Value::as_f64)
                .filter(|l| *l > 10.0)
                .unwrap_or_else(|| riser_count.saturating_sub(1).max(1) as f64 * tread_depth);
            let (sa, ca) = ang_deg.to_radians().sin_cos();
            [s[0] + len * ca, s[1] + len * sa]
        });
        flights.push(([s[0], s[1], z_base], [e[0], e[1], z_base + height], width));
    }

    (
        lvl_name,
        lvl_elev,
        base_offset,
        top_offset,
        top_lvl_info.map(|tl| tl.name.clone()),
        height,
        width,
        riser_count,
        tread_depth,
        waist,
        flights,
    )
}

/// Convert an enclosed 2D room boundary polygon into an IR `curve_loop` (ARC-136),
/// reconstructing `arc` segments when consecutive polygon edges lie on a known curved wall circle.
pub(super) fn room_polygon_to_curve_loop(
    poly_xy: &[[f64; 2]],
    z: f64,
    origin_shift: [f64; 3],
    arc_circles: &[([f64; 2], f64)],
) -> Option<Vec<Value>> {
    if poly_xy.len() < 3 {
        return None;
    }
    let mut clean: Vec<[f64; 2]> = Vec::with_capacity(poly_xy.len());
    for &p in poly_xy {
        if let Some(&last) = clean.last() {
            if (p[0] - last[0]).hypot(p[1] - last[1]) < 1e-3 {
                continue;
            }
        }
        clean.push(p);
    }
    if let [first, .., last] = clean[..] {
        if (first[0] - last[0]).hypot(first[1] - last[1]) < 1e-3 {
            clean.pop();
        }
    }
    let n = clean.len();
    if n < 3 {
        return None;
    }

    let shifted = |p: [f64; 2]| [p[0] - origin_shift[0], p[1] - origin_shift[1], z];

    if arc_circles.is_empty() {
        let pts: Vec<[f64; 2]> = clean
            .iter()
            .map(|p| [p[0] - origin_shift[0], p[1] - origin_shift[1]])
            .collect();
        return polygon_to_curve_loop(&pts, z);
    }

    // Tag each edge with the best-matching curved wall circle `(circle_idx, dir_sign)` if it is a chord of that arc.
    const ARC_RADIAL_TOL: f64 = 2.0;
    let mut edge_arc: Vec<Option<(usize, i8, f64)>> = vec![None; n];
    for i in 0..n {
        let a = clean[i];
        let b = clean[(i + 1) % n];
        let chord = (b[0] - a[0]).hypot(b[1] - a[1]);
        if chord < 1.0 {
            continue;
        }
        let mut best: Option<(usize, i8, f64, f64)> = None;
        for (ci, &(c, r)) in arc_circles.iter().enumerate() {
            if r < 10.0 || chord >= r * 0.65 {
                continue;
            }
            let ra = (a[0] - c[0]).hypot(a[1] - c[1]);
            let rb = (b[0] - c[0]).hypot(b[1] - c[1]);
            let err = (ra - r).abs().max((rb - r).abs());
            if err > ARC_RADIAL_TOL {
                continue;
            }
            let aa = (a[1] - c[1]).atan2(a[0] - c[0]);
            let ab = (b[1] - c[1]).atan2(b[0] - c[0]);
            let da = normalize_angle_rad(ab - aa);
            if da.abs() < 0.005 || da.abs() > 0.65 {
                continue;
            }
            let dir = if da > 0.0 { 1i8 } else { -1i8 };
            if best.is_none_or(|(_, _, _, be)| err < be) {
                best = Some((ci, dir, da, err));
            }
        }
        if let Some((ci, dir, da, _)) = best {
            edge_arc[i] = Some((ci, dir, da));
        }
    }

    let same_tag = |x: Option<(usize, i8, f64)>, y: Option<(usize, i8, f64)>| match (x, y) {
        (Some((c1, d1, _)), Some((c2, d2, _))) => c1 == c2 && d1 == d2,
        _ => false,
    };

    // Start at a corner so we don't split a single arc across vertex 0.
    let start_v = (0..n)
        .find(|&i| !same_tag(edge_arc[(i + n - 1) % n], edge_arc[i]))
        .unwrap_or(0);

    let mut curves: Vec<Value> = Vec::with_capacity(n);
    let mut k = 0usize;
    while k < n {
        let idx = (start_v + k) % n;
        if let Some((ci, dir, _)) = edge_arc[idx] {
            let mut run_len = 1usize;
            while k + run_len < n {
                let next_idx = (start_v + k + run_len) % n;
                if same_tag(edge_arc[idx], edge_arc[next_idx]) {
                    run_len += 1;
                } else {
                    break;
                }
            }
            if run_len >= 2 {
                let (c, r) = arc_circles[ci];
                let total_da: f64 = (0..run_len)
                    .filter_map(|j| edge_arc[(start_v + k + j) % n].map(|(_, _, da)| da))
                    .sum();
                let total_abs = total_da.abs();
                if total_abs >= 1.0_f64.to_radians() {
                    // Split arcs wider than 175 deg into <= 175 deg pieces so start/mid/end is unambiguous.
                    let pieces = ((total_abs / 175.0_f64.to_radians()).ceil() as usize).max(1);
                    let p_start = clean[(start_v + k) % n];
                    let p_end = clean[(start_v + k + run_len) % n];
                    let a_start = (p_start[1] - c[1]).atan2(p_start[0] - c[0]);
                    let mut prev_pt = p_start;
                    for piece in 0..pieces {
                        let a0 = a_start + total_da * (piece as f64) / (pieces as f64);
                        let a1 = a_start + total_da * ((piece + 1) as f64) / (pieces as f64);
                        let am = (a0 + a1) * 0.5;
                        let mid_pt = [c[0] + r * am.cos(), c[1] + r * am.sin()];
                        let end_pt = if piece + 1 == pieces {
                            p_end
                        } else {
                            [c[0] + r * a1.cos(), c[1] + r * a1.sin()]
                        };
                        let _ = dir;
                        curves.push(json!({
                            "type": "arc",
                            "start": shifted(prev_pt),
                            "mid": shifted(mid_pt),
                            "end": shifted(end_pt),
                        }));
                        prev_pt = end_pt;
                    }
                    k += run_len;
                    continue;
                }
            }
        }

        let a = clean[idx];
        let b = clean[(idx + 1) % n];
        if (b[0] - a[0]).hypot(b[1] - a[1]) >= 1e-3 {
            curves.push(json!({
                "type": "line",
                "start": shifted(a),
                "end": shifted(b),
            }));
        }
        k += 1;
    }

    if curves.is_empty() {
        None
    } else {
        Some(curves)
    }
}

pub(super) fn extract_points2_mm(val: Option<&Value>) -> Vec<[f64; 2]> {
    let Some(arr) = val.and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter().filter_map(|v| get_point2(Some(v))).collect()
}

pub(super) fn polygon_area_xy_mm2(poly: &[[f64; 2]]) -> f64 {
    if poly.len() < 3 {
        return 0.0;
    }
    let mut sum = 0.0;
    for i in 0..poly.len() {
        let a = poly[i];
        let b = poly[(i + 1) % poly.len()];
        sum += a[0] * b[1] - b[0] * a[1];
    }
    (sum * 0.5).abs()
}

pub(super) fn signed_area_xy(poly: &[[f64; 2]]) -> f64 {
    if poly.len() < 3 {
        return 0.0;
    }
    let mut sum = 0.0;
    for i in 0..poly.len() {
        let a = poly[i];
        let b = poly[(i + 1) % poly.len()];
        sum += a[0] * b[1] - b[0] * a[1];
    }
    sum * 0.5
}

pub(super) fn point_in_poly_2d(pt: [f64; 2], poly: &[[f64; 2]]) -> bool {
    let mut inside = false;
    let n = poly.len();
    if n < 3 {
        return false;
    }
    let mut j = n - 1;
    for i in 0..n {
        let pi = poly[i];
        let pj = poly[j];
        let intersects = ((pi[1] > pt[1]) != (pj[1] > pt[1]))
            && (pt[0] < (pj[0] - pi[0]) * (pt[1] - pi[1]) / ((pj[1] - pi[1]) + 1e-18) + pi[0]);
        if intersects {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Compute minimal enclosed 2D room polygon & area (m²) around `pt` from wall segments + room separators.
pub(super) fn compute_room_boundary_polygon(
    pt: [f64; 2],
    raw_segs: &[([f64; 2], [f64; 2], f64)],
    at_finish: bool,
) -> Option<(Vec<[f64; 2]>, f64)> {
    const TOL: f64 = 3.0; // 3 mm snapping tolerance

    // 1. Expand walls into finish-face line segments (or centerlines)
    let mut lines: Vec<([f64; 2], [f64; 2])> = Vec::new();
    for &(a, b, thick) in raw_segs {
        let dx = b[0] - a[0];
        let dy = b[1] - a[1];
        let len = (dx * dx + dy * dy).sqrt();
        if len < 1.0 {
            continue;
        }
        let tx = dx / len;
        let ty = dy / len;
        let nx = -ty;
        let ny = tx;
        if at_finish && thick > 2.0 {
            let half = thick * 0.5;
            let ext = half + 2.0;
            for sign in [-1.0, 1.0] {
                let ox = nx * half * sign;
                let oy = ny * half * sign;
                lines.push((
                    [a[0] + ox - tx * ext, a[1] + oy - ty * ext],
                    [b[0] + ox + tx * ext, b[1] + oy + ty * ext],
                ));
            }
        } else {
            let ext = 2.0;
            lines.push((
                [a[0] - tx * ext, a[1] - ty * ext],
                [b[0] + tx * ext, b[1] + ty * ext],
            ));
        }
    }
    if lines.len() < 3 {
        return None;
    }

    // 2. Split every segment at all pairwise intersections & collinear endpoints
    let n = lines.len();
    let mut split_params: Vec<Vec<f64>> = vec![vec![0.0, 1.0]; n];
    for i in 0..n {
        let (a1, a2) = lines[i];
        let dax = a2[0] - a1[0];
        let day = a2[1] - a1[1];
        let len_a2 = dax * dax + day * day;
        if len_a2 < 1.0 {
            continue;
        }
        for j in (i + 1)..n {
            let (b1, b2) = lines[j];
            let dbx = b2[0] - b1[0];
            let dby = b2[1] - b1[1];
            let denom = dax * dby - day * dbx;
            if denom.abs() > 1e-6 {
                let qpx = b1[0] - a1[0];
                let qpy = b1[1] - a1[1];
                let t = (qpx * dby - qpy * dbx) / denom;
                let u = (qpx * day - qpy * dax) / denom;
                let eps = 1e-4;
                if t >= -eps && t <= 1.0 + eps && u >= -eps && u <= 1.0 + eps {
                    split_params[i].push(t.clamp(0.0, 1.0));
                    split_params[j].push(u.clamp(0.0, 1.0));
                }
            } else {
                // Parallel / collinear overlap: project endpoints onto each other if within TOL
                let dist_perp = ((b1[0] - a1[0]) * day - (b1[1] - a1[1]) * dax).abs() / len_a2.sqrt();
                if dist_perp <= TOL {
                    for p in [b1, b2] {
                        let t = ((p[0] - a1[0]) * dax + (p[1] - a1[1]) * day) / len_a2;
                        if t > 1e-4 && t < 1.0 - 1e-4 {
                            split_params[i].push(t);
                        }
                    }
                    let len_b2 = dbx * dbx + dby * dby;
                    if len_b2 >= 1.0 {
                        for p in [a1, a2] {
                            let u = ((p[0] - b1[0]) * dbx + (p[1] - b1[1]) * dby) / len_b2;
                            if u > 1e-4 && u < 1.0 - 1e-4 {
                                split_params[j].push(u);
                            }
                        }
                    }
                }
            }
        }
    }

    // 3. Snap vertices within TOL and collect unique undirected planar edges
    let mut verts: Vec<[f64; 2]> = Vec::new();
    let mut get_or_add_vert = |p: [f64; 2]| -> usize {
        for (idx, v) in verts.iter().enumerate() {
            if (v[0] - p[0]).hypot(v[1] - p[1]) <= TOL {
                return idx;
            }
        }
        verts.push(p);
        verts.len() - 1
    };

    // BTreeSet: face walk order (and the first boundary vertex) must not vary between runs (ARC-124).
    let mut edge_set: BTreeSet<(usize, usize)> = BTreeSet::new();
    for i in 0..n {
        let (a1, a2) = lines[i];
        let mut ts = split_params[i].clone();
        ts.sort_by(|x, y| x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal));
        for w in ts.windows(2) {
            if w[1] - w[0] < 1e-5 {
                continue;
            }
            let p0 = [a1[0] + (a2[0] - a1[0]) * w[0], a1[1] + (a2[1] - a1[1]) * w[0]];
            let p1 = [a1[0] + (a2[0] - a1[0]) * w[1], a1[1] + (a2[1] - a1[1]) * w[1]];
            if (p1[0] - p0[0]).hypot(p1[1] - p0[1]) < TOL {
                continue;
            }
            let u = get_or_add_vert(p0);
            let v = get_or_add_vert(p1);
            if u != v {
                edge_set.insert((u.min(v), u.max(v)));
            }
        }
    }
    if edge_set.len() < 3 {
        return None;
    }

    // 4. Build directed half-edges & CCW-sorted outgoing adjacency around each vertex
    let mut adj: Vec<Vec<(usize, f64)>> = vec![Vec::new(); verts.len()];
    let mut directed_edges: Vec<(usize, usize)> = Vec::with_capacity(edge_set.len() * 2);
    for (u, v) in edge_set {
        let a_uv = (verts[v][1] - verts[u][1]).atan2(verts[v][0] - verts[u][0]);
        let a_vu = (verts[u][1] - verts[v][1]).atan2(verts[u][0] - verts[v][0]);
        adj[u].push((v, a_uv));
        adj[v].push((u, a_vu));
        directed_edges.push((u, v));
        directed_edges.push((v, u));
    }
    for nbrs in &mut adj {
        nbrs.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    }

    // 5. Walk minimal CCW faces (at vertex `curr` arriving from `prev`, choose previous neighbor in CCW order -> sharpest left turn)
    let mut visited: HashSet<(usize, usize)> = HashSet::new();
    let mut best_face: Option<(Vec<[f64; 2]>, f64)> = None;

    for &(start_u, start_v) in &directed_edges {
        if visited.contains(&(start_u, start_v)) {
            continue;
        }
        let mut cycle: Vec<usize> = Vec::new();
        let mut u = start_u;
        let mut v = start_v;
        let mut closed = false;

        for _ in 0..512 {
            if !visited.insert((u, v)) {
                break;
            }
            cycle.push(u);
            let nbrs = &adj[v];
            if nbrs.is_empty() {
                break;
            }
            let pos = nbrs.iter().position(|&(nb, _)| nb == u);
            let Some(idx) = pos else {
                break;
            };
            let next_idx = if idx == 0 { nbrs.len() - 1 } else { idx - 1 };
            let next_w = nbrs[next_idx].0;
            u = v;
            v = next_w;
            if u == start_u && v == start_v {
                closed = true;
                break;
            }
        }

        if closed && cycle.len() >= 3 {
            let poly: Vec<[f64; 2]> = cycle.iter().map(|&vi| verts[vi]).collect();
            let sa = signed_area_xy(&poly);
            // Positive signed area = minimal interior CCW face (not outer unbounded face)
            if sa > 10_000.0 && point_in_poly_2d(pt, &poly) {
                let area_m2 = sa * 1e-6;
                if best_face.as_ref().map(|(_, a)| area_m2 < *a).unwrap_or(true) {
                    best_face = Some((poly, area_m2));
                }
            }
        }
    }

    best_face
}
