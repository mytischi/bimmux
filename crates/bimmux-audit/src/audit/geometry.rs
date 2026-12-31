//! Pure-Rust 2D/3D vector, polygon, curve, and short-segment geometry helpers for `bimmux audit`.

use serde_json::Value;

pub(super) const FLOAT_EPS_M: f64 = 1e-9;

pub(super) fn round_n(v: f64, decimals: i32) -> f64 {
    let f = 10f64.powi(decimals);
    let r = (v * f).round() / f;
    if r == 0.0 {
        0.0
    } else {
        r
    }
}

pub(super) fn as_pt3_m(val: Option<&Value>, scale: f64) -> Option<[f64; 3]> {
    let arr = val?.as_array()?;
    if arr.len() != 2 && arr.len() != 3 {
        return None;
    }
    let mut out = [0.0; 3];
    for (i, v) in arr.iter().enumerate() {
        if v.is_boolean() {
            return None;
        }
        let n = v.as_f64()?;
        if !n.is_finite() {
            return None;
        }
        out[i] = n * scale;
    }
    Some(out)
}

pub(super) fn v3_sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

pub(super) fn v3_add(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

pub(super) fn v3_scale(a: [f64; 3], s: f64) -> [f64; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}

pub(super) fn v3_norm(a: [f64; 3]) -> f64 {
    (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt()
}

fn v3_cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

pub(super) fn dist_2d(a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

fn point_to_segment_dist_2d(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let ab = [b[0] - a[0], b[1] - a[1]];
    let l2 = ab[0] * ab[0] + ab[1] * ab[1];
    if l2 < 1e-12 {
        return dist_2d(p, a);
    }
    let t = (((p[0] - a[0]) * ab[0] + (p[1] - a[1]) * ab[1]) / l2).clamp(0.0, 1.0);
    let proj = [a[0] + t * ab[0], a[1] + t * ab[1]];
    dist_2d(p, proj)
}

pub(super) fn point_near_segment_2d(p: [f64; 3], a: [f64; 3], b: [f64; 3], tol: f64) -> bool {
    point_to_segment_dist_2d([p[0], p[1]], [a[0], a[1]], [b[0], b[1]]) <= tol
}

// ---------------------------------------------------------------------------
// Pure-Rust 2D Polygon geometry (replaces shapely.geometry.Polygon)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub(super) struct Poly2D {
    pts: Vec<[f64; 2]>,
    pub(super) area: f64,
    pub(super) centroid: [f64; 2],
    pub(super) valid: bool,
}

fn orient2d(a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

fn on_segment_2d(a: [f64; 2], b: [f64; 2], p: [f64; 2]) -> bool {
    p[0] >= a[0].min(b[0]) - 1e-9
        && p[0] <= a[0].max(b[0]) + 1e-9
        && p[1] >= a[1].min(b[1]) - 1e-9
        && p[1] <= a[1].max(b[1]) + 1e-9
}

fn segments_intersect_2d(a1: [f64; 2], a2: [f64; 2], b1: [f64; 2], b2: [f64; 2]) -> bool {
    let o1 = orient2d(a1, a2, b1);
    let o2 = orient2d(a1, a2, b2);
    let o3 = orient2d(b1, b2, a1);
    let o4 = orient2d(b1, b2, a2);
    let eps = 1e-10;
    if ((o1 > eps && o2 < -eps) || (o1 < -eps && o2 > eps))
        && ((o3 > eps && o4 < -eps) || (o3 < -eps && o4 > eps))
    {
        return true;
    }
    if o1.abs() <= eps && on_segment_2d(a1, a2, b1) {
        return true;
    }
    if o2.abs() <= eps && on_segment_2d(a1, a2, b2) {
        return true;
    }
    if o3.abs() <= eps && on_segment_2d(b1, b2, a1) {
        return true;
    }
    if o4.abs() <= eps && on_segment_2d(b1, b2, a2) {
        return true;
    }
    false
}

impl Poly2D {
    fn from_pts(raw_pts: Vec<[f64; 2]>) -> Option<Self> {
        // Deduplicate consecutive identical points
        let mut pts: Vec<[f64; 2]> = Vec::with_capacity(raw_pts.len());
        for p in raw_pts {
            if pts.last().is_none_or(|prev| dist_2d(*prev, p) > 1e-9) {
                pts.push(p);
            }
        }
        if pts.len() >= 2 && dist_2d(pts[0], *pts.last().unwrap()) <= 1e-9 {
            pts.pop();
        }
        let n = pts.len();
        if n < 3 {
            return None;
        }
        let mut area2 = 0.0;
        let mut cx = 0.0;
        let mut cy = 0.0;
        for i in 0..n {
            let p0 = pts[i];
            let p1 = pts[(i + 1) % n];
            let cross = p0[0] * p1[1] - p1[0] * p0[1];
            area2 += cross;
            cx += (p0[0] + p1[0]) * cross;
            cy += (p0[1] + p1[1]) * cross;
        }
        let area = 0.5 * area2.abs();
        let centroid = if area2.abs() > 1e-12 {
            [cx / (3.0 * area2), cy / (3.0 * area2)]
        } else {
            let sx: f64 = pts.iter().map(|p| p[0]).sum();
            let sy: f64 = pts.iter().map(|p| p[1]).sum();
            [sx / n as f64, sy / n as f64]
        };

        // Check self-intersection among all non-adjacent edge pairs
        let mut self_intersects = false;
        'outer: for i in 0..n {
            let a1 = pts[i];
            let a2 = pts[(i + 1) % n];
            for j in (i + 2)..n {
                if i == 0 && j == n - 1 {
                    continue;
                }
                let b1 = pts[j];
                let b2 = pts[(j + 1) % n];
                if segments_intersect_2d(a1, a2, b1, b2) {
                    self_intersects = true;
                    break 'outer;
                }
            }
        }
        let valid = !self_intersects && area > 1e-9;
        Some(Self {
            pts,
            area,
            centroid,
            valid,
        })
    }

    pub(super) fn contains_point(&self, p: [f64; 2]) -> bool {
        let n = self.pts.len();
        let mut inside = false;
        let mut j = n - 1;
        for i in 0..n {
            let pi = self.pts[i];
            let pj = self.pts[j];
            if point_to_segment_dist_2d(p, pi, pj) <= 1e-9 {
                return true;
            }
            let intersects = ((pi[1] > p[1]) != (pj[1] > p[1]))
                && (p[0] < (pj[0] - pi[0]) * (p[1] - pi[1]) / (pj[1] - pi[1]) + pi[0]);
            if intersects {
                inside = !inside;
            }
            j = i;
        }
        inside
    }

    pub(super) fn dist_to_boundary(&self, p: [f64; 2]) -> f64 {
        let n = self.pts.len();
        let mut best = f64::INFINITY;
        for i in 0..n {
            let d = point_to_segment_dist_2d(p, self.pts[i], self.pts[(i + 1) % n]);
            if d < best {
                best = d;
            }
        }
        best
    }

    pub(super) fn contains_point_buffered(&self, p: [f64; 2], buffer_m: f64) -> bool {
        self.contains_point(p) || self.dist_to_boundary(p) <= buffer_m
    }

    /// Equivalent to `self.contains(other.buffer(-shrink_m))` for convex/simple openings.
    pub(super) fn contains_opening(&self, other: &Poly2D, tol_m: f64) -> bool {
        if !self.contains_point_buffered(other.centroid, tol_m) {
            return false;
        }
        for &p in &other.pts {
            if !self.contains_point_buffered(p, tol_m) {
                return false;
            }
        }
        // Ensure no edge of `other` strictly crosses outside `self`
        let n = other.pts.len();
        for i in 0..n {
            let mid = [
                0.5 * (other.pts[i][0] + other.pts[(i + 1) % n][0]),
                0.5 * (other.pts[i][1] + other.pts[(i + 1) % n][1]),
            ];
            if !self.contains_point_buffered(mid, tol_m) {
                return false;
            }
        }
        true
    }
}


// ---------------------------------------------------------------------------
// Curve & point extraction helpers
// ---------------------------------------------------------------------------

pub(super) fn curve_pts_m(curve: &Value, scale: f64) -> Vec<[f64; 3]> {
    let Some(obj) = curve.as_object() else {
        return Vec::new();
    };
    let ct = obj
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_lowercase();
    match ct.as_str() {
        "line" => {
            if let (Some(p0), Some(p1)) = (
                as_pt3_m(obj.get("start"), scale),
                as_pt3_m(obj.get("end"), scale),
            ) {
                vec![p0, p1]
            } else {
                Vec::new()
            }
        }
        "arc" => {
            if let (Some(p0), Some(pm), Some(p1)) = (
                as_pt3_m(obj.get("start"), scale),
                as_pt3_m(obj.get("mid"), scale),
                as_pt3_m(obj.get("end"), scale),
            ) {
                vec![p0, pm, p1]
            } else {
                Vec::new()
            }
        }
        "nurbs" => obj
            .get("control_points")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(|p| as_pt3_m(Some(p), scale)).collect())
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

fn iter_curve_points_m(curve: &Value, base_path: &str, scale: f64, out: &mut Vec<(String, [f64; 3])>) {
    let Some(obj) = curve.as_object() else {
        return;
    };
    for field in ["start", "mid", "end", "center"] {
        if let Some(pt) = as_pt3_m(obj.get(field), scale) {
            out.push((format!("{}.{}", base_path, field), pt));
        }
    }
    if let Some(cps) = obj.get("control_points").and_then(Value::as_array) {
        for (ci, cp) in cps.iter().enumerate() {
            if let Some(pt) = as_pt3_m(Some(cp), scale) {
                out.push((format!("{}.control_points[{}]", base_path, ci), pt));
            }
        }
    }
}

fn iter_loop_points_m(loop_val: &Value, base_path: &str, scale: f64, out: &mut Vec<(String, [f64; 3])>) {
    let Some(arr) = loop_val.as_array() else {
        return;
    };
    for (si, item) in arr.iter().enumerate() {
        if item.is_object() {
            iter_curve_points_m(item, &format!("{}[{}]", base_path, si), scale, out);
        } else if let Some(pt) = as_pt3_m(Some(item), scale) {
            out.push((format!("{}[{}]", base_path, si), pt));
        }
    }
}

pub(super) fn iter_element_points_m(el: &Value, idx: usize, scale: f64) -> Vec<(String, [f64; 3])> {
    let base = format!("$.elements[{}]", idx);
    let mut pts = Vec::new();
    let Some(obj) = el.as_object() else {
        return pts;
    };

    for field in [
        "start",
        "end",
        "center",
        "base",
        "base_point",
        "top",
        "top_point",
        "location",
    ] {
        if let Some(pt) = as_pt3_m(obj.get(field), scale) {
            pts.push((format!("{}.{}", base, field), pt));
        }
    }

    if let Some(curve) = obj.get("curve") {
        if curve.is_object() {
            iter_curve_points_m(curve, &format!("{}.curve", base), scale, &mut pts);
        }
    }

    for loop_field in ["boundary", "profile", "path"] {
        if let Some(lv) = obj.get(loop_field) {
            if lv.is_array() {
                iter_loop_points_m(lv, &format!("{}.{}", base, loop_field), scale, &mut pts);
            }
        }
    }

    if let Some(sa) = obj.get("slope_arrow") {
        if sa.is_object() {
            iter_curve_points_m(sa, &format!("{}.slope_arrow", base), scale, &mut pts);
        }
    }

    if let Some(runs) = obj.get("runs").and_then(Value::as_array) {
        for (ri, run) in runs.iter().enumerate() {
            let rbase = format!("{}.runs[{}]", base, ri);
            if let Some(robj) = run.as_object() {
                for field in ["start", "end"] {
                    if let Some(pt) = as_pt3_m(robj.get(field), scale) {
                        pts.push((format!("{}.{}", rbase, field), pt));
                    }
                }
                if let Some(c) = robj.get("curve") {
                    iter_curve_points_m(c, &format!("{}.curve", rbase), scale, &mut pts);
                }
                if let Some(bnd) = robj.get("boundary") {
                    iter_loop_points_m(bnd, &format!("{}.boundary", rbase), scale, &mut pts);
                }
            }
        }
    }

    if let Some(landings) = obj.get("landings").and_then(Value::as_array) {
        for (li, landing) in landings.iter().enumerate() {
            if let Some(bnd) = landing.get("boundary") {
                iter_loop_points_m(
                    bnd,
                    &format!("{}.landings[{}].boundary", base, li),
                    scale,
                    &mut pts,
                );
            }
        }
    }

    for multi_field in ["openings", "sub_divisions"] {
        if let Some(loops) = obj.get(multi_field).and_then(Value::as_array) {
            for (oi, sub) in loops.iter().enumerate() {
                iter_loop_points_m(
                    sub,
                    &format!("{}.{}[{}]", base, multi_field, oi),
                    scale,
                    &mut pts,
                );
            }
        }
    }

    for pts_field in ["adaptive_points", "points", "polyline"] {
        if let Some(arr) = obj.get(pts_field).and_then(Value::as_array) {
            for (pi, p) in arr.iter().enumerate() {
                if let Some(pt) = as_pt3_m(Some(p), scale) {
                    pts.push((format!("{}.{}[{}]", base, pts_field, pi), pt));
                }
            }
        }
    }

    if let Some(verts) = obj
        .get("mesh")
        .and_then(|m| m.get("vertices"))
        .and_then(Value::as_array)
    {
        for (vi, v) in verts.iter().enumerate() {
            if let Some(pt) = as_pt3_m(Some(v), scale) {
                pts.push((format!("{}.mesh.vertices[{}]", base, vi), pt));
            }
        }
    }

    if let Some(verts) = obj
        .get("geometry_ref")
        .and_then(|g| g.get("fallback_mesh"))
        .and_then(|m| m.get("vertices"))
        .and_then(Value::as_array)
    {
        for (vi, v) in verts.iter().enumerate() {
            if let Some(pt) = as_pt3_m(Some(v), scale) {
                pts.push((
                    format!("{}.geometry_ref.fallback_mesh.vertices[{}]", base, vi),
                    pt,
                ));
            }
        }
    }

    if let Some(bb) = obj.get("bbox") {
        if let Some(bb_obj) = bb.as_object() {
            for bk in ["min", "max"] {
                if let Some(pt) = as_pt3_m(bb_obj.get(bk), scale) {
                    pts.push((format!("{}.bbox.{}", base, bk), pt));
                }
            }
        } else if let Some(bb_arr) = bb.as_array() {
            for (bi, bv) in bb_arr.iter().enumerate() {
                if let Some(pt) = as_pt3_m(Some(bv), scale) {
                    pts.push((format!("{}.bbox[{}]", base, bi), pt));
                }
            }
        }
    }

    if let Some(conns) = obj.get("connectors").and_then(Value::as_array) {
        for (ci, c) in conns.iter().enumerate() {
            if let Some(pt) = as_pt3_m(c.get("point"), scale) {
                pts.push((format!("{}.connectors[{}].point", base, ci), pt));
            }
        }
    }

    pts
}

fn arc_length_m(p0: [f64; 3], pm: [f64; 3], p1: [f64; 3]) -> f64 {
    let d1 = v3_norm(v3_sub(pm, p0));
    let d2 = v3_norm(v3_sub(p1, pm));
    let chord = v3_norm(v3_sub(p1, p0));
    let area2 = v3_norm(v3_cross(v3_sub(pm, p0), v3_sub(p1, p0)));
    if area2 <= 1e-12 || d1 <= 1e-12 || d2 <= 1e-12 || chord <= 1e-12 {
        return d1 + d2;
    }
    let radius = (d1 * d2 * chord) / (2.0 * area2);
    let a1 = 2.0 * (d1 / (2.0 * radius)).min(1.0).asin();
    let a2 = 2.0 * (d2 / (2.0 * radius)).min(1.0).asin();
    radius * (a1 + a2)
}

pub(super) fn check_curve_short_segments(
    curve: &Value,
    path: &str,
    scale: f64,
    min_seg_m: f64,
) -> Vec<(String, f64, [f64; 3])> {
    let mut out = Vec::new();
    let Some(obj) = curve.as_object() else {
        return out;
    };
    let ct = obj
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_lowercase();
    match ct.as_str() {
        "line" => {
            if let (Some(p0), Some(p1)) = (
                as_pt3_m(obj.get("start"), scale),
                as_pt3_m(obj.get("end"), scale),
            ) {
                let len = v3_norm(v3_sub(p1, p0));
                if len < min_seg_m - FLOAT_EPS_M {
                    out.push((path.to_string(), len, v3_scale(v3_add(p0, p1), 0.5)));
                }
            }
        }
        "arc" => {
            if let (Some(p0), Some(p1)) = (
                as_pt3_m(obj.get("start"), scale),
                as_pt3_m(obj.get("end"), scale),
            ) {
                let pm = as_pt3_m(obj.get("mid"), scale);
                let chord = v3_norm(v3_sub(p1, p0));
                let eff_len = pm
                    .map(|m| arc_length_m(p0, m, p1).min(chord))
                    .unwrap_or(chord);
                if eff_len < min_seg_m - FLOAT_EPS_M {
                    let loc = pm.unwrap_or_else(|| v3_scale(v3_add(p0, p1), 0.5));
                    out.push((path.to_string(), eff_len, loc));
                }
            }
        }
        "nurbs" => {
            if let Some(arr) = obj.get("control_points").and_then(Value::as_array) {
                let cps: Vec<[f64; 3]> =
                    arr.iter().filter_map(|p| as_pt3_m(Some(p), scale)).collect();
                if cps.len() >= 2 {
                    let poly_len: f64 = cps
                        .windows(2)
                        .map(|w| v3_norm(v3_sub(w[1], w[0])))
                        .sum();
                    if poly_len < min_seg_m - FLOAT_EPS_M {
                        out.push((
                            path.to_string(),
                            poly_len,
                            v3_scale(v3_add(cps[0], *cps.last().unwrap()), 0.5),
                        ));
                    }
                }
            }
        }
        _ => {}
    }
    out
}

pub(super) fn check_loop_short_segments(
    loop_val: &Value,
    loop_path: &str,
    scale: f64,
    min_seg_m: f64,
) -> Vec<(String, f64, [f64; 3])> {
    let mut out = Vec::new();
    let Some(arr) = loop_val.as_array() else {
        return out;
    };
    if arr.is_empty() {
        return out;
    }
    if arr[0].is_object() {
        for (si, seg) in arr.iter().enumerate() {
            out.extend(check_curve_short_segments(
                seg,
                &format!("{}[{}]", loop_path, si),
                scale,
                min_seg_m,
            ));
        }
        return out;
    }
    let parsed: Vec<Option<[f64; 3]>> = arr.iter().map(|p| as_pt3_m(Some(p), scale)).collect();
    if parsed.len() < 2 || parsed.iter().any(Option::is_none) {
        return out;
    }
    let valid_pts: Vec<[f64; 3]> = parsed.into_iter().flatten().collect();
    let explicit_close = valid_pts.len() >= 3
        && v3_norm(v3_sub(valid_pts[0], *valid_pts.last().unwrap())) <= 1e-9;
    let edge_count = if explicit_close {
        valid_pts.len() - 1
    } else {
        valid_pts.len()
    };
    for ei in 0..edge_count {
        let pa = valid_pts[ei];
        let pb = valid_pts[(ei + 1) % valid_pts.len()];
        let len = v3_norm(v3_sub(pb, pa));
        if len < min_seg_m - FLOAT_EPS_M {
            out.push((
                format!("{}[{}]", loop_path, ei),
                len,
                v3_scale(v3_add(pa, pb), 0.5),
            ));
        }
    }
    out
}


pub(super) fn loop_to_polygon_2d(loop_val: &Value, scale: f64) -> (Option<Poly2D>, f64) {
    let Some(arr) = loop_val.as_array() else {
        return (None, 0.0);
    };
    if arr.is_empty() {
        return (None, 0.0);
    }
    if !arr[0].is_object() {
        let pts_3d: Vec<[f64; 3]> = arr.iter().filter_map(|p| as_pt3_m(Some(p), scale)).collect();
        if pts_3d.len() < 3 {
            return (None, 0.0);
        }
        let pts_2d: Vec<[f64; 2]> = pts_3d.iter().map(|p| [p[0], p[1]]).collect();
        return (Poly2D::from_pts(pts_2d), 0.0);
    }
    let segs: Vec<Vec<[f64; 3]>> = arr
        .iter()
        .map(|s| curve_pts_m(s, scale))
        .filter(|s| s.len() >= 2)
        .collect();
    if segs.is_empty() {
        return (None, 0.0);
    }
    let mut max_gap = 0.0f64;
    let mut pts = Vec::new();
    for i in 0..segs.len() {
        let s = &segs[i];
        let nxt = &segs[(i + 1) % segs.len()];
        let last = *s.last().unwrap();
        let first = nxt[0];
        let gap = dist_2d([last[0], last[1]], [first[0], first[1]]);
        if gap > max_gap {
            max_gap = gap;
        }
        for p in &s[..s.len() - 1] {
            pts.push([p[0], p[1]]);
        }
    }
    (Poly2D::from_pts(pts), max_gap)
}

fn poly2d_bbox(poly: &Poly2D) -> ([f64; 2], [f64; 2]) {
    let mut mn = [f64::INFINITY; 2];
    let mut mx = [f64::NEG_INFINITY; 2];
    for p in &poly.pts {
        mn[0] = mn[0].min(p[0]);
        mn[1] = mn[1].min(p[1]);
        mx[0] = mx[0].max(p[0]);
        mx[1] = mx[1].max(p[1]);
    }
    (mn, mx)
}

fn ring_x_intervals(pts: &[[f64; 2]], y: f64) -> Vec<(f64, f64)> {
    let n = pts.len();
    let mut xs = Vec::new();
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        if (a[1] > y) != (b[1] > y) {
            let x = a[0] + (y - a[1]) * (b[0] - a[0]) / (b[1] - a[1]);
            xs.push(x);
        }
    }
    xs.sort_by(|u, v| u.partial_cmp(v).unwrap_or(std::cmp::Ordering::Equal));
    let mut out = Vec::with_capacity(xs.len() / 2);
    for pair in xs.as_chunks::<2>().0 {
        if pair[1] > pair[0] + 1e-12 {
            out.push((pair[0], pair[1]));
        }
    }
    out
}

fn subtract_intervals(base: Vec<(f64, f64)>, holes: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let mut cur = base;
    for &(h0, h1) in holes {
        let mut next = Vec::with_capacity(cur.len());
        for (a0, a1) in cur {
            if h1 <= a0 || h0 >= a1 {
                next.push((a0, a1));
            } else {
                if h0 > a0 + 1e-12 {
                    next.push((a0, h0));
                }
                if h1 < a1 - 1e-12 {
                    next.push((h1, a1));
                }
            }
        }
        cur = next;
    }
    cur
}

fn scanline_x_intervals(outer: &Poly2D, holes: &[Poly2D], y: f64) -> Vec<(f64, f64)> {
    let mut iv = ring_x_intervals(&outer.pts, y);
    for h in holes {
        let hiv = ring_x_intervals(&h.pts, y);
        if !hiv.is_empty() {
            iv = subtract_intervals(iv, &hiv);
        }
    }
    iv
}

fn intersect_intervals_len(a: &[(f64, f64)], b: &[(f64, f64)]) -> f64 {
    let mut total = 0.0;
    let mut i = 0;
    let mut j = 0;
    while i < a.len() && j < b.len() {
        let lo = a[i].0.max(b[j].0);
        let hi = a[i].1.min(b[j].1);
        if hi > lo {
            total += hi - lo;
        }
        if a[i].1 < b[j].1 {
            i += 1;
        } else {
            j += 1;
        }
    }
    total
}

fn segment_intersection_y(a0: [f64; 2], a1: [f64; 2], b0: [f64; 2], b1: [f64; 2]) -> Option<f64> {
    let dax = a1[0] - a0[0];
    let day = a1[1] - a0[1];
    let dbx = b1[0] - b0[0];
    let dby = b1[1] - b0[1];
    let denom = dax * dby - day * dbx;
    if denom.abs() <= 1e-12 {
        return None;
    }
    let rx = b0[0] - a0[0];
    let ry = b0[1] - a0[1];
    let t = (rx * dby - ry * dbx) / denom;
    let u = (rx * day - ry * dax) / denom;
    if (-1e-9..=1.0 + 1e-9).contains(&t) && (-1e-9..=1.0 + 1e-9).contains(&u) {
        Some(a0[1] + t * day)
    } else {
        None
    }
}

/// Exact 2D overlap area (in m^2) between two simple polygons with optional openings (holes).
pub(super) fn polygons_overlap_area_m2(
    a_outer: &Poly2D,
    a_holes: &[Poly2D],
    b_outer: &Poly2D,
    b_holes: &[Poly2D],
) -> f64 {
    let (a_mn, a_mx) = poly2d_bbox(a_outer);
    let (b_mn, b_mx) = poly2d_bbox(b_outer);
    let y_lo = a_mn[1].max(b_mn[1]);
    let y_hi = a_mx[1].min(b_mx[1]);
    let x_lo = a_mn[0].max(b_mn[0]);
    let x_hi = a_mx[0].min(b_mx[0]);
    if x_hi <= x_lo + 1e-6 || y_hi <= y_lo + 1e-6 {
        return 0.0;
    }

    let mut segs_a: Vec<([f64; 2], [f64; 2])> = Vec::new();
    let mut segs_b: Vec<([f64; 2], [f64; 2])> = Vec::new();
    let mut ys: Vec<f64> = vec![y_lo, y_hi];

    for ring in std::iter::once(a_outer).chain(a_holes.iter()) {
        let n = ring.pts.len();
        for i in 0..n {
            let p0 = ring.pts[i];
            let p1 = ring.pts[(i + 1) % n];
            segs_a.push((p0, p1));
            if p0[1] > y_lo && p0[1] < y_hi {
                ys.push(p0[1]);
            }
        }
    }
    for ring in std::iter::once(b_outer).chain(b_holes.iter()) {
        let n = ring.pts.len();
        for i in 0..n {
            let p0 = ring.pts[i];
            let p1 = ring.pts[(i + 1) % n];
            segs_b.push((p0, p1));
            if p0[1] > y_lo && p0[1] < y_hi {
                ys.push(p0[1]);
            }
        }
    }
    for &(a0, a1) in &segs_a {
        for &(b0, b1) in &segs_b {
            if let Some(yi) = segment_intersection_y(a0, a1, b0, b1) {
                if yi > y_lo && yi < y_hi {
                    ys.push(yi);
                }
            }
        }
    }

    ys.sort_by(|u, v| u.partial_cmp(v).unwrap_or(std::cmp::Ordering::Equal));
    let mut unique_ys: Vec<f64> = Vec::with_capacity(ys.len());
    for y in ys {
        if unique_ys.last().is_none_or(|&prev| (y - prev).abs() > 1e-9) {
            unique_ys.push(y);
        }
    }

    let mut total = 0.0;
    for w in unique_ys.windows(2) {
        let dy = w[1] - w[0];
        if dy <= 1e-9 {
            continue;
        }
        let y_mid = 0.5 * (w[0] + w[1]);
        let ia = scanline_x_intervals(a_outer, a_holes, y_mid);
        if ia.is_empty() {
            continue;
        }
        let ib = scanline_x_intervals(b_outer, b_holes, y_mid);
        if ib.is_empty() {
            continue;
        }
        total += intersect_intervals_len(&ia, &ib) * dy;
    }
    total
}
