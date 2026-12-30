//! Deterministic 3D spatial & topology sanity checker (`bimmux audit`).
//!
//! Pure-Rust replacement for `filters/bimmux_audit.py` (1,265 LOC) with zero numpy/shapely
//! dependencies, 100% parity on both `standard` and `bim-ready` profiles, and single-source
//! defaults from `bimmux_ir::defaults::geometry_defaults()`.

use bimmux_ir::defaults::geometry_defaults;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

pub const VALID_PROFILES: &[&str] = &["standard", "bim-ready"];
const FLOAT_EPS_M: f64 = 1e-9;

fn status_rgb(sev: &str) -> [u8; 3] {
    match sev {
        "fail" => [234, 67, 53],
        "warn" => [245, 166, 35],
        _ => [76, 183, 130],
    }
}

fn round_n(v: f64, decimals: i32) -> f64 {
    let f = 10f64.powi(decimals);
    let r = (v * f).round() / f;
    if r == 0.0 {
        0.0
    } else {
        r
    }
}

fn non_empty_str(val: Option<&Value>) -> bool {
    val.and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty())
}

fn as_pt3_m(val: Option<&Value>, scale: f64) -> Option<[f64; 3]> {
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

fn v3_sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn v3_add(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn v3_scale(a: [f64; 3], s: f64) -> [f64; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}

fn v3_norm(a: [f64; 3]) -> f64 {
    (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt()
}

fn v3_cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn dist_2d(a: [f64; 2], b: [f64; 2]) -> f64 {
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

fn point_near_segment_2d(p: [f64; 3], a: [f64; 3], b: [f64; 3], tol: f64) -> bool {
    point_to_segment_dist_2d([p[0], p[1]], [a[0], a[1]], [b[0], b[1]]) <= tol
}

// ---------------------------------------------------------------------------
// Pure-Rust 2D Polygon geometry (replaces shapely.geometry.Polygon)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Poly2D {
    pts: Vec<[f64; 2]>,
    area: f64,
    centroid: [f64; 2],
    valid: bool,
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

    fn contains_point(&self, p: [f64; 2]) -> bool {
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

    fn dist_to_boundary(&self, p: [f64; 2]) -> f64 {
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

    fn contains_point_buffered(&self, p: [f64; 2], buffer_m: f64) -> bool {
        self.contains_point(p) || self.dist_to_boundary(p) <= buffer_m
    }

    /// Equivalent to `self.contains(other.buffer(-shrink_m))` for convex/simple openings.
    fn contains_opening(&self, other: &Poly2D, tol_m: f64) -> bool {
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

fn curve_pts_m(curve: &Value, scale: f64) -> Vec<[f64; 3]> {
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

fn iter_element_points_m(el: &Value, idx: usize, scale: f64) -> Vec<(String, [f64; 3])> {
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

fn check_curve_short_segments(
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

fn check_loop_short_segments(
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

// ---------------------------------------------------------------------------
// Deterministic key & hosted insert pattern classifiers (regex-free)
// ---------------------------------------------------------------------------

fn is_uuid_or_hex32_token(tok: &str) -> bool {
    let b = tok.as_bytes();
    if b.len() == 32 && b.iter().all(|c| c.is_ascii_hexdigit()) {
        return true;
    }
    if b.len() == 36
        && b[8] == b'-'
        && b[13] == b'-'
        && b[18] == b'-'
        && b[23] == b'-'
    {
        return b.iter().enumerate().all(|(i, c)| {
            matches!(i, 8 | 13 | 18 | 23) || c.is_ascii_hexdigit()
        });
    }
    false
}

fn contains_uuid_or_hex32(sk: &str) -> bool {
    // Split on '/', ':', '_', '.' (keep '-' inside UUID candidates first)
    for part in sk.split(['/', ':', '_', '.']) {
        if is_uuid_or_hex32_token(part) {
            return true;
        }
        // Also check sub-parts split on '-' for standalone 32-hex tokens
        for sub in part.split('-') {
            if sub.len() == 32 && sub.bytes().all(|c| c.is_ascii_hexdigit()) {
                return true;
            }
        }
    }
    false
}

fn is_generic_autoname(s: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "obj",
        "mesh",
        "box",
        "cube",
        "body",
        "solid",
        "brep",
        "item",
        "group",
        "component",
        "layer",
        "element",
        "elem",
        "unnamed",
        "default",
    ];
    let lower = s.to_ascii_lowercase();
    for pref in PREFIXES {
        if let Some(rest) = lower.strip_prefix(pref) {
            let digits = rest
                .strip_prefix(['_', '.', '-', ' '])
                .unwrap_or(rest);
            if !digits.is_empty() && digits.bytes().all(|c| c.is_ascii_digit()) {
                return true;
            }
        }
    }
    false
}

fn classify_non_deterministic_key(sync_key: &str) -> Option<&'static str> {
    let sk = sync_key.trim();
    if sk.is_empty() {
        return Some("empty_sync_key");
    }
    if contains_uuid_or_hex32(sk) {
        return Some("uuid_or_hex_guid");
    }
    if is_generic_autoname(sk) {
        return Some("generic_auto_name");
    }
    if let Some(leaf) = sk.rsplit(['/', ':']).next() {
        if !leaf.is_empty() && is_generic_autoname(leaf) {
            return Some("generic_auto_name");
        }
    }
    None
}

fn has_door_or_window_word(raw: &str) -> bool {
    // 1. Whole-word ASCII match: door, doors, window, windows
    let lower = raw.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    for word in ["doors", "door", "windows", "window"] {
        let mut start = 0;
        while let Some(pos) = lower[start..].find(word) {
            let abs = start + pos;
            let end = abs + word.len();
            let before_ok = abs == 0 || !bytes[abs - 1].is_ascii_alphabetic();
            let after_ok = end == bytes.len() || !bytes[end].is_ascii_alphabetic();
            if before_ok && after_ok {
                return true;
            }
            start = abs + 1;
        }
    }
    // 2. CamelCase `Door` / `Window` not preceded by `out` (case-sensitive)
    for word in ["Door", "Window"] {
        let mut start = 0;
        while let Some(pos) = raw[start..].find(word) {
            let abs = start + pos;
            let preceded_by_out = abs >= 3 && raw[abs - 3..abs].eq_ignore_ascii_case("out");
            if !preceded_by_out {
                return true;
            }
            start = abs + 1;
        }
    }
    // 3. Cyrillic door/window substrings
    let unicode_low = raw.to_lowercase();
    unicode_low.contains("двер") || unicode_low.contains("окн") || unicode_low.contains("окон")
}

fn looks_like_hosted_insert(el: &Value) -> bool {
    let raw_cat = el
        .get("category")
        .or_else(|| el.get("revit").and_then(|r| r.get("category")))
        .and_then(Value::as_str)
        .unwrap_or("");
    let cat_low = raw_cat.trim().to_lowercase();
    if matches!(
        cat_low.as_str(),
        "ost_doors" | "ost_windows" | "doors" | "windows"
    ) {
        return true;
    }
    for field in [
        Some(raw_cat),
        el.get("family_name").and_then(Value::as_str),
        el.get("type_name").and_then(Value::as_str),
        el.get("sync_key").and_then(Value::as_str),
        el.get("name").and_then(Value::as_str),
    ]
    .into_iter()
    .flatten()
    {
        if !field.trim().is_empty() && has_door_or_window_word(field) {
            return true;
        }
    }
    false
}

fn native_direct_shape_suggested_kind(cat: &str) -> Option<&'static str> {
    match cat.trim().to_lowercase().as_str() {
        "ost_walls" | "walls" | "wall" => Some("wall"),
        "ost_floors" | "floors" | "floor" => Some("floor"),
        "ost_roofs" | "roofs" | "roof" => Some("roof"),
        "ost_ceilings" | "ceilings" | "ceiling" => Some("ceiling"),
        "ost_columns" | "ost_structuralcolumns" | "columns" | "structural columns" | "column" => {
            Some("column")
        }
        "ost_structuralframing" | "structural framing" | "beams" | "beam" => Some("beam"),
        "ost_stairs" | "stairs" | "stair" => Some("stair"),
        "ost_ramps" | "ramps" | "ramp" => Some("ramp"),
        "ost_stairsrailing" | "ost_railings" | "railings" | "railing" => Some("railing"),
        _ => None,
    }
}

fn default_hint(code: &str, loop_gap_mm: f64) -> String {
    match code {
        "TINY_ELEMENT" => {
            "Verify wall segment length; merge or remove sliver walls below 100 mm.".to_string()
        }
        "FLOATING_ELEMENT" => "Snap element base elevation to its declared level or specify an intentional base_offset / support.".to_string(),
        "CLEAR_HEIGHT" => "Increase wall height or top_level elevation to meet the 2400 mm architectural clear height.".to_string(),
        "SLAB_GEOMETRY" => format!(
            "Ensure slab boundary and opening loops are closed (< {} mm gap), non-self-intersecting, and openings lie strictly inside the parent boundary.",
            loop_gap_mm
        ),
        "Z_GAP_TO_SLAB" => "Bind wall top_level to the overhead slab level or extend wall height to close the vertical Z-gap.".to_string(),
        "CLASH_3D" => "Trim wall top or bind top_level to the overhead slab so it does not protrude through the slab.".to_string(),
        "DUPLICATE_OVERLAP" => "Remove duplicate or overlapping element definitions sharing the same footprint.".to_string(),
        "WALL_CORNER_GAP" => "Extend or trim wall centerlines so endpoints meet cleanly axis-to-axis at corners and T-junctions.".to_string(),
        "ROOM_UNENCLOSED" => "Verify surrounding walls/curtain walls form a closed loop with room_bounding enabled, or add room separator lines.".to_string(),
        "AREA_SCHEME_OVERLAP" => "Trim or split overlapping area boundaries so zones in the same (level, area_scheme) do not double-count floor area.".to_string(),
        "ROOM_NO_FLOOR_BELOW" => "Move the room placement point onto a floor slab on its level, or verify the floor boundary/openings on this level.".to_string(),
        _ => String::new(),
    }
}

fn levels_map_m(elements: &[Value], scale: f64) -> HashMap<String, f64> {
    let mut out = HashMap::new();
    for el in elements {
        if el.get("kind").and_then(Value::as_str) == Some("level") {
            let z = el.get("elevation").and_then(Value::as_f64).unwrap_or(0.0) * scale;
            if let Some(n) = el.get("name").and_then(Value::as_str) {
                if !n.is_empty() {
                    out.insert(n.to_lowercase(), z);
                }
            }
            if let Some(sk) = el.get("sync_key").and_then(Value::as_str) {
                if !sk.is_empty() {
                    out.insert(sk.to_lowercase(), z);
                }
            }
        }
    }
    out
}

fn element_bbox_m(
    el: &Value,
    levels_z: &HashMap<String, f64>,
    scale: f64,
    units: &str,
) -> Option<([f64; 3], [f64; 3])> {
    let defs = geometry_defaults();
    let kind = el.get("kind").and_then(Value::as_str)?.to_lowercase();

    let minmax = |pts: &[[f64; 3]]| -> Option<([f64; 3], [f64; 3])> {
        if pts.is_empty() {
            return None;
        }
        let mut mn = [f64::INFINITY; 3];
        let mut mx = [f64::NEG_INFINITY; 3];
        for p in pts {
            for k in 0..3 {
                mn[k] = mn[k].min(p[k]);
                mx[k] = mx[k].max(p[k]);
            }
        }
        Some((mn, mx))
    };

    match kind.as_str() {
        "wall" => {
            let cpts = curve_pts_m(el.get("curve")?, scale);
            if cpts.len() < 2 {
                return None;
            }
            let z_curve = cpts[0][2];
            let lvl_key = el
                .get("level")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_lowercase();
            let mut z0 = levels_z.get(&lvl_key).copied().unwrap_or(z_curve);
            if (z_curve - z0).abs() > 0.005 && el.get("base_offset").is_none() {
                z0 = z_curve;
            }
            z0 += el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
            let tk = el
                .get("top_level")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_lowercase();
            let z1 = if let Some(&tz) = levels_z.get(&tk) {
                tz + el.get("top_offset").and_then(Value::as_f64).unwrap_or(0.0) * scale
            } else {
                let def_h = if units == "mm" {
                    defs.wall_default_height_mm
                } else {
                    defs.wall_default_height_mm / 1000.0
                };
                z0 + el.get("height").and_then(Value::as_f64).unwrap_or(def_h) * scale
            };
            let hw = (defs.wall_thickness_mm / 1000.0) * 0.5;
            let mut pts = Vec::with_capacity(cpts.len() * 2);
            for p in cpts {
                pts.push([p[0] - hw, p[1] - hw, z0]);
                pts.push([p[0] + hw, p[1] + hw, z1]);
            }
            minmax(&pts)
        }
        "floor" | "roof" | "ceiling" => {
            let mut pts = Vec::new();
            if let Some(bnd) = el.get("boundary").and_then(Value::as_array) {
                for seg in bnd {
                    pts.extend(curve_pts_m(seg, scale));
                }
            }
            if pts.is_empty() {
                return None;
            }
            let lvl_key = el
                .get("level")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_lowercase();
            let z_lvl = levels_z.get(&lvl_key).copied().unwrap_or(pts[0][2])
                + el.get("offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
            let thick_m = match kind.as_str() {
                "roof" => defs.roof_thickness_mm / 1000.0,
                "ceiling" => defs.ceiling_thickness_mm / 1000.0,
                _ => defs.floor_thickness_mm / 1000.0,
            };
            let (mn, mx) = minmax(&pts)?;
            Some(([mn[0], mn[1], z_lvl - thick_m], [mx[0], mx[1], z_lvl]))
        }
        "column" => {
            let p0 = as_pt3_m(el.get("base_point").or_else(|| el.get("base")), scale)?;
            let tk = el
                .get("top_level")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_lowercase();
            let p1 = if let Some(tp) = as_pt3_m(el.get("top_point").or_else(|| el.get("top")), scale)
            {
                tp
            } else if let Some(&tz) = levels_z.get(&tk) {
                let top_off = el.get("top_offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
                [p0[0], p0[1], tz + top_off]
            } else {
                let def_h = if units == "mm" {
                    defs.column_default_height_mm
                } else {
                    defs.column_default_height_mm / 1000.0
                };
                [
                    p0[0],
                    p0[1],
                    p0[2] + el.get("height").and_then(Value::as_f64).unwrap_or(def_h) * scale,
                ]
            };
            let hw = (defs.column_width_mm / 1000.0) * 0.5;
            let hd = (defs.column_depth_mm / 1000.0) * 0.5;
            Some((
                [p0[0].min(p1[0]) - hw, p0[1].min(p1[1]) - hd, p0[2].min(p1[2])],
                [p0[0].max(p1[0]) + hw, p0[1].max(p1[1]) + hd, p0[2].max(p1[2])],
            ))
        }
        "beam" => {
            let cpts = curve_pts_m(el.get("curve")?, scale);
            if cpts.len() < 2 {
                return None;
            }
            let (mn, mx) = minmax(&cpts)?;
            let hw = (defs.beam_width_mm / 1000.0) * 0.5;
            let bh = defs.beam_height_mm / 1000.0;
            Some(([mn[0] - hw, mn[1] - hw, mn[2] - bh], [mx[0] + hw, mx[1] + hw, mx[2]]))
        }
        "stair" | "ramp" | "railing" => {
            let scale_mm = scale * 1000.0;
            let lvl_z_mm: HashMap<String, f64> = levels_z
                .iter()
                .map(|(k, &v)| (k.clone(), v * 1000.0))
                .collect();
            let mesh = match kind.as_str() {
                "stair" => bimmux_geom::build_stair_mesh(el, scale_mm, &lvl_z_mm),
                "ramp" => bimmux_geom::build_ramp_mesh(el, scale_mm, &lvl_z_mm),
                _ => bimmux_geom::build_railing_mesh(el, scale_mm, &lvl_z_mm, None),
            }?;
            let pts_m: Vec<[f64; 3]> = mesh
                .0
                .into_iter()
                .map(|v| [v[0] * 0.001, v[1] * 0.001, v[2] * 0.001])
                .collect();
            minmax(&pts_m)
        }
        "pipe" | "duct" | "cable_tray" | "conduit" => {
            let mut cpts = el
                .get("curve")
                .map(|c| curve_pts_m(c, scale))
                .unwrap_or_default();
            if cpts.len() < 2 {
                if let (Some(p0), Some(p1)) = (
                    as_pt3_m(el.get("start"), scale),
                    as_pt3_m(el.get("end"), scale),
                ) {
                    cpts = vec![p0, p1];
                }
            }
            if cpts.len() < 2 {
                return None;
            }
            let (mn, mx) = minmax(&cpts)?;
            let insul_m = el.get("insulation_mm").and_then(Value::as_f64).unwrap_or(0.0) / 1000.0;
            let pad = match kind.as_str() {
                "pipe" => {
                    let r = el
                        .get("diameter_mm")
                        .and_then(Value::as_f64)
                        .unwrap_or(defs.pipe_diameter_mm)
                        / 2000.0
                        + insul_m;
                    [r, r, r]
                }
                "conduit" => {
                    let r = el
                        .get("diameter_mm")
                        .and_then(Value::as_f64)
                        .unwrap_or(defs.conduit_diameter_mm)
                        / 2000.0;
                    [r, r, r]
                }
                "duct" => {
                    let shape = el
                        .get("shape")
                        .and_then(Value::as_str)
                        .unwrap_or("rectangular")
                        .to_lowercase();
                    if shape == "round" {
                        let r = el
                            .get("diameter_mm")
                            .and_then(Value::as_f64)
                            .unwrap_or(defs.duct_diameter_mm)
                            / 2000.0
                            + insul_m;
                        [r, r, r]
                    } else {
                        let hw = el
                            .get("width_mm")
                            .and_then(Value::as_f64)
                            .unwrap_or(defs.duct_width_mm)
                            / 2000.0
                            + insul_m;
                        let hh = el
                            .get("height_mm")
                            .and_then(Value::as_f64)
                            .unwrap_or(defs.duct_height_mm)
                            / 2000.0
                            + insul_m;
                        [hw, hw, hh]
                    }
                }
                _ => {
                    let hw = el
                        .get("width_mm")
                        .and_then(Value::as_f64)
                        .unwrap_or(defs.cable_tray_width_mm)
                        / 2000.0;
                    let hh = el
                        .get("height_mm")
                        .and_then(Value::as_f64)
                        .unwrap_or(defs.cable_tray_height_mm)
                        / 2000.0;
                    [hw, hw, hh]
                }
            };
            Some((
                [mn[0] - pad[0], mn[1] - pad[1], mn[2] - pad[2]],
                [mx[0] + pad[0], mx[1] + pad[1], mx[2] + pad[2]],
            ))
        }
        "mep_equipment" => {
            let p = as_pt3_m(el.get("location"), scale)?;
            let w_m = el
                .get("width_mm")
                .and_then(Value::as_f64)
                .unwrap_or(defs.mep_equipment_size_mm[0])
                / 1000.0;
            let d_m = el
                .get("depth_mm")
                .and_then(Value::as_f64)
                .unwrap_or(defs.mep_equipment_size_mm[1])
                / 1000.0;
            let h_m = el
                .get("height_mm")
                .and_then(Value::as_f64)
                .unwrap_or(defs.mep_equipment_size_mm[2])
                / 1000.0;
            Some((
                [p[0] - w_m * 0.5, p[1] - d_m * 0.5, p[2]],
                [p[0] + w_m * 0.5, p[1] + d_m * 0.5, p[2] + h_m],
            ))
        }
        "direct_shape" => {
            let mesh = el.get("mesh").or_else(|| {
                el.get("geometry_ref").and_then(|g| g.get("fallback_mesh"))
            })?;
            let verts = mesh.get("vertices")?.as_array()?;
            let pts: Vec<[f64; 3]> = verts
                .iter()
                .filter_map(|v| as_pt3_m(Some(v), scale))
                .collect();
            minmax(&pts)
        }
        "family_instance" => {
            if let Some(apts) = el.get("adaptive_points").and_then(Value::as_array) {
                let pts: Vec<[f64; 3]> = apts
                    .iter()
                    .filter_map(|p| as_pt3_m(Some(p), scale))
                    .collect();
                if !pts.is_empty() {
                    return minmax(&pts);
                }
            }
            let p = as_pt3_m(el.get("location"), scale)?;
            Some(([p[0] - 0.25, p[1] - 0.25, p[2] - 0.25], [p[0] + 0.25, p[1] + 0.25, p[2] + 0.25]))
        }
        _ => None,
    }
}

fn loop_to_polygon_2d(loop_val: &Value, scale: f64) -> (Option<Poly2D>, f64) {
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
fn polygons_overlap_area_m2(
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

fn declared_area_m2(el: &Value) -> Option<f64> {
    let parse_f64 = |v: &Value| -> Option<f64> {
        if let Some(n) = v.as_f64() {
            return n.is_finite().then_some(n);
        }
        if let Some(s) = v.as_str() {
            return s.trim().replace(',', ".").parse::<f64>().ok().filter(|n| n.is_finite());
        }
        None
    };
    for key in ["area_m2", "area"] {
        if let Some(v) = el.get(key).and_then(parse_f64) {
            if v > 0.0 {
                return Some(v);
            }
        }
    }
    for container in ["quantities", "parameters", "params"] {
        if let Some(obj) = el.get(container).and_then(Value::as_object) {
            for key in [
                "Area",
                "area",
                "area_m2",
                "RUS_Area",
                "GrossFloorArea",
                "NetFloorArea",
                "Qto_SpaceBaseQuantities.GrossFloorArea",
                "Qto_SpaceBaseQuantities.NetFloorArea",
            ] {
                if let Some(v) = obj.get(key).and_then(parse_f64) {
                    if v > 0.0 {
                        return Some(v);
                    }
                }
            }
        }
    }
    None
}

fn area_scheme_str(el: &Value) -> String {
    if let Some(s) = el.get("area_scheme").and_then(Value::as_str) {
        let t = s.trim();
        if !t.is_empty() {
            return t.to_string();
        }
    }
    for container in ["parameters", "params"] {
        if let Some(obj) = el.get(container).and_then(Value::as_object) {
            for key in ["AreaScheme", "area_scheme", "Area Scheme"] {
                if let Some(s) = obj.get(key).and_then(Value::as_str) {
                    let t = s.trim();
                    if !t.is_empty() {
                        return t.to_string();
                    }
                }
            }
        }
    }
    String::new()
}

struct WallRec {
    idx: usize,
    sync_key: String,
    p0: [f64; 3],
    p1: [f64; 3],
    base_z: f64,
    top_z: f64,
    thickness_m: f64,
}

struct SlabRec {
    sync_key: String,
    kind: String,
    level_lower: String,
    poly: Poly2D,
    openings: Vec<Poly2D>,
    bottom_z: f64,
    top_z: f64,
}

struct RoomRec {
    idx: usize,
    sync_key: String,
    name: String,
    level_raw: String,
    level_lower: String,
    loc_m: Option<[f64; 3]>,
    poly: Option<Poly2D>,
}

struct AreaRec {
    idx: usize,
    sync_key: String,
    level_raw: String,
    level_lower: String,
    scheme_raw: String,
    scheme_lower: String,
    poly: Poly2D,
    openings: Vec<Poly2D>,
    z_m: f64,
}

fn slab_covers_wall_xy(s: &SlabRec, mid_xy: [f64; 2], wall_half_thick_m: f64) -> bool {
    // Only consider a slab to cover the wall in plan if the wall solid actually overlaps the slab
    // (tolerance = half wall thickness minus 5mm, so exterior insulation/cladding outside the slab
    // edge or touching face-to-face is excluded while bearing walls centered on the edge remain covered).
    let tol_m = if wall_half_thick_m > 0.005 {
        wall_half_thick_m - 0.005
    } else {
        0.001
    };
    if !s.poly.contains_point_buffered(mid_xy, tol_m) {
        return false;
    }
    for op in &s.openings {
        if op.contains_point(mid_xy) && op.dist_to_boundary(mid_xy) > wall_half_thick_m {
            return false;
        }
    }
    true
}

fn dist_z_to_slab(z: f64, s: &SlabRec) -> f64 {
    if z < s.bottom_z {
        s.bottom_z - z
    } else if z > s.top_z {
        z - s.top_z
    } else {
        0.0
    }
}

struct ColRec {
    idx: usize,
    sync_key: String,
    p0: [f64; 3],
    p1: [f64; 3],
}

struct BeamRec {
    idx: usize,
    sync_key: String,
    p0: [f64; 3],
    p1: [f64; 3],
}

struct PendingDefect {
    el_idx: usize,
    item: Value,
    annotation: Value,
}

/// Configurable thresholds for [`audit_scene_with_config`].
#[derive(Debug, Clone, Copy)]
pub struct AuditConfig {
    /// Vertical tolerance (mm) around each level band and building top before flagging
    /// elevation anomalies (default: `1000.0`).
    pub level_tolerance_mm: f64,
}

impl Default for AuditConfig {
    fn default() -> Self {
        Self {
            level_tolerance_mm: crate::elevation::DEFAULT_LEVEL_TOLERANCE_MM,
        }
    }
}

/// Run deterministic 3D spatial & topology audit on `doc` with default [`AuditConfig`]
/// (mutating `elements[].annotations[]` and returning the structured audit report JSON).
pub fn audit_scene(
    doc: &mut Value,
    prev_doc: Option<&Value>,
    profile: &str,
) -> Result<Value, String> {
    audit_scene_with_config(doc, prev_doc, profile, &AuditConfig::default())
}

/// Run deterministic 3D spatial, topology, elevation & host-insert audit on `doc`
/// (mutating `elements[].annotations[]` and returning the structured audit report JSON).
pub fn audit_scene_with_config(
    doc: &mut Value,
    prev_doc: Option<&Value>,
    profile: &str,
    config: &AuditConfig,
) -> Result<Value, String> {
    if !VALID_PROFILES.contains(&profile) {
        return Err(format!(
            "Unsupported profile '{}'; expected one of {:?}.",
            profile, VALID_PROFILES
        ));
    }
    if !config.level_tolerance_mm.is_finite() || config.level_tolerance_mm < 0.0 {
        return Err(format!(
            "Invalid level_tolerance_mm '{}'; expected a finite value >= 0.",
            config.level_tolerance_mm
        ));
    }

    let elev_analysis = crate::elevation::analyze_elevations(doc, None, config.level_tolerance_mm);

    let defs = geometry_defaults();
    let max_origin_m = defs.large_coord_max_m;
    let min_seg_mm = defs.short_segment_min_mm;
    let min_seg_m = min_seg_mm / 1000.0;
    let loop_gap_mm = defs.loop_closure_max_gap_mm;
    let loop_gap_m = loop_gap_mm / 1000.0;

    let units = doc
        .get("units")
        .and_then(Value::as_str)
        .unwrap_or("mm")
        .to_lowercase();
    let scale = if units == "m" { 1.0 } else { 0.001 };
    let inv_scale = 1.0 / scale;

    let elements: Vec<Value> = doc
        .get("elements")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let levels_z = levels_map_m(&elements, scale);
    let sys_thick_mm = bimmux_geom::extract_system_type_thicknesses_mm(doc);
    let scale_mm = scale * 1000.0;
    let mut unique_lvl_zs: Vec<i64> = levels_z
        .values()
        .map(|z| (z * 1_000_000.0).round() as i64)
        .collect();
    unique_lvl_zs.sort();
    unique_lvl_zs.dedup();

    let to_doc_pt = |pt_m: [f64; 3]| -> Value {
        json!([
            round_n(pt_m[0] * inv_scale, 2),
            round_n(pt_m[1] * inv_scale, 2),
            round_n(pt_m[2] * inv_scale, 2),
        ])
    };

    let mut bboxes: HashMap<String, ([f64; 3], [f64; 3])> = HashMap::new();
    for el in &elements {
        let sk = el.get("sync_key").and_then(Value::as_str).unwrap_or("");
        if let Some(bb) = element_bbox_m(el, &levels_z, scale, &units) {
            bboxes.insert(sk.to_string(), bb);
        }
    }

    let default_loc_m = |el: &Value| -> Option<[f64; 3]> {
        let sk = el.get("sync_key").and_then(Value::as_str).unwrap_or("");
        if let Some((mn, mx)) = bboxes.get(sk) {
            return Some(v3_scale(v3_add(*mn, *mx), 0.5));
        }
        for field in ["location", "base_point", "base", "start", "center"] {
            if let Some(pt) = as_pt3_m(el.get(field), scale) {
                return Some(pt);
            }
        }
        if let Some(c) = el.get("curve") {
            if let Some(pt) = as_pt3_m(c.get("start"), scale) {
                return Some(pt);
            }
        }
        None
    };

    let mut pending: Vec<PendingDefect> = Vec::new();
    let mut record = |el_idx: usize,
                      code: &str,
                      severity: &str,
                      loc_m: Option<[f64; 3]>,
                      message: String,
                      metrics: Value,
                      path_override: Option<String>,
                      hint_override: Option<String>| {
        let el = &elements[el_idx];
        let sk = el.get("sync_key").and_then(Value::as_str).unwrap_or("");
        let kind = el.get("kind").and_then(Value::as_str).unwrap_or("");
        let resolved_path = path_override.unwrap_or_else(|| format!("$.elements[{}]", el_idx));
        let resolved_hint = hint_override.unwrap_or_else(|| default_hint(code, loop_gap_mm));
        let resolved_loc = loc_m.or_else(|| default_loc_m(el));
        let loc_doc = resolved_loc.map(to_doc_pt);

        let item = json!({
            "sync_key": sk,
            "kind": kind,
            "code": code,
            "status": severity,
            "path": resolved_path,
            "hint": resolved_hint,
            "location": loc_doc,
            "message": message,
            "metrics": metrics,
        });
        let mut vis = json!({
            "defect_code": code,
            "label_text": code,
        });
        if let Some(ref l) = loc_doc {
            vis["location"] = l.clone();
            vis["label_point"] = l.clone();
        }
        let ann = json!({
            "filter": "bimmux-audit",
            "domain": "clash",
            "status": severity,
            "code": code,
            "path": resolved_path,
            "hint": resolved_hint,
            "metrics": metrics,
            "message": format!("[{}] {}", code, message),
            "color_rgb": status_rgb(severity),
            "visualization": vis,
        });
        pending.push(PendingDefect {
            el_idx,
            item,
            annotation: ann,
        });
    };

    let mut walls: Vec<WallRec> = Vec::new();
    let mut slabs: Vec<SlabRec> = Vec::new();
    let mut columns: Vec<ColRec> = Vec::new();
    let mut beams: Vec<BeamRec> = Vec::new();
    let mut rooms: Vec<RoomRec> = Vec::new();
    let mut areas: Vec<AreaRec> = Vec::new();
    let mut total_wall_len_m = 0.0f64;
    let mut total_floor_area_m2 = 0.0f64;

    for (idx, el) in elements.iter().enumerate() {
        let sk = el
            .get("sync_key")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let kind = el
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_lowercase();

        match kind.as_str() {
            "wall" => {
                let cpts = el
                    .get("curve")
                    .map(|c| curve_pts_m(c, scale))
                    .unwrap_or_default();
                if cpts.len() >= 2 {
                    let p0 = cpts[0];
                    let p1 = *cpts.last().unwrap();
                    let len = dist_2d([p0[0], p0[1]], [p1[0], p1[1]]);
                    total_wall_len_m += len;
                    let lvl_str = el.get("level").and_then(Value::as_str).unwrap_or("");
                    let lvl_z = levels_z.get(&lvl_str.to_lowercase()).copied();
                    let base_off =
                        el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0);
                    let base_z = p0[2] + base_off * scale;
                    let tk = el
                        .get("top_level")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_lowercase();
                    let top_z = if let Some(&tz) = levels_z.get(&tk) {
                        tz + el.get("top_offset").and_then(Value::as_f64).unwrap_or(0.0) * scale
                    } else {
                        let def_h = if units == "mm" {
                            defs.wall_default_height_mm
                        } else {
                            defs.wall_default_height_mm / 1000.0
                        };
                        let h_m = el.get("height").and_then(Value::as_f64).unwrap_or(def_h) * scale;
                        lvl_z.unwrap_or(base_z) + base_off * scale + h_m
                    };

                    if len < 0.10 {
                        record(
                            idx,
                            "TINY_ELEMENT",
                            "warn",
                            Some(v3_scale(v3_add(p0, p1), 0.5)),
                            format!("Wall length {:.0}mm is below 100mm minimum.", len * 1000.0),
                            json!({ "length_mm": round_n(len * 1000.0, 1) }),
                            None,
                            None,
                        );
                    }
                    if let Some(lz) = lvl_z {
                        if (p0[2] - lz).abs() > 0.05 && base_off == 0.0 {
                            let dz_mm = round_n((p0[2] - lz) * 1000.0, 1);
                            record(
                                idx,
                                "FLOATING_ELEMENT",
                                "fail",
                                Some([(p0[0] + p1[0]) * 0.5, (p0[1] + p1[1]) * 0.5, p0[2]]),
                                format!(
                                    "Wall curve Z={:.0}mm differs from level '{}' (Z={:.0}mm) by {:+.0}mm.",
                                    p0[2] * 1000.0,
                                    lvl_str,
                                    lz * 1000.0,
                                    dz_mm
                                ),
                                json!({ "z_delta_mm": dz_mm }),
                                None,
                                None,
                            );
                        }
                    }
                    let wall_h = top_z - lvl_z.unwrap_or(base_z);
                    if wall_h > 0.0 && wall_h < 2.4 {
                        record(
                            idx,
                            "CLEAR_HEIGHT",
                            "warn",
                            Some([(p0[0] + p1[0]) * 0.5, (p0[1] + p1[1]) * 0.5, top_z]),
                            format!(
                                "Wall height {:.0}mm is below 2400mm architectural clear height.",
                                wall_h * 1000.0
                            ),
                            json!({ "height_mm": round_n(wall_h * 1000.0, 1) }),
                            None,
                            None,
                        );
                    }

                    let wall_thick_m = bimmux_geom::resolve_wall_thickness_with_source(
                        el,
                        scale_mm,
                        Some(&sys_thick_mm),
                        None,
                    )
                    .mm / 1000.0;
                    walls.push(WallRec {
                        idx,
                        sync_key: sk,
                        p0,
                        p1,
                        base_z,
                        top_z,
                        thickness_m: wall_thick_m,
                    });
                }
            }
            "floor" | "roof" | "ceiling" => {
                let (poly_opt, gap) = el
                    .get("boundary")
                    .map(|b| loop_to_polygon_2d(b, scale))
                    .unwrap_or((None, 0.0));
                let lvl_str = el.get("level").and_then(Value::as_str).unwrap_or("");
                let z_lvl = levels_z.get(&lvl_str.to_lowercase()).copied().unwrap_or(0.0)
                    + el.get("offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
                let ctr = poly_opt
                    .as_ref()
                    .map(|p| [p.centroid[0], p.centroid[1], z_lvl])
                    .unwrap_or([0.0, 0.0, z_lvl]);
                if gap > loop_gap_m + FLOAT_EPS_M {
                    record(
                        idx,
                        "SLAB_GEOMETRY",
                        "fail",
                        Some(ctr),
                        format!("Slab boundary loop has open gap of {:.1}mm.", gap * 1000.0),
                        json!({ "gap_mm": round_n(gap * 1000.0, 1) }),
                        None,
                        None,
                    );
                }
                if let Some(poly) = poly_opt {
                    if !poly.valid {
                        record(
                            idx,
                            "SLAB_GEOMETRY",
                            "fail",
                            Some(ctr),
                            "Slab boundary polygon is self-intersecting / invalid.".to_string(),
                            json!({}),
                            None,
                            None,
                        );
                    } else {
                        if kind == "floor" {
                            total_floor_area_m2 += poly.area;
                        }
                        let mut valid_openings = Vec::new();
                        if let Some(openings) = el.get("openings").and_then(Value::as_array) {
                            for (oi, op) in openings.iter().enumerate() {
                                let (op_poly_opt, op_gap) = loop_to_polygon_2d(op, scale);
                                if let Some(op_poly) = op_poly_opt {
                                    if op_gap > loop_gap_m + FLOAT_EPS_M || !op_poly.valid {
                                        record(
                                            idx,
                                            "SLAB_GEOMETRY",
                                            "fail",
                                            Some(ctr),
                                            format!(
                                                "Opening #{} loop is invalid or unclosed (gap={:.1}mm).",
                                                oi,
                                                op_gap * 1000.0
                                            ),
                                            json!({}),
                                            None,
                                            None,
                                        );
                                    } else if !poly.contains_opening(&op_poly, 0.01) {
                                        record(
                                            idx,
                                            "SLAB_GEOMETRY",
                                            "fail",
                                            Some([op_poly.centroid[0], op_poly.centroid[1], z_lvl]),
                                            format!(
                                                "Opening #{} lies outside parent slab boundary.",
                                                oi
                                            ),
                                            json!({}),
                                            None,
                                            None,
                                        );
                                    } else {
                                        if kind == "floor" {
                                            total_floor_area_m2 -= op_poly.area;
                                        }
                                        valid_openings.push(op_poly);
                                    }
                                }
                            }
                        }
                        let slab_thick_m = bimmux_geom::resolve_slab_thickness_with_source(
                            el,
                            &kind,
                            scale_mm,
                            Some(&sys_thick_mm),
                            None,
                        )
                        .mm / 1000.0;
                        let (bottom_z, top_z) = if kind == "roof" {
                            (z_lvl, z_lvl + slab_thick_m)
                        } else {
                            (z_lvl - slab_thick_m, z_lvl)
                        };
                        slabs.push(SlabRec {
                            sync_key: sk,
                            kind,
                            level_lower: lvl_str.trim().to_lowercase(),
                            poly,
                            openings: valid_openings,
                            bottom_z,
                            top_z,
                        });
                    }
                }
            }
            "column" => {
                if let Some(p0) = as_pt3_m(el.get("base_point").or_else(|| el.get("base")), scale) {
                    let lvl_str = el.get("level").and_then(Value::as_str).unwrap_or("");
                    let lvl_z = levels_z.get(&lvl_str.to_lowercase()).copied();
                    let tk = el
                        .get("top_level")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_lowercase();
                    let p1 = if let Some(tp) =
                        as_pt3_m(el.get("top_point").or_else(|| el.get("top")), scale)
                    {
                        tp
                    } else if let Some(&tz) = levels_z.get(&tk) {
                        let top_off = el.get("top_offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
                        [p0[0], p0[1], tz + top_off]
                    } else {
                        let def_h = if units == "mm" {
                            defs.column_default_height_mm
                        } else {
                            defs.column_default_height_mm / 1000.0
                        };
                        [
                            p0[0],
                            p0[1],
                            p0[2]
                                + el.get("height").and_then(Value::as_f64).unwrap_or(def_h) * scale,
                        ]
                    };
                    if let Some(lz) = lvl_z {
                        if (p0[2] - lz).abs() > 0.05 {
                            let dz_mm = round_n((p0[2] - lz) * 1000.0, 1);
                            record(
                                idx,
                                "FLOATING_ELEMENT",
                                "fail",
                                Some(p0),
                                format!(
                                    "Column base Z={:.0}mm floats {:+.0}mm off level '{}' (Z={:.0}mm).",
                                    p0[2] * 1000.0,
                                    dz_mm,
                                    lvl_str,
                                    lz * 1000.0
                                ),
                                json!({ "z_delta_mm": dz_mm }),
                                None,
                                None,
                            );
                        }
                    }
                    columns.push(ColRec {
                        idx,
                        sync_key: sk,
                        p0,
                        p1,
                    });
                }
            }
            "beam" => {
                let cpts = el
                    .get("curve")
                    .map(|c| curve_pts_m(c, scale))
                    .unwrap_or_default();
                if cpts.len() >= 2 {
                    beams.push(BeamRec {
                        idx,
                        sync_key: sk,
                        p0: cpts[0],
                        p1: *cpts.last().unwrap(),
                    });
                }
            }
            "room" => {
                let lvl_str = el.get("level").and_then(Value::as_str).unwrap_or("").trim();
                let lvl_low = lvl_str.to_lowercase();
                let name = el
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let loc_m = as_pt3_m(el.get("location").or_else(|| el.get("point")), scale);
                let has_boundary = el
                    .get("boundary")
                    .and_then(Value::as_array)
                    .is_some_and(|a| !a.is_empty());
                let (poly_opt, gap) = el
                    .get("boundary")
                    .map(|b| loop_to_polygon_2d(b, scale))
                    .unwrap_or((None, 0.0));
                let has_valid_boundary = poly_opt
                    .as_ref()
                    .is_some_and(|p| p.valid && p.area > 1e-4)
                    && gap <= loop_gap_m + FLOAT_EPS_M;
                let decl_area = declared_area_m2(el);
                if !has_valid_boundary && decl_area.is_none() {
                    let z_lvl = levels_z.get(&lvl_low).copied().unwrap_or(0.0);
                    let pt = loc_m.or_else(|| {
                        poly_opt
                            .as_ref()
                            .map(|p| [p.centroid[0], p.centroid[1], z_lvl])
                    });
                    record(
                        idx,
                        "ROOM_UNENCLOSED",
                        "warn",
                        pt,
                        format!(
                            "Room '{}' ({}) has no closed boundary and zero/missing area.",
                            if name.is_empty() { &sk } else { &name },
                            sk
                        ),
                        json!({
                            "level": lvl_str,
                            "has_boundary": has_boundary,
                            "boundary_gap_mm": round_n(gap * 1000.0, 1),
                        }),
                        None,
                        None,
                    );
                }
                rooms.push(RoomRec {
                    idx,
                    sync_key: sk,
                    name,
                    level_raw: lvl_str.to_string(),
                    level_lower: lvl_low,
                    loc_m,
                    poly: poly_opt.filter(|p| p.valid && p.area > 1e-4),
                });
            }
            "area" => {
                let lvl_str = el.get("level").and_then(Value::as_str).unwrap_or("").trim();
                let lvl_low = lvl_str.to_lowercase();
                let scheme_raw = area_scheme_str(el);
                let scheme_lower = scheme_raw.to_lowercase();
                let (poly_opt, gap) = el
                    .get("boundary")
                    .map(|b| loop_to_polygon_2d(b, scale))
                    .unwrap_or((None, 0.0));
                if let Some(poly) = poly_opt.filter(|p| p.valid && p.area > 1e-4) {
                    if gap <= loop_gap_m + FLOAT_EPS_M {
                        let mut valid_openings = Vec::new();
                        if let Some(openings) = el.get("openings").and_then(Value::as_array) {
                            for op in openings {
                                let (op_poly_opt, op_gap) = loop_to_polygon_2d(op, scale);
                                if let Some(op_poly) = op_poly_opt.filter(|p| p.valid && p.area > 1e-4) {
                                    if op_gap <= loop_gap_m + FLOAT_EPS_M {
                                        valid_openings.push(op_poly);
                                    }
                                }
                            }
                        }
                        let z_m = levels_z.get(&lvl_low).copied().unwrap_or(0.0);
                        areas.push(AreaRec {
                            idx,
                            sync_key: sk,
                            level_raw: lvl_str.to_string(),
                            level_lower: lvl_low,
                            scheme_raw,
                            scheme_lower,
                            poly,
                            openings: valid_openings,
                            z_m,
                        });
                    }
                }
            }
            _ => {}
        }
    }

    // 1. Check Z-gaps between wall tops and overhead structural floor/roof slab undersides.
    // Suspended ceilings are excluded (walls normally run past them to the slab above).
    // Among candidate slabs covering the wall in plan, pick the one closest to the WALL TOP
    // so floor screeds or intermediate landings near the wall base do not mask the real overhead slab.
    for w in &walls {
        let mid_xy = [(w.p0[0] + w.p1[0]) * 0.5, (w.p0[1] + w.p1[1]) * 0.5];
        let wall_half_thick_m = w.thickness_m * 0.5;
        let candidates: Vec<&SlabRec> = slabs
            .iter()
            .filter(|s| {
                s.kind != "ceiling"
                    && s.top_z > w.base_z + 0.5
                    && slab_covers_wall_xy(s, mid_xy, wall_half_thick_m)
            })
            .collect();
        let overhead_slab = candidates.iter().copied().min_by(|a, b| {
            dist_z_to_slab(w.top_z, a)
                .partial_cmp(&dist_z_to_slab(w.top_z, b))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        if let Some(s) = overhead_slab {
            let gap_to_bottom_m = s.bottom_z - w.top_z;
            let protrusion_above_top_m = w.top_z - s.top_z;
            if (0.02..=1.2).contains(&gap_to_bottom_m) {
                record(
                    w.idx,
                    "Z_GAP_TO_SLAB",
                    "warn",
                    Some([mid_xy[0], mid_xy[1], w.top_z]),
                    format!(
                        "Wall top (Z={:.0}mm) stops {:.0}mm short of overhead {} '{}' underside (Z={:.0}mm).",
                        w.top_z * 1000.0,
                        gap_to_bottom_m * 1000.0,
                        s.kind,
                        s.sync_key,
                        s.bottom_z * 1000.0
                    ),
                    json!({
                        "z_gap_mm": round_n(gap_to_bottom_m * 1000.0, 1),
                        "slab_sync_key": s.sync_key,
                    }),
                    None,
                    None,
                );
            } else if protrusion_above_top_m > 0.15 && protrusion_above_top_m <= 1.2 {
                // Parapets along the perimeter of a roof (or topmost slab when roof build-up is a floor)
                // intentionally rise above the slab top and are not 3D clashes.
                let is_topmost = !candidates.iter().any(|other| other.top_z > s.top_z + 0.05);
                let perim_tol = w.thickness_m + 0.15;
                let strictly_deep_inside = |pt: [f64; 2]| -> bool {
                    s.poly.contains_point(pt) && s.poly.dist_to_boundary(pt) > perim_tol
                };
                let on_perimeter = !strictly_deep_inside([w.p0[0], w.p0[1]])
                    && !strictly_deep_inside(mid_xy)
                    && !strictly_deep_inside([w.p1[0], w.p1[1]]);
                let is_parapet = (s.kind == "roof" || is_topmost) && on_perimeter;
                if !is_parapet {
                    record(
                        w.idx,
                        "CLASH_3D",
                        "warn",
                        Some([mid_xy[0], mid_xy[1], s.top_z]),
                        format!(
                            "Wall top (Z={:.0}mm) protrudes {:.0}mm above overhead {} '{}' (Z={:.0}mm).",
                            w.top_z * 1000.0,
                            protrusion_above_top_m * 1000.0,
                            s.kind,
                            s.sync_key,
                            s.top_z * 1000.0
                        ),
                        json!({ "protrusion_mm": round_n(protrusion_above_top_m * 1000.0, 1) }),
                        None,
                        None,
                    );
                }
            }
        }
    }

    // 2. Check wall corner micro-gaps (15mm .. 450mm) and exact/near duplicates
    for i in 0..walls.len() {
        for j in (i + 1)..walls.len() {
            let wi = &walls[i];
            let wj = &walls[j];
            if (wi.base_z - wj.base_z).abs() > 0.5 {
                continue;
            }
            let z_overlap = wi.top_z.min(wj.top_z) - wi.base_z.max(wj.base_z);
            let vi = [wi.p1[0] - wi.p0[0], wi.p1[1] - wi.p0[1]];
            let vj = [wj.p1[0] - wj.p0[0], wj.p1[1] - wj.p0[1]];
            let li = vi[0].hypot(vi[1]);
            let lj = vj[0].hypot(vj[1]);
            let mut parallel_non_overlapping = false;
            if li > 1e-6 && lj > 1e-6 {
                let ui = [vi[0] / li, vi[1] / li];
                let uj = [vj[0] / lj, vj[1] / lj];
                let cos_angle = (ui[0] * uj[0] + ui[1] * uj[1]).abs();
                if cos_angle > 0.998 {
                    let perp0 = ((wj.p0[0] - wi.p0[0]) * (-ui[1])
                        + (wj.p0[1] - wi.p0[1]) * ui[0])
                        .abs();
                    let perp1 = ((wj.p1[0] - wi.p0[0]) * (-ui[1])
                        + (wj.p1[1] - wi.p0[1]) * ui[0])
                        .abs();
                    let perp_dist_m = 0.5 * (perp0 + perp1);
                    let touch_dist_m = 0.5 * (wi.thickness_m + wj.thickness_m);
                    // Face-to-face touching or separated layers (within 5mm tolerance) are NOT duplicates.
                    if perp_dist_m >= touch_dist_m - 0.005 {
                        parallel_non_overlapping = true;
                        let t0 = (wj.p0[0] - wi.p0[0]) * ui[0] + (wj.p0[1] - wi.p0[1]) * ui[1];
                        let t1 = (wj.p1[0] - wi.p0[0]) * ui[0] + (wj.p1[1] - wi.p0[1]) * ui[1];
                        let along_overlap_m = t0.max(t1).min(li) - t0.min(t1).max(0.0);
                        if along_overlap_m > 0.05 {
                            // Side-by-side parallel wall layers: neither duplicate nor unclosed corner.
                            continue;
                        }
                    }
                }
            }
            let d_same = dist_2d([wi.p0[0], wi.p0[1]], [wj.p0[0], wj.p0[1]])
                .max(dist_2d([wi.p1[0], wi.p1[1]], [wj.p1[0], wj.p1[1]]));
            let d_rev = dist_2d([wi.p0[0], wi.p0[1]], [wj.p1[0], wj.p1[1]])
                .max(dist_2d([wi.p1[0], wi.p1[1]], [wj.p0[0], wj.p0[1]]));
            let d_min = d_same.min(d_rev);
            if !parallel_non_overlapping && d_min < 0.15 && z_overlap > 0.005 {
                let mut mid = v3_scale(v3_add(wi.p0, wi.p1), 0.5);
                mid[2] = (wi.base_z + wi.top_z) * 0.5;
                record(
                    wj.idx,
                    "DUPLICATE_OVERLAP",
                    "fail",
                    Some(mid),
                    format!(
                        "Wall overlaps almost identically with '{}' (offset {:.0}mm).",
                        wi.sync_key,
                        d_min * 1000.0
                    ),
                    json!({
                        "other_sync_key": wi.sync_key,
                        "offset_mm": round_n(d_min * 1000.0, 1),
                    }),
                    None,
                    None,
                );
                continue;
            }
            for pa in [wi.p0, wi.p1] {
                for pb in [wj.p0, wj.p1] {
                    let dist = dist_2d([pa[0], pa[1]], [pb[0], pb[1]]);
                    if dist > 0.015
                        && dist <= 0.45
                        && !point_near_segment_2d(pa, wj.p0, wj.p1, 0.015)
                        && !point_near_segment_2d(pb, wi.p0, wi.p1, 0.015)
                    {
                        let mut gap_pt = v3_scale(v3_add(pa, pb), 0.5);
                        gap_pt[2] = wi.base_z + 1.5;
                        record(
                            wi.idx,
                            "WALL_CORNER_GAP",
                            "warn",
                            Some(gap_pt),
                            format!(
                                "Unclosed corner gap of {:.0}mm between '{}' and '{}'.",
                                dist * 1000.0,
                                wi.sync_key,
                                wj.sync_key
                            ),
                            json!({
                                "gap_mm": round_n(dist * 1000.0, 1),
                                "other_sync_key": wj.sync_key,
                            }),
                            None,
                            None,
                        );
                    }
                }
            }
        }
    }

    // 3. Check unsupported / floating beams
    for (bi, b) in beams.iter().enumerate() {
        let mut supported = [false, false];
        for (end_idx, pt) in [b.p0, b.p1].into_iter().enumerate() {
            for c in &columns {
                if dist_2d([pt[0], pt[1]], [c.p1[0], c.p1[1]]) <= 0.25
                    && (pt[2] - c.p1[2]).abs() <= 0.30
                {
                    supported[end_idx] = true;
                    break;
                }
            }
            if !supported[end_idx] {
                for w in &walls {
                    if pt[2] >= w.base_z - 0.2
                        && pt[2] <= w.top_z + 0.3
                        && point_near_segment_2d(pt, w.p0, w.p1, 0.25)
                    {
                        supported[end_idx] = true;
                        break;
                    }
                }
            }
            if !supported[end_idx] {
                for (bj, ob) in beams.iter().enumerate() {
                    if bi == bj {
                        continue;
                    }
                    if (pt[2] - ob.p0[2]).abs() <= 0.25
                        && point_near_segment_2d(pt, ob.p0, ob.p1, 0.25)
                    {
                        supported[end_idx] = true;
                        break;
                    }
                }
            }
        }
        if !supported[0] && !supported[1] {
            let mid = v3_scale(v3_add(b.p0, b.p1), 0.5);
            record(
                b.idx,
                "FLOATING_ELEMENT",
                "fail",
                Some(mid),
                format!(
                    "Beam '{}' has neither end supported by a column, structural wall, or girder (Z={:.0}mm).",
                    b.sync_key,
                    mid[2] * 1000.0
                ),
                json!({ "z_mm": round_n(mid[2] * 1000.0, 1) }),
                None,
                None,
            );
        }
    }

    // 4. Check duplicate columns
    for i in 0..columns.len() {
        for j in (i + 1)..columns.len() {
            let d = v3_norm(v3_sub(columns[i].p0, columns[j].p0));
            if d < 0.20 {
                record(
                    columns[j].idx,
                    "DUPLICATE_OVERLAP",
                    "fail",
                    Some(columns[j].p0),
                    format!(
                        "Column overlaps with '{}' (distance {:.0}mm).",
                        columns[i].sync_key,
                        d * 1000.0
                    ),
                    json!({
                        "other_sync_key": columns[i].sync_key,
                        "distance_mm": round_n(d * 1000.0, 1),
                    }),
                    None,
                    None,
                );
            }
        }
    }

    // 4b. Check room floor support (ROOM_NO_FLOOR_BELOW) when floor slabs exist on the room's level
    let floor_slabs: Vec<&SlabRec> = slabs.iter().filter(|s| s.kind == "floor").collect();
    if !floor_slabs.is_empty() {
        for r in &rooms {
            let ref_xy = if let Some(pt) = r.loc_m {
                [pt[0], pt[1]]
            } else if let Some(ref poly) = r.poly {
                poly.centroid
            } else {
                continue;
            };
            let mut candidates: Vec<&SlabRec> = if !r.level_lower.is_empty() {
                floor_slabs
                    .iter()
                    .copied()
                    .filter(|s| s.level_lower == r.level_lower)
                    .collect()
            } else {
                Vec::new()
            };
            if candidates.is_empty() {
                let r_z = levels_z
                    .get(&r.level_lower)
                    .copied()
                    .or_else(|| r.loc_m.map(|p| p[2]));
                if let Some(rz) = r_z {
                    candidates = floor_slabs
                        .iter()
                        .copied()
                        .filter(|s| (s.top_z - rz).abs() <= 0.50)
                        .collect();
                }
            }
            if candidates.is_empty() {
                continue;
            }
            let supported = candidates.iter().any(|s| {
                s.poly.contains_point_buffered(ref_xy, 0.15)
                    && !s
                        .openings
                        .iter()
                        .any(|op| op.contains_point(ref_xy) && op.dist_to_boundary(ref_xy) > 0.05)
            });
            if !supported {
                let z = r
                    .loc_m
                    .map(|p| p[2])
                    .or_else(|| levels_z.get(&r.level_lower).copied())
                    .unwrap_or(0.0);
                record(
                    r.idx,
                    "ROOM_NO_FLOOR_BELOW",
                    "warn",
                    Some([ref_xy[0], ref_xy[1], z]),
                    format!(
                        "Room '{}' ({}) on level '{}' lies outside all floor slabs (or inside a slab opening) on that level.",
                        if r.name.is_empty() { &r.sync_key } else { &r.name },
                        r.sync_key,
                        r.level_raw
                    ),
                    json!({
                        "level": r.level_raw,
                        "floor_slabs_on_level": candidates.len(),
                    }),
                    None,
                    None,
                );
            }
        }
    }

    // 4c. Check overlapping area zones within the same (level, area_scheme)
    for i in 0..areas.len() {
        for j in (i + 1)..areas.len() {
            let a = &areas[i];
            let b = &areas[j];
            if a.level_lower != b.level_lower || a.scheme_lower != b.scheme_lower {
                continue;
            }
            let overlap_m2 = polygons_overlap_area_m2(&a.poly, &a.openings, &b.poly, &b.openings);
            if overlap_m2 > 0.25 {
                let mid = [
                    0.5 * (a.poly.centroid[0] + b.poly.centroid[0]),
                    0.5 * (a.poly.centroid[1] + b.poly.centroid[1]),
                    b.z_m,
                ];
                record(
                    b.idx,
                    "AREA_SCHEME_OVERLAP",
                    "warn",
                    Some(mid),
                    format!(
                        "Area '{}' overlaps '{}' in scheme '{}' on level '{}' by {:.2} m2.",
                        b.sync_key,
                        a.sync_key,
                        if b.scheme_raw.is_empty() { "default" } else { &b.scheme_raw },
                        b.level_raw,
                        overlap_m2
                    ),
                    json!({
                        "other_sync_key": a.sync_key,
                        "area_scheme": b.scheme_raw,
                        "level": b.level_raw,
                        "overlap_area_m2": round_n(overlap_m2, 2),
                    }),
                    None,
                    None,
                );
            }
        }
    }

    // 5. BIM-Ready profile checks (all 7 rules)
    if profile == "bim-ready" {
        let mut declared_levels: HashSet<String> = HashSet::new();
        let mut all_sync_keys: HashSet<String> = HashSet::new();
        for el in &elements {
            if let Some(sk) = el.get("sync_key").and_then(Value::as_str) {
                let t = sk.trim();
                if !t.is_empty() {
                    all_sync_keys.insert(t.to_string());
                }
            }
            if el
                .get("kind")
                .and_then(Value::as_str)
                .is_some_and(|k| k.eq_ignore_ascii_case("level"))
            {
                for cand in [
                    el.get("name"),
                    el.get("sync_key"),
                    el.get("parameters").and_then(|p| p.get("name")),
                    el.get("params").and_then(|p| p.get("name")),
                ] {
                    if let Some(s) = cand.and_then(Value::as_str) {
                        let t = s.trim();
                        if !t.is_empty() {
                            declared_levels.insert(t.to_lowercase());
                        }
                    }
                }
            }
        }

        for (idx, el) in elements.iter().enumerate() {
            let base = format!("$.elements[{}]", idx);
            let sk = el.get("sync_key").and_then(Value::as_str).unwrap_or("");
            let kind = el
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_lowercase();

            // 5.1 LARGE_COORDINATES (fail)
            let mut worst_3d = 0.0f64;
            let mut worst_xy = 0.0f64;
            let mut worst_path: Option<String> = None;
            let mut worst_pt: Option<[f64; 3]> = None;
            for (pt_path, pt_m) in iter_element_points_m(el, idx, scale) {
                let d_xy = pt_m[0].hypot(pt_m[1]);
                let d_3d = v3_norm(pt_m);
                if (d_xy > max_origin_m + FLOAT_EPS_M || d_3d > max_origin_m + FLOAT_EPS_M)
                    && d_3d > worst_3d
                {
                    worst_3d = d_3d;
                    worst_xy = d_xy;
                    worst_path = Some(pt_path);
                    worst_pt = Some(pt_m);
                }
            }
            if let (Some(wp), Some(wpt)) = (worst_path, worst_pt) {
                record(
                    idx,
                    "LARGE_COORDINATES",
                    "fail",
                    Some(wpt),
                    format!(
                        "Element '{}' has coordinates {:.1}m from origin (XY={:.1}m), exceeding {:.0}m limit.",
                        sk, worst_3d, worst_xy, max_origin_m
                    ),
                    json!({
                        "distance_m": round_n(worst_3d, 3),
                        "xy_distance_m": round_n(worst_xy, 3),
                        "max_allowed_m": max_origin_m,
                    }),
                    Some(wp),
                    Some("Translate geometry near Project Base Point (0, 0, 0) within 500 m; store any real-world survey/GIS shift in coord_system.offset.".to_string()),
                );
            }

            // 5.2 NON_DETERMINISTIC_KEY (warn)
            if let Some(reason) = classify_non_deterministic_key(sk) {
                record(
                    idx,
                    "NON_DETERMINISTIC_KEY",
                    "warn",
                    None,
                    format!(
                        "Element sync_key '{}' looks non-deterministic or auto-generated ({}).",
                        sk, reason
                    ),
                    json!({ "sync_key": sk, "reason": reason }),
                    Some(format!("{}.sync_key", base)),
                    Some("Use a deterministic, hierarchical sync_key (e.g. 'arch/L1/wall/north_01') so Revit ExtensibleStorage tracking stays idempotent.".to_string()),
                );
            }

            // 5.3 SHORT_SEGMENT (fail)
            let mut short_hits: Vec<(String, f64, [f64; 3])> = Vec::new();
            if let Some(curve) = el.get("curve").filter(|c| c.is_object()) {
                short_hits.extend(check_curve_short_segments(
                    curve,
                    &format!("{}.curve", base),
                    scale,
                    min_seg_m,
                ));
            } else if matches!(
                kind.as_str(),
                "wall" | "beam" | "grid" | "pipe" | "duct" | "cable_tray" | "conduit"
            ) {
                if let (Some(p0), Some(p1)) = (
                    as_pt3_m(el.get("start"), scale),
                    as_pt3_m(el.get("end"), scale),
                ) {
                    let seg_len = v3_norm(v3_sub(p1, p0));
                    if seg_len < min_seg_m - FLOAT_EPS_M {
                        short_hits.push((base.clone(), seg_len, v3_scale(v3_add(p0, p1), 0.5)));
                    }
                }
            }

            if kind == "column" {
                let p0 = as_pt3_m(el.get("base_point").or_else(|| el.get("base")), scale);
                let p1 = as_pt3_m(el.get("top_point").or_else(|| el.get("top")), scale);
                if let (Some(a), Some(b)) = (p0, p1) {
                    let seg_len = v3_norm(v3_sub(b, a));
                    if seg_len < min_seg_m - FLOAT_EPS_M {
                        short_hits.push((base.clone(), seg_len, v3_scale(v3_add(a, b), 0.5)));
                    }
                } else if let Some(a) = p0 {
                    let tk = el
                        .get("top_level")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_lowercase();
                    if let Some(&tz) = levels_z.get(&tk) {
                        let seg_len = (tz - a[2]).abs();
                        if seg_len < min_seg_m - FLOAT_EPS_M {
                            short_hits.push((format!("{}.top_level", base), seg_len, a));
                        }
                    } else if let Some(h) = el.get("height").and_then(Value::as_f64) {
                        let seg_len = (h * scale).abs();
                        if seg_len < min_seg_m - FLOAT_EPS_M {
                            short_hits.push((format!("{}.height", base), seg_len, a));
                        }
                    }
                }
            }

            for loop_field in ["boundary", "profile"] {
                if let Some(lv) = el.get(loop_field).filter(|v| v.is_array()) {
                    short_hits.extend(check_loop_short_segments(
                        lv,
                        &format!("{}.{}", base, loop_field),
                        scale,
                        min_seg_m,
                    ));
                }
            }

            for multi_field in ["openings", "sub_divisions"] {
                if let Some(loops) = el.get(multi_field).and_then(Value::as_array) {
                    for (oi, sub) in loops.iter().enumerate() {
                        short_hits.extend(check_loop_short_segments(
                            sub,
                            &format!("{}.{}[{}]", base, multi_field, oi),
                            scale,
                            min_seg_m,
                        ));
                    }
                }
            }

            for poly_field in ["polyline", "points"] {
                if poly_field == "points" && kind == "toposolid" {
                    continue;
                }
                if let Some(arr) = el.get(poly_field).and_then(Value::as_array) {
                    if arr.len() >= 2 {
                        let parsed: Vec<Option<[f64; 3]>> =
                            arr.iter().map(|p| as_pt3_m(Some(p), scale)).collect();
                        if parsed.iter().all(Option::is_some) {
                            let valid: Vec<[f64; 3]> = parsed.into_iter().flatten().collect();
                            for pi in 0..(valid.len() - 1) {
                                let seg_len = v3_norm(v3_sub(valid[pi + 1], valid[pi]));
                                if seg_len < min_seg_m - FLOAT_EPS_M {
                                    short_hits.push((
                                        format!("{}.{}[{}]", base, poly_field, pi),
                                        seg_len,
                                        v3_scale(v3_add(valid[pi], valid[pi + 1]), 0.5),
                                    ));
                                }
                            }
                        }
                    }
                }
            }

            for (seg_path, seg_len_m, seg_loc_m) in short_hits {
                let len_mm = round_n(seg_len_m * 1000.0, 3);
                record(
                    idx,
                    "SHORT_SEGMENT",
                    "fail",
                    Some(seg_loc_m),
                    format!(
                        "Segment at {} has length {:.3}mm (< {:.1}mm BIM-ready minimum).",
                        seg_path, len_mm, min_seg_mm
                    ),
                    json!({ "length_mm": len_mm, "min_mm": min_seg_mm }),
                    Some(seg_path),
                    Some(format!(
                        "Remove degenerate micro-segments or increase segment length to >= {} mm ({} m), comfortably above Revit's ShortCurveTolerance (~0.8 mm).",
                        min_seg_mm, min_seg_m
                    )),
                );
            }

            // 5.4 MISSING_LEVEL_DECLARATION (warn)
            if kind != "level" {
                for lvl_field in ["level", "top_level"] {
                    if let Some(lv) = el.get(lvl_field).and_then(Value::as_str) {
                        let trimmed = lv.trim();
                        if !trimmed.is_empty() && !declared_levels.contains(&trimmed.to_lowercase())
                        {
                            record(
                                idx,
                                "MISSING_LEVEL_DECLARATION",
                                "warn",
                                None,
                                format!(
                                    "Element '{}' references undeclared {} '{}' (no kind='level' element declares it).",
                                    sk, lvl_field, trimmed
                                ),
                                json!({ "field": lvl_field, "referenced_level": trimmed }),
                                Some(format!("{}.{}", base, lvl_field)),
                                Some(format!(
                                    "Declare a kind='level' element for '{}' before referencing it in '{}', or use a level name from 'bimmux pull --catalog'.",
                                    trimmed, lvl_field
                                )),
                            );
                        }
                    }
                }
            }

            // 5.5 DIRECT_SHAPE_OVERUSE (warn)
            if kind == "direct_shape" {
                let cat_raw = el
                    .get("category")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                if let Some(suggested) = native_direct_shape_suggested_kind(cat_raw) {
                    record(
                        idx,
                        "DIRECT_SHAPE_OVERUSE",
                        "warn",
                        None,
                        format!(
                            "DirectShape '{}' uses native category '{}'; use parametric kind='{}' instead.",
                            sk, cat_raw, suggested
                        ),
                        json!({ "category": cat_raw, "suggested_kind": suggested }),
                        Some(format!("{}.category", base)),
                        Some(format!(
                            "Replace direct_shape with native parametric kind='{}' (centerline, structural axis, or closed boundary loop); reserve direct_shape for sculptural/freeform geometry only.",
                            suggested
                        )),
                    );
                }
            }

            // 5.6 UNHOSTED_INSERT (fail on broken host_sync_key; warn on unhosted door/window family_instance)
            if let Some(hk_raw) = el.get("host_sync_key").and_then(Value::as_str) {
                let hk = hk_raw.trim();
                if !hk.is_empty() && !all_sync_keys.contains(hk) {
                    record(
                        idx,
                        "UNHOSTED_INSERT",
                        "fail",
                        None,
                        format!(
                            "Element '{}' references host_sync_key '{}' which does not exist in elements[].",
                            sk, hk
                        ),
                        json!({ "host_sync_key": hk, "reason": "missing_host" }),
                        Some(format!("{}.host_sync_key", base)),
                        Some(format!(
                            "Declare the host element with sync_key='{}' in elements[] or fix host_sync_key to match an existing host wall/slab.",
                            hk
                        )),
                    );
                }
            } else if kind == "family_instance" && looks_like_hosted_insert(el) {
                let fam_hint = el
                    .get("family_name")
                    .or_else(|| el.get("category"))
                    .and_then(Value::as_str)
                    .unwrap_or("family_instance");
                record(
                    idx,
                    "UNHOSTED_INSERT",
                    "warn",
                    None,
                    format!(
                        "Hosted architectural insert '{}' ({}) is missing host_sync_key.",
                        sk, fam_hint
                    ),
                    json!({ "reason": "missing_host_sync_key" }),
                    Some(format!("{}.host_sync_key", base)),
                    Some("Specify host_sync_key pointing to the host wall so Revit hosts the door/window automatically instead of floating or requiring manual boolean wall cuts.".to_string()),
                );
            }

            // 5.7 MISSING_TYPE_NAME (warn)
            if matches!(
                kind.as_str(),
                "wall" | "floor" | "roof" | "ceiling" | "column" | "beam" | "family_instance"
            ) && !non_empty_str(el.get("type_name"))
            {
                record(
                    idx,
                    "MISSING_TYPE_NAME",
                    "warn",
                    None,
                    format!("Native '{}' element '{}' is missing a concrete type_name.", kind, sk),
                    json!({ "missing_field": "type_name", "kind": kind }),
                    Some(format!("{}.type_name", base)),
                    Some("Query 'bimmux pull --catalog' and bind a real Revit type_name from the target template instead of leaving type_name empty.".to_string()),
                );
            }
            if matches!(kind.as_str(), "column" | "beam" | "family_instance")
                && !non_empty_str(el.get("family_name"))
            {
                record(
                    idx,
                    "MISSING_TYPE_NAME",
                    "warn",
                    None,
                    format!("Native '{}' element '{}' is missing a concrete family_name.", kind, sk),
                    json!({ "missing_field": "family_name", "kind": kind }),
                    Some(format!("{}.family_name", base)),
                    Some("Query 'bimmux pull --catalog' and bind a real Revit family_name from the target template instead of leaving family_name empty.".to_string()),
                );
            }
        }
    }

    // Attach annotations to mutated `doc`
    if let Some(els_mut) = doc.get_mut("elements").and_then(Value::as_array_mut) {
        for p in &pending {
            if let Some(obj) = els_mut.get_mut(p.el_idx).and_then(Value::as_object_mut) {
                if !obj.get("annotations").is_some_and(Value::is_array) {
                    obj.insert("annotations".into(), Value::Array(Vec::new()));
                }
                if let Some(anns) = obj.get_mut("annotations").and_then(Value::as_array_mut) {
                    anns.push(p.annotation.clone());
                }
            }
        }
        for item in &elev_analysis.items {
            if let Some(obj) = els_mut.get_mut(item.el_idx).and_then(Value::as_object_mut) {
                if !obj.get("annotations").is_some_and(Value::is_array) {
                    obj.insert("annotations".into(), Value::Array(Vec::new()));
                }
                let loc_doc = to_doc_pt([
                    item.location_mm[0] * 0.001,
                    item.location_mm[1] * 0.001,
                    item.location_mm[2] * 0.001,
                ]);
                let ann = json!({
                    "filter": "bimmux-audit",
                    "domain": "clash",
                    "status": item.status,
                    "code": item.code,
                    "path": format!("$.elements[{}]", item.el_idx),
                    "metrics": {
                        "delta_z_mm": item.delta_z_mm,
                        "dist_mm": item.dist_mm,
                        "level": item.level,
                        "host_sync_key": item.host_sync_key,
                    },
                    "message": format!("[{}] {}", item.code, item.message),
                    "color_rgb": status_rgb(&item.status),
                    "visualization": {
                        "defect_code": item.code,
                        "label_text": item.code,
                        "location": loc_doc,
                        "label_point": loc_doc,
                    },
                });
                if let Some(anns) = obj.get_mut("annotations").and_then(Value::as_array_mut) {
                    anns.push(ann);
                }
            }
        }
    }

    // Global bounding box
    let scene_bbox_m = if bboxes.is_empty() {
        Value::Null
    } else {
        let mut mn = [f64::INFINITY; 3];
        let mut mx = [f64::NEG_INFINITY; 3];
        for (lo, hi) in bboxes.values() {
            for k in 0..3 {
                mn[k] = mn[k].min(lo[k]);
                mx[k] = mx[k].max(hi[k]);
            }
        }
        json!({
            "min": [round_n(mn[0], 3), round_n(mn[1], 3), round_n(mn[2], 3)],
            "max": [round_n(mx[0], 3), round_n(mx[1], 3), round_n(mx[2], 3)],
            "size": [round_n(mx[0] - mn[0], 3), round_n(mx[1] - mn[1], 3), round_n(mx[2] - mn[2], 3)],
        })
    };

    // Optional geometric delta against --prev IR
    let diff_summary = if let Some(prev) = prev_doc {
        let prev_units = prev
            .get("units")
            .and_then(Value::as_str)
            .unwrap_or("mm")
            .to_lowercase();
        let prev_scale = if prev_units == "m" { 1.0 } else { 0.001 };
        let prev_els = prev
            .get("elements")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let prev_lvls = levels_map_m(prev_els, prev_scale);
        let mut prev_bboxes: HashMap<String, ([f64; 3], [f64; 3])> = HashMap::new();
        let mut prev_keys: BTreeSet<String> = BTreeSet::new();
        for pel in prev_els {
            let psk = pel
                .get("sync_key")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if let Some(pbb) = element_bbox_m(pel, &prev_lvls, prev_scale, &prev_units) {
                prev_bboxes.insert(psk.clone(), pbb);
            }
            prev_keys.insert(psk);
        }
        let cur_keys: BTreeSet<String> = elements
            .iter()
            .map(|e| {
                e.get("sync_key")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string()
            })
            .collect();
        let added: Vec<String> = cur_keys.difference(&prev_keys).cloned().collect();
        let removed: Vec<String> = prev_keys.difference(&cur_keys).cloned().collect();
        let mut moved: Vec<Value> = Vec::new();
        for k in cur_keys.intersection(&prev_keys) {
            if let (Some((c0, c1)), Some((p0, p1))) = (bboxes.get(k), prev_bboxes.get(k)) {
                let c_cur = v3_scale(v3_add(*c0, *c1), 0.5);
                let c_prev = v3_scale(v3_add(*p0, *p1), 0.5);
                let delta_mm = v3_scale(v3_sub(c_cur, c_prev), 1000.0);
                let sz_cur = v3_sub(*c1, *c0);
                let sz_prev = v3_sub(*p1, *p0);
                let d_size_mm = v3_norm(v3_sub(sz_cur, sz_prev)) * 1000.0;
                if v3_norm(delta_mm) > 5.0 || d_size_mm > 5.0 {
                    moved.push(json!({
                        "sync_key": k,
                        "centroid_shift_mm": [
                            round_n(delta_mm[0], 1),
                            round_n(delta_mm[1], 1),
                            round_n(delta_mm[2], 1),
                        ]
                    }));
                }
            }
        }
        json!({ "added": added, "removed": removed, "moved": moved })
    } else {
        Value::Null
    };

    let mut fails = 0usize;
    let mut warns = 0usize;
    let mut by_code: BTreeMap<String, usize> = BTreeMap::new();
    let mut defects: Vec<Value> = Vec::with_capacity(pending.len());
    for p in pending {
        match p.item.get("status").and_then(Value::as_str) {
            Some("fail") => fails += 1,
            Some("warn") => warns += 1,
            _ => {}
        }
        if let Some(c) = p.item.get("code").and_then(Value::as_str) {
            *by_code.entry(c.to_string()).or_insert(0) += 1;
        }
        defects.push(p.item);
    }

    // Grouped elevation, building-envelope, and host-wall insert anomalies (ARC-192).
    for group in &elev_analysis.groups {
        let item = crate::elevation::grouped_anomaly_to_defect_json(group, &units);
        match item.get("status").and_then(Value::as_str) {
            Some("fail") => fails += 1,
            Some("warn") => warns += 1,
            _ => {}
        }
        if let Some(c) = item.get("code").and_then(Value::as_str) {
            *by_code.entry(c.to_string()).or_insert(0) += 1;
        }
        defects.push(item);
    }

    // Pure-geometry 2D drawing layout & annotation checks (IR v0.4 `drawings` only).
    if doc.get("drawings").is_some_and(Value::is_object) {
        for item in crate::drawings::audit_drawings(doc) {
            match item.get("status").and_then(Value::as_str) {
                Some("fail") => fails += 1,
                Some("warn") => warns += 1,
                _ => {}
            }
            if let Some(c) = item.get("code").and_then(Value::as_str) {
                *by_code.entry(c.to_string()).or_insert(0) += 1;
            }
            defects.push(item);
        }
    }

    let elev_anomalies_json = serde_json::to_value(&elev_analysis).unwrap_or(Value::Null);

    let by_code_val = Value::Object(
        by_code
            .iter()
            .map(|(k, v)| (k.clone(), json!(v)))
            .collect::<Map<String, Value>>(),
    );

    let total_wall_len_r = round_n(total_wall_len_m, 2);
    let total_floor_area_r = round_n(total_floor_area_m2, 2);

    // Append AUDIT_3D_SUMMARY diagnostic onto `doc`
    if let Some(root) = doc.as_object_mut() {
        if !root.get("diagnostics").is_some_and(Value::is_array) {
            root.insert("diagnostics".into(), Value::Array(Vec::new()));
        }
        let diag_level = if fails > 0 {
            "error"
        } else if warns > 0 {
            "warn"
        } else {
            "info"
        };
        if let Some(diags) = root.get_mut("diagnostics").and_then(Value::as_array_mut) {
            diags.push(json!({
                "filter": "bimmux-audit",
                "level": diag_level,
                "code": "AUDIT_3D_SUMMARY",
                "message": format!(
                    "3D audit [{}] ({} elements): {} fail, {} warn {}",
                    profile, elements.len(), fails, warns, by_code_val
                ),
                "metrics": {
                    "profile": profile,
                    "fail": fails,
                    "warn": warns,
                    "total_wall_length_m": total_wall_len_r,
                    "total_floor_area_m2": total_floor_area_r,
                }
            }));
        }
    }

    Ok(json!({
        "ok": fails == 0,
        "profile": profile,
        "summary": {
            "profile": profile,
            "elements_checked": elements.len(),
            "fail": fails,
            "warn": warns,
            "by_code": by_code_val,
            "total_wall_length_m": total_wall_len_r,
            "total_floor_area_m2": total_floor_area_r,
            "scene_bbox_m": scene_bbox_m,
            "level_count": unique_lvl_zs.len(),
        },
        "diff": diff_summary,
        "elevation_anomalies": elev_anomalies_json,
        "defects": defects,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audit_standard_and_bim_ready_detect_defects_and_pass_clean_box() {
        let mut clean = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [
                { "sync_key": "level/L01", "kind": "level", "name": "L01", "elevation": 0 },
                { "sync_key": "level/L02", "kind": "level", "name": "L02", "elevation": 3600 },
                {
                    "sync_key": "wall/south", "kind": "wall", "level": "L01", "top_level": "L02",
                    "type_name": "Generic - 200mm",
                    "curve": { "type": "line", "start": [0, 0, 0], "end": [12000, 0, 0] }
                },
                {
                    "sync_key": "arch/L1/furn/outdoor_bench_01", "kind": "family_instance",
                    "family_name": "Outdoor_Bench", "type_name": "Wood_1800", "level": "L01",
                    "location": [2000, -1500, 0]
                }
            ]
        });
        let rep = audit_scene(&mut clean, None, "bim-ready").unwrap();
        assert_eq!(rep["ok"], true);
        assert_eq!(rep["summary"]["fail"], 0);
        assert_eq!(rep["summary"]["warn"], 0);

        // Bowtie self-intersecting opening + large coordinate + broken host
        let mut bad = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [
                { "sync_key": "level/L01", "kind": "level", "name": "L01", "elevation": 0 },
                {
                    "sync_key": "550e8400-e29b-41d4-a716-446655440000",
                    "kind": "family_instance", "family_name": "Door", "type_name": "900",
                    "level": "L99", "host_sync_key": "wall/missing",
                    "location": [600000, 0, 0]
                }
            ]
        });
        let rep_bad = audit_scene(&mut bad, None, "bim-ready").unwrap();
        assert_eq!(rep_bad["ok"], false);
        let codes: Vec<&str> = rep_bad["defects"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|d| d["code"].as_str())
            .collect();
        assert!(codes.contains(&"LARGE_COORDINATES"));
        assert!(codes.contains(&"NON_DETERMINISTIC_KEY"));
        assert!(codes.contains(&"MISSING_LEVEL_DECLARATION"));
        assert!(codes.contains(&"UNHOSTED_INSERT"));
    }

    #[test]
    fn arc111_column_top_offset_applies_to_audit_column_top_and_bbox() {
        // Column from Level 1 (0) to Level 2 (4000) with top_offset=-600 -> top is 3400mm.
        // Beam spanning between two such columns at Z=3400mm must be supported (no FLOATING_ELEMENT).
        let mut ir = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
                { "sync_key": "lvl/2", "kind": "level", "name": "Level 2", "elevation": 4000.0 },
                {
                    "sync_key": "col/a",
                    "kind": "column",
                    "level": "Level 1",
                    "top_level": "Level 2",
                    "top_offset": -600.0,
                    "base_point": [0.0, 0.0, 0.0]
                },
                {
                    "sync_key": "col/b",
                    "kind": "column",
                    "level": "Level 1",
                    "top_level": "Level 2",
                    "top_offset": -600.0,
                    "base_point": [5000.0, 0.0, 0.0]
                },
                {
                    "sync_key": "beam/1",
                    "kind": "beam",
                    "level": "Level 2",
                    "curve": { "type": "line", "start": [0.0, 0.0, 3400.0], "end": [5000.0, 0.0, 3400.0] }
                }
            ]
        });

        let rep = audit_scene(&mut ir, None, "standard").unwrap();
        let floating: Vec<&Value> = rep["defects"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| d["code"] == "FLOATING_ELEMENT")
            .collect();
        assert!(
            floating.is_empty(),
            "expected beam at Z=3400 to be supported by columns with top_offset=-600, got {:?}",
            floating
        );

        // Also check element_bbox_m reflects column top_offset (-600mm -> Z_max = 3.4m)
        let levels_z = levels_map_m(ir["elements"].as_array().unwrap(), 0.001);
        let (_, mx) = element_bbox_m(&ir["elements"][2], &levels_z, 0.001, "mm").unwrap();
        assert!(
            (mx[2] - 3.4).abs() < 1e-4,
            "expected column bbox max_z=3.4m, got {}",
            mx[2]
        );
    }

    #[test]
    fn arc112_z_gap_to_slab_measures_to_slab_underside() {
        let slab_boundary = json!([
            { "type": "line", "start": [0, 0, 3000], "end": [6000, 0, 3000] },
            { "type": "line", "start": [6000, 0, 3000], "end": [6000, 6000, 3000] },
            { "type": "line", "start": [6000, 6000, 3000], "end": [0, 6000, 3000] },
            { "type": "line", "start": [0, 6000, 3000], "end": [0, 0, 3000] }
        ]);

        // 1. False-positive check: wall top abuts underside of 200mm slab (via thickness_mm)
        //    AND a second wall abuts underside of 220mm slab (via system_types) -> ZERO Z_GAP_TO_SLAB, ZERO CLASH_3D.
        let mut clean = json!({
            "schema_version": "0.3",
            "units": "mm",
            "system_types": [
                {
                    "kind": "floor",
                    "name": "Slab_220",
                    "layers": [{ "function": "structure", "material": "Concrete", "thickness_mm": 220.0 }]
                }
            ],
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 0.0 },
                { "sync_key": "lvl/2", "kind": "level", "name": "L2", "elevation": 3000.0 },
                {
                    "sync_key": "floor/200",
                    "kind": "floor",
                    "level": "L2",
                    "thickness_mm": 200.0,
                    "boundary": slab_boundary
                },
                {
                    "sync_key": "wall/flush_underside",
                    "kind": "wall",
                    "level": "L1",
                    "top_level": "L2",
                    "top_offset": -200.0,
                    "curve": { "type": "line", "start": [1000, 1000, 0], "end": [4000, 1000, 0] }
                },
                {
                    "sync_key": "wall/flush_top",
                    "kind": "wall",
                    "level": "L1",
                    "top_level": "L2",
                    "top_offset": 0.0,
                    "curve": { "type": "line", "start": [1000, 3000, 0], "end": [4000, 3000, 0] }
                },
                {
                    "sync_key": "floor/220",
                    "kind": "floor",
                    "level": "L2",
                    "type_name": "Slab_220",
                    "boundary": [
                        { "type": "line", "start": [10000, 0, 3000], "end": [16000, 0, 3000] },
                        { "type": "line", "start": [16000, 0, 3000], "end": [16000, 6000, 3000] },
                        { "type": "line", "start": [16000, 6000, 3000], "end": [10000, 6000, 3000] },
                        { "type": "line", "start": [10000, 6000, 3000], "end": [10000, 0, 3000] }
                    ]
                },
                {
                    "sync_key": "wall/flush_sys_type",
                    "kind": "wall",
                    "level": "L1",
                    "top_level": "L2",
                    "top_offset": -220.0,
                    "curve": { "type": "line", "start": [11000, 1000, 0], "end": [14000, 1000, 0] }
                }
            ]
        });
        let rep_clean = audit_scene(&mut clean, None, "standard").unwrap();
        let bad_clean: Vec<&Value> = rep_clean["defects"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| d["code"] == "Z_GAP_TO_SLAB" || d["code"] == "CLASH_3D")
            .collect();
        assert!(
            bad_clean.is_empty(),
            "walls abutting slab underside/top must not trigger Z_GAP_TO_SLAB or CLASH_3D: {:?}",
            bad_clean
        );

        // 2. True-positive check: wall stops 300mm below underside of 200mm slab (Z=2500 vs underside 2800)
        //    and another wall protrudes 300mm above slab top (Z=3300 vs top 3000).
        let mut real_gap = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 0.0 },
                { "sync_key": "lvl/2", "kind": "level", "name": "L2", "elevation": 3000.0 },
                {
                    "sync_key": "floor/200",
                    "kind": "floor",
                    "level": "L2",
                    "thickness_mm": 200.0,
                    "boundary": slab_boundary
                },
                {
                    "sync_key": "wall/short",
                    "kind": "wall",
                    "level": "L1",
                    "top_level": "L2",
                    "top_offset": -500.0,
                    "curve": { "type": "line", "start": [1000, 1000, 0], "end": [4000, 1000, 0] }
                },
                {
                    "sync_key": "wall/protruding",
                    "kind": "wall",
                    "level": "L1",
                    "top_level": "L2",
                    "top_offset": 300.0,
                    "curve": { "type": "line", "start": [1000, 3000, 0], "end": [4000, 3000, 0] }
                }
            ]
        });
        let rep_gap = audit_scene(&mut real_gap, None, "standard").unwrap();
        let defs_arr = rep_gap["defects"].as_array().unwrap();
        let z_gap = defs_arr
            .iter()
            .find(|d| d["code"] == "Z_GAP_TO_SLAB" && d["sync_key"] == "wall/short")
            .expect("expected real Z_GAP_TO_SLAB on wall/short");
        assert!(
            (z_gap["metrics"]["z_gap_mm"].as_f64().unwrap() - 300.0).abs() < 1.0,
            "expected gap to slab underside = 300mm, got {:?}",
            z_gap
        );
        let clash = defs_arr
            .iter()
            .find(|d| d["code"] == "CLASH_3D" && d["sync_key"] == "wall/protruding")
            .expect("expected real CLASH_3D on wall/protruding");
        assert!(
            (clash["metrics"]["protrusion_mm"].as_f64().unwrap() - 300.0).abs() < 1.0,
            "expected protrusion above slab top = 300mm, got {:?}",
            clash
        );
    }

    #[test]
    fn arc112_duplicate_overlap_distinguishes_touching_layers_from_true_duplicates() {
        // 1. False-positive check: 140mm wall + 30mm finish layer with centerlines offset by 85mm
        //    (both via thickness_mm and via system_types) -> ZERO DUPLICATE_OVERLAP and ZERO WALL_CORNER_GAP.
        let mut touching = json!({
            "schema_version": "0.3",
            "units": "mm",
            "system_types": [
                {
                    "kind": "wall",
                    "name": "Core_140",
                    "layers": [{ "function": "structure", "material": "Concrete", "thickness_mm": 140.0 }]
                },
                {
                    "kind": "wall",
                    "name": "Finish_30",
                    "layers": [{ "function": "finish", "material": "Plaster", "thickness_mm": 30.0 }]
                }
            ],
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 0.0 },
                { "sync_key": "lvl/2", "kind": "level", "name": "L2", "elevation": 3000.0 },
                // Pair A: explicit thickness_mm
                {
                    "sync_key": "wall/core_a",
                    "kind": "wall",
                    "level": "L1",
                    "top_level": "L2",
                    "thickness_mm": 140.0,
                    "curve": { "type": "line", "start": [0, 0, 0], "end": [5000, 0, 0] }
                },
                {
                    "sync_key": "wall/finish_a",
                    "kind": "wall",
                    "level": "L1",
                    "top_level": "L2",
                    "thickness_mm": 30.0,
                    "curve": { "type": "line", "start": [0, 85, 0], "end": [5000, 85, 0] }
                },
                // Pair B: thickness from system_types (as BIMCraft IR v0.3 emits)
                {
                    "sync_key": "wall/core_b",
                    "kind": "wall",
                    "level": "L1",
                    "top_level": "L2",
                    "type_name": "Core_140",
                    "curve": { "type": "line", "start": [0, 4000, 0], "end": [5000, 4000, 0] }
                },
                {
                    "sync_key": "wall/finish_b",
                    "kind": "wall",
                    "level": "L1",
                    "top_level": "L2",
                    "type_name": "Finish_30",
                    "curve": { "type": "line", "start": [0, 4085, 0], "end": [5000, 4085, 0] }
                }
            ]
        });
        let rep_touch = audit_scene(&mut touching, None, "standard").unwrap();
        let bad_touch: Vec<&Value> = rep_touch["defects"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| d["code"] == "DUPLICATE_OVERLAP" || d["code"] == "WALL_CORNER_GAP")
            .collect();
        assert!(
            bad_touch.is_empty(),
            "touching parallel wall layers (140mm + 30mm at 85mm offset) must not trigger DUPLICATE_OVERLAP or WALL_CORNER_GAP: {:?}",
            bad_touch
        );

        // 2. True-positive check:
        //    - Two 200mm walls offset by 20mm (180mm interpenetration) -> DUPLICATE_OVERLAP
        //    - 140mm + 30mm walls offset by 60mm (25mm interpenetration) -> DUPLICATE_OVERLAP
        let mut real_dup = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 0.0 },
                { "sync_key": "lvl/2", "kind": "level", "name": "L2", "elevation": 3000.0 },
                {
                    "sync_key": "wall/dup_1",
                    "kind": "wall",
                    "level": "L1",
                    "top_level": "L2",
                    "thickness_mm": 200.0,
                    "curve": { "type": "line", "start": [0, 0, 0], "end": [5000, 0, 0] }
                },
                {
                    "sync_key": "wall/dup_2",
                    "kind": "wall",
                    "level": "L1",
                    "top_level": "L2",
                    "thickness_mm": 200.0,
                    "curve": { "type": "line", "start": [0, 20, 0], "end": [5000, 20, 0] }
                },
                {
                    "sync_key": "wall/pen_core",
                    "kind": "wall",
                    "level": "L1",
                    "top_level": "L2",
                    "thickness_mm": 140.0,
                    "curve": { "type": "line", "start": [0, 5000, 0], "end": [5000, 5000, 0] }
                },
                {
                    "sync_key": "wall/pen_finish",
                    "kind": "wall",
                    "level": "L1",
                    "top_level": "L2",
                    "thickness_mm": 30.0,
                    "curve": { "type": "line", "start": [0, 5060, 0], "end": [5000, 5060, 0] }
                }
            ]
        });
        let rep_dup = audit_scene(&mut real_dup, None, "standard").unwrap();
        let dups: Vec<&str> = rep_dup["defects"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| d["code"] == "DUPLICATE_OVERLAP")
            .filter_map(|d| d["sync_key"].as_str())
            .collect();
        assert!(
            dups.contains(&"wall/dup_2"),
            "expected DUPLICATE_OVERLAP for wall/dup_2, got {:?}",
            dups
        );
        assert!(
            dups.contains(&"wall/pen_finish"),
            "expected DUPLICATE_OVERLAP for interpenetrating wall/pen_finish, got {:?}",
            dups
        );
    }

    #[test]
    fn arc112_regression_overhead_slab_ignores_screed_ceiling_landing_parapet_and_exterior_cladding() {
        let rect_loop = |x0: f64, y0: f64, x1: f64, y1: f64, z: f64| {
            json!([
                { "type": "line", "start": [x0, y0, z], "end": [x1, y0, z] },
                { "type": "line", "start": [x1, y0, z], "end": [x1, y1, z] },
                { "type": "line", "start": [x1, y1, z], "end": [x0, y1, z] },
                { "type": "line", "start": [x0, y1, z], "end": [x0, y0, z] }
            ])
        };

        // Case 1: Floor screed ~510mm above wall base (wall -850..4700, screed top -340, overhead floor 4900 thick 200 -> underside 4700)
        // AND wall without overhead slab above screed -> ZERO CLASH_3D, ZERO Z_GAP_TO_SLAB.
        let mut screed_clean = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "sync_key": "lvl/0", "kind": "level", "name": "L0", "elevation": 0.0 },
                { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 4900.0 },
                {
                    "sync_key": "floor/screed",
                    "kind": "floor",
                    "level": "L0",
                    "offset": -340.0,
                    "thickness_mm": 80.0,
                    "boundary": rect_loop(0.0, 0.0, 12000.0, 6000.0, -340.0)
                },
                {
                    "sync_key": "floor/upper",
                    "kind": "floor",
                    "level": "L1",
                    "thickness_mm": 200.0,
                    "boundary": rect_loop(0.0, 0.0, 6000.0, 6000.0, 4900.0)
                },
                {
                    "sync_key": "wall/with_screed_and_slab",
                    "kind": "wall",
                    "level": "L0",
                    "base_offset": -850.0,
                    "top_level": "L1",
                    "top_offset": -200.0,
                    "curve": { "type": "line", "start": [1000.0, 2000.0, 0.0], "end": [4000.0, 2000.0, 0.0] }
                },
                {
                    "sync_key": "wall/with_screed_only",
                    "kind": "wall",
                    "level": "L0",
                    "base_offset": -850.0,
                    "top_level": "L1",
                    "top_offset": -200.0,
                    "curve": { "type": "line", "start": [7000.0, 2000.0, 0.0], "end": [10000.0, 2000.0, 0.0] }
                }
            ]
        });
        let rep1 = audit_scene(&mut screed_clean, None, "standard").unwrap();
        let bad1: Vec<&Value> = rep1["defects"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| d["code"] == "CLASH_3D" || d["code"] == "Z_GAP_TO_SLAB")
            .collect();
        assert!(bad1.is_empty(), "screed 500mm above wall base must not cause CLASH_3D: {:?}", bad1);

        // Case 2: Suspended ceiling 300mm below floor slab underside -> wall running up to floor underside is normal.
        let mut ceiling_case = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 0.0 },
                { "sync_key": "lvl/2", "kind": "level", "name": "L2", "elevation": 3200.0 },
                {
                    "sync_key": "ceiling/susp",
                    "kind": "ceiling",
                    "level": "L1",
                    "offset": 2700.0,
                    "thickness_mm": 50.0,
                    "boundary": rect_loop(0.0, 0.0, 6000.0, 6000.0, 2700.0)
                },
                {
                    "sync_key": "floor/slab",
                    "kind": "floor",
                    "level": "L2",
                    "thickness_mm": 200.0,
                    "boundary": rect_loop(0.0, 0.0, 6000.0, 6000.0, 3200.0)
                },
                {
                    "sync_key": "wall/to_slab_through_ceiling",
                    "kind": "wall",
                    "level": "L1",
                    "top_level": "L2",
                    "top_offset": -200.0,
                    "curve": { "type": "line", "start": [1000.0, 2000.0, 0.0], "end": [4000.0, 2000.0, 0.0] }
                }
            ]
        });
        let rep2 = audit_scene(&mut ceiling_case, None, "standard").unwrap();
        let bad2: Vec<&Value> = rep2["defects"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| d["code"] == "CLASH_3D" || d["code"] == "Z_GAP_TO_SLAB")
            .collect();
        assert!(bad2.is_empty(), "wall extending above suspended ceiling must not cause CLASH_3D: {:?}", bad2);

        // Case 3: Intermediate stair landing at Z=1650 next to stairwell wall 0..3000 (1350mm above landing, open above shaft).
        let mut landing_case = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 0.0 },
                { "sync_key": "lvl/2", "kind": "level", "name": "L2", "elevation": 3000.0 },
                {
                    "sync_key": "floor/landing",
                    "kind": "floor",
                    "level": "L1",
                    "offset": 1650.0,
                    "thickness_mm": 200.0,
                    "boundary": rect_loop(0.0, 0.0, 3000.0, 2000.0, 1650.0)
                },
                {
                    "sync_key": "wall/stairwell",
                    "kind": "wall",
                    "level": "L1",
                    "top_level": "L2",
                    "thickness_mm": 200.0,
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [3000.0, 0.0, 0.0] }
                }
            ]
        });
        let rep3 = audit_scene(&mut landing_case, None, "standard").unwrap();
        let bad3: Vec<&Value> = rep3["defects"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| d["code"] == "CLASH_3D" || d["code"] == "Z_GAP_TO_SLAB")
            .collect();
        assert!(bad3.is_empty(), "stairwell wall passing intermediate landing must not cause CLASH_3D: {:?}", bad3);

        // Case 4: Parapet wall extending above roof and roof build-up (modeled as roof and as top-most floor).
        let mut parapet_case = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 0.0 },
                { "sync_key": "lvl/roof", "kind": "level", "name": "Roof", "elevation": 3000.0 },
                {
                    "sync_key": "roof/main",
                    "kind": "roof",
                    "level": "Roof",
                    "thickness_mm": 250.0,
                    "boundary": rect_loop(0.0, 0.0, 6000.0, 6000.0, 3000.0)
                },
                {
                    "sync_key": "wall/parapet_on_roof",
                    "kind": "wall",
                    "level": "L1",
                    "height": 3900.0,
                    "thickness_mm": 250.0,
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [6000.0, 0.0, 0.0] }
                },
                {
                    "sync_key": "floor/roof_pie",
                    "kind": "floor",
                    "level": "Roof",
                    "offset": 350.0,
                    "thickness_mm": 350.0,
                    "boundary": rect_loop(10000.0, 0.0, 16000.0, 6000.0, 3350.0)
                },
                {
                    "sync_key": "wall/parapet_on_roof_pie",
                    "kind": "wall",
                    "level": "L1",
                    "height": 4000.0,
                    "thickness_mm": 250.0,
                    "curve": { "type": "line", "start": [10000.0, 0.0, 0.0], "end": [16000.0, 0.0, 0.0] }
                }
            ]
        });
        let rep4 = audit_scene(&mut parapet_case, None, "standard").unwrap();
        let bad4: Vec<&Value> = rep4["defects"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| d["code"] == "CLASH_3D" || d["code"] == "Z_GAP_TO_SLAB")
            .collect();
        assert!(bad4.is_empty(), "parapet above roof / roof build-up must not cause CLASH_3D: {:?}", bad4);

        // Case 5: Screed 500mm above wall base + REAL 300mm gap to overhead floor underside -> Z_GAP_TO_SLAB MUST fire!
        let mut screed_plus_real_gap = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "sync_key": "lvl/0", "kind": "level", "name": "L0", "elevation": 0.0 },
                { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 4900.0 },
                {
                    "sync_key": "floor/screed",
                    "kind": "floor",
                    "level": "L0",
                    "offset": -340.0,
                    "thickness_mm": 80.0,
                    "boundary": rect_loop(0.0, 0.0, 6000.0, 6000.0, -340.0)
                },
                {
                    "sync_key": "floor/upper",
                    "kind": "floor",
                    "level": "L1",
                    "thickness_mm": 200.0,
                    "boundary": rect_loop(0.0, 0.0, 6000.0, 6000.0, 4900.0)
                },
                {
                    "sync_key": "wall/short_above_screed",
                    "kind": "wall",
                    "level": "L0",
                    "base_offset": -850.0,
                    "top_level": "L1",
                    "top_offset": -500.0,
                    "curve": { "type": "line", "start": [1000.0, 2000.0, 0.0], "end": [4000.0, 2000.0, 0.0] }
                }
            ]
        });
        let rep5 = audit_scene(&mut screed_plus_real_gap, None, "standard").unwrap();
        let defs5 = rep5["defects"].as_array().unwrap();
        assert!(
            defs5.iter().all(|d| d["code"] != "CLASH_3D"),
            "screed must not trigger CLASH_3D when real gap exists: {:?}",
            defs5
        );
        let z_gap5 = defs5
            .iter()
            .find(|d| d["code"] == "Z_GAP_TO_SLAB" && d["sync_key"] == "wall/short_above_screed")
            .expect("expected real 300mm Z_GAP_TO_SLAB to floor/upper despite screed");
        assert!(
            (z_gap5["metrics"]["z_gap_mm"].as_f64().unwrap() - 300.0).abs() < 1.0,
            "expected 300mm gap, got {:?}",
            z_gap5
        );

        // Case 6 (Point 2): Exterior insulation/cladding outside slab perimeter along slab edge
        // must NOT trigger CLASH_3D or Z_GAP_TO_SLAB, while bearing wall on slab edge with 300mm gap STILL triggers Z_GAP_TO_SLAB.
        let mut facade_case = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 0.0 },
                { "sync_key": "lvl/2", "kind": "level", "name": "L2", "elevation": 3000.0 },
                { "sync_key": "lvl/3", "kind": "level", "name": "L3", "elevation": 6000.0 },
                {
                    "sync_key": "floor/l2",
                    "kind": "floor",
                    "level": "L2",
                    "thickness_mm": 200.0,
                    "boundary": rect_loop(0.0, 0.0, 6000.0, 6000.0, 3000.0)
                },
                {
                    "sync_key": "floor/l3",
                    "kind": "floor",
                    "level": "L3",
                    "thickness_mm": 200.0,
                    "boundary": rect_loop(0.0, 0.0, 6000.0, 6000.0, 6000.0)
                },
                // Exterior insulation 100mm outside slab edge (centerline Y=-150, inner face Y=-100) passing L2 slab by 400mm
                {
                    "sync_key": "wall/insulation_outside",
                    "kind": "wall",
                    "level": "L1",
                    "height": 3400.0,
                    "thickness_mm": 100.0,
                    "curve": { "type": "line", "start": [0.0, -150.0, 0.0], "end": [6000.0, -150.0, 0.0] }
                },
                // Exterior cladding 30mm right against slab edge (centerline Y=-15, inner face Y=0) stopping at Z=2500
                {
                    "sync_key": "wall/cladding_touching_edge",
                    "kind": "wall",
                    "level": "L1",
                    "height": 2500.0,
                    "thickness_mm": 30.0,
                    "curve": { "type": "line", "start": [0.0, 6015.0, 0.0], "end": [6000.0, 6015.0, 0.0] }
                },
                // Bearing wall on slab perimeter (centerline X=0, thickness 200mm -> overlaps slab by 100mm) stopping 300mm short
                {
                    "sync_key": "wall/bearing_edge_short",
                    "kind": "wall",
                    "level": "L1",
                    "top_level": "L2",
                    "top_offset": -500.0,
                    "thickness_mm": 200.0,
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [0.0, 6000.0, 0.0] }
                }
            ]
        });
        let rep6 = audit_scene(&mut facade_case, None, "standard").unwrap();
        let defs6 = rep6["defects"].as_array().unwrap();
        let bad_facade: Vec<&Value> = defs6
            .iter()
            .filter(|d| {
                (d["sync_key"] == "wall/insulation_outside"
                    || d["sync_key"] == "wall/cladding_touching_edge")
                    && (d["code"] == "CLASH_3D" || d["code"] == "Z_GAP_TO_SLAB")
            })
            .collect();
        assert!(
            bad_facade.is_empty(),
            "exterior insulation/cladding outside slab edge must not trigger CLASH_3D or Z_GAP_TO_SLAB: {:?}",
            bad_facade
        );
        let bearing_gap = defs6
            .iter()
            .find(|d| d["code"] == "Z_GAP_TO_SLAB" && d["sync_key"] == "wall/bearing_edge_short")
            .expect("bearing wall on slab perimeter stopping 300mm short must still trigger Z_GAP_TO_SLAB");
        assert!((bearing_gap["metrics"]["z_gap_mm"].as_f64().unwrap() - 300.0).abs() < 1.0);

        // Case 7: True-positive check — interior wall piercing a roof by 300mm MUST still trigger CLASH_3D.
        let mut interior_pierce_roof = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 0.0 },
                { "sync_key": "lvl/roof", "kind": "level", "name": "Roof", "elevation": 3000.0 },
                {
                    "sync_key": "roof/main",
                    "kind": "roof",
                    "level": "Roof",
                    "thickness_mm": 250.0,
                    "boundary": rect_loop(0.0, 0.0, 6000.0, 6000.0, 3000.0)
                },
                {
                    "sync_key": "wall/interior_pierce",
                    "kind": "wall",
                    "level": "L1",
                    "height": 3550.0,
                    "thickness_mm": 200.0,
                    "curve": { "type": "line", "start": [1500.0, 3000.0, 0.0], "end": [4500.0, 3000.0, 0.0] }
                }
            ]
        });
        let rep7 = audit_scene(&mut interior_pierce_roof, None, "standard").unwrap();
        let clash7 = rep7["defects"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["code"] == "CLASH_3D" && d["sync_key"] == "wall/interior_pierce")
            .expect("interior wall piercing roof top by 300mm must still trigger CLASH_3D");
        assert!((clash7["metrics"]["protrusion_mm"].as_f64().unwrap() - 300.0).abs() < 1.0);
    }

    #[test]
    fn arc114_audit_uses_shared_thin_wall_and_slab_thickness_resolver() {
        let mut doc = json!({
            "schema_version": "0.3",
            "units": "mm",
            "system_types": [
                {
                    "id": "wall_glass_20",
                    "kind": "wall",
                    "name": "Glass 20",
                    "layers": [
                        { "function": "structure", "thickness_mm": 20.0 }
                    ]
                }
            ],
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 0.0 },
                { "sync_key": "lvl/2", "kind": "level", "name": "L2", "elevation": 3000.0 },
                {
                    "sync_key": "wall/glass_a",
                    "kind": "wall",
                    "level": "L1",
                    "top_level": "L2",
                    "type_name": "Glass 20",
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [4000.0, 0.0, 0.0] }
                },
                {
                    "sync_key": "wall/glass_b",
                    "kind": "wall",
                    "level": "L1",
                    "top_level": "L2",
                    "type_name": "Glass 20",
                    "curve": { "type": "line", "start": [0.0, 25.0, 0.0], "end": [4000.0, 25.0, 0.0] }
                }
            ]
        });
        let rep = audit_scene(&mut doc, None, "standard").unwrap();
        let dup_defects: Vec<&Value> = rep["defects"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| d["code"] == "DUPLICATE_OVERLAP")
            .collect();
        assert!(
            dup_defects.is_empty(),
            "two 20mm system_types walls spaced 25mm apart must not overlap in audit: {:?}",
            dup_defects
        );
    }

    #[test]
    fn arc157_spatial_audit_detects_unenclosed_room_area_overlap_and_floating_room() {
        let rect_loop = |x0: f64, y0: f64, x1: f64, y1: f64, z: f64| -> Value {
            json!([
                { "type": "line", "start": [x0, y0, z], "end": [x1, y0, z] },
                { "type": "line", "start": [x1, y0, z], "end": [x1, y1, z] },
                { "type": "line", "start": [x1, y1, z], "end": [x0, y1, z] },
                { "type": "line", "start": [x0, y1, z], "end": [x0, y0, z] }
            ])
        };
        let mut doc = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 0.0 },
                {
                    "sync_key": "floor/l1",
                    "kind": "floor",
                    "level": "L1",
                    "thickness_mm": 200.0,
                    "boundary": rect_loop(0.0, 0.0, 10000.0, 10000.0, 0.0),
                    "openings": [rect_loop(4000.0, 4000.0, 6000.0, 6000.0, 0.0)]
                },
                // Valid enclosed room on the floor
                {
                    "sync_key": "room/ok",
                    "kind": "room",
                    "name": "Office",
                    "level": "L1",
                    "location": [2000.0, 2000.0, 0.0],
                    "boundary": rect_loop(0.0, 0.0, 4000.0, 4000.0, 0.0)
                },
                // Unenclosed room (no boundary, zero area) -> ROOM_UNENCLOSED
                {
                    "sync_key": "room/open",
                    "kind": "room",
                    "name": "Lobby",
                    "level": "L1",
                    "location": [2000.0, 8000.0, 0.0],
                    "area_m2": 0.0
                },
                // Room placed inside floor shaft opening -> ROOM_NO_FLOOR_BELOW
                {
                    "sync_key": "room/in_shaft",
                    "kind": "room",
                    "name": "Shaft Room",
                    "level": "L1",
                    "location": [5000.0, 5000.0, 0.0],
                    "area_m2": 4.0
                },
                // Two overlapping areas in same scheme "Gross" -> AREA_SCHEME_OVERLAP (2m x 4m = 8 m2)
                {
                    "sync_key": "area/gross_a",
                    "kind": "area",
                    "level": "L1",
                    "area_scheme": "Gross",
                    "boundary": rect_loop(0.0, 0.0, 6000.0, 4000.0, 0.0)
                },
                {
                    "sync_key": "area/gross_b",
                    "kind": "area",
                    "level": "L1",
                    "area_scheme": "Gross",
                    "boundary": rect_loop(4000.0, 0.0, 10000.0, 4000.0, 0.0)
                },
                // Adjacent non-overlapping area touching gross_b along Y=4000 -> must NOT warn
                {
                    "sync_key": "area/gross_adj",
                    "kind": "area",
                    "level": "L1",
                    "area_scheme": "Gross",
                    "boundary": rect_loop(4000.0, 4000.0, 10000.0, 10000.0, 0.0)
                },
                // Same footprint in a DIFFERENT scheme "Net" -> must NOT warn
                {
                    "sync_key": "area/net_a",
                    "kind": "area",
                    "level": "L1",
                    "area_scheme": "Net",
                    "boundary": rect_loop(0.0, 0.0, 6000.0, 4000.0, 0.0)
                },
                // Zone with courtyard opening + inner zone strictly inside that opening -> must NOT warn
                {
                    "sync_key": "area/ring_outer",
                    "kind": "area",
                    "level": "L1",
                    "area_scheme": "Courtyard",
                    "boundary": rect_loop(0.0, 0.0, 10000.0, 10000.0, 0.0),
                    "openings": [rect_loop(3000.0, 3000.0, 7000.0, 7000.0, 0.0)]
                },
                {
                    "sync_key": "area/ring_inner",
                    "kind": "area",
                    "level": "L1",
                    "area_scheme": "Courtyard",
                    "boundary": rect_loop(3000.0, 3000.0, 7000.0, 7000.0, 0.0)
                }
            ]
        });

        let rep = audit_scene(&mut doc, None, "standard").unwrap();
        let defs = rep["defects"].as_array().unwrap();

        let unenclosed: Vec<&Value> = defs
            .iter()
            .filter(|d| d["code"] == "ROOM_UNENCLOSED")
            .collect();
        assert_eq!(unenclosed.len(), 1, "expected 1 ROOM_UNENCLOSED: {:?}", defs);
        assert_eq!(unenclosed[0]["sync_key"], "room/open");

        let no_floor: Vec<&Value> = defs
            .iter()
            .filter(|d| d["code"] == "ROOM_NO_FLOOR_BELOW")
            .collect();
        assert_eq!(no_floor.len(), 1, "expected 1 ROOM_NO_FLOOR_BELOW: {:?}", defs);
        assert_eq!(no_floor[0]["sync_key"], "room/in_shaft");

        let overlaps: Vec<&Value> = defs
            .iter()
            .filter(|d| d["code"] == "AREA_SCHEME_OVERLAP")
            .collect();
        assert_eq!(overlaps.len(), 1, "expected 1 AREA_SCHEME_OVERLAP: {:?}", defs);
        assert_eq!(overlaps[0]["sync_key"], "area/gross_b");
        assert_eq!(overlaps[0]["metrics"]["other_sync_key"], "area/gross_a");
        let ov_m2 = overlaps[0]["metrics"]["overlap_area_m2"].as_f64().unwrap();
        assert!((ov_m2 - 8.0).abs() < 0.05, "expected 8.0 m2 overlap, got {}", ov_m2);
    }

    #[test]
    fn arc192_audit_scene_groups_shifted_windows_and_respects_level_tolerance_mm() {
        let mut doc = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 0.0 },
                { "sync_key": "lvl/2", "kind": "level", "name": "L2", "elevation": 3000.0 },
                { "sync_key": "lvl/3", "kind": "level", "name": "Roof", "elevation": 6000.0 },
                {
                    "sync_key": "wall/l1", "kind": "wall", "level": "L1", "top_level": "L2",
                    "thickness_mm": 200.0,
                    "curve": { "type": "line", "start": [0, 0, 0], "end": [10000, 0, 0] }
                },
                {
                    "sync_key": "wall/l2", "kind": "wall", "level": "L2", "top_level": "Roof",
                    "thickness_mm": 200.0,
                    "curve": { "type": "line", "start": [0, 0, 3000], "end": [10000, 0, 3000] }
                },
                {
                    "sync_key": "win/1", "kind": "window", "level": "L1", "host_sync_key": "wall/l1",
                    "location": [1000, 0, 12900], "width": 1000.0, "height": 1200.0
                },
                {
                    "sync_key": "win/2", "kind": "window", "level": "L1", "host_sync_key": "wall/l1",
                    "location": [2500, 0, 12900], "width": 1000.0, "height": 1200.0
                },
                {
                    "sync_key": "win/3", "kind": "window", "level": "L1", "host_sync_key": "wall/l1",
                    "location": [4000, 0, 12900], "width": 1000.0, "height": 1200.0
                },
                {
                    "sync_key": "win/4", "kind": "window", "level": "L1", "host_sync_key": "wall/l1",
                    "location": [5500, 0, 12900], "width": 1000.0, "height": 1200.0
                },
                {
                    "sync_key": "win/5", "kind": "window", "level": "L1", "host_sync_key": "wall/l1",
                    "location": [7000, 0, 12900], "width": 1000.0, "height": 1200.0
                }
            ]
        });

        let rep = audit_scene_with_config(
            &mut doc,
            None,
            "standard",
            &AuditConfig {
                level_tolerance_mm: 1000.0,
            },
        )
        .unwrap();
        assert_eq!(rep["ok"], false);
        let defs = rep["defects"].as_array().unwrap();

        let outside_lvl: Vec<&Value> = defs
            .iter()
            .filter(|d| d["code"] == "ELEMENT_OUTSIDE_LEVEL_BAND")
            .collect();
        assert_eq!(outside_lvl.len(), 1, "expected 1 collapsed level finding: {:?}", defs);
        assert_eq!(outside_lvl[0]["count"], 5);
        assert!((outside_lvl[0]["delta_z_mm"].as_f64().unwrap() - 9900.0).abs() < 1.0);

        let above_bldg: Vec<&Value> = defs
            .iter()
            .filter(|d| d["code"] == "ELEMENT_ABOVE_BUILDING")
            .collect();
        assert_eq!(above_bldg.len(), 1, "expected 1 collapsed above-building finding: {:?}", defs);
        assert_eq!(above_bldg[0]["count"], 5);
        assert!((above_bldg[0]["delta_z_mm"].as_f64().unwrap() - 6900.0).abs() < 1.0);

        let outside_host: Vec<&Value> = defs
            .iter()
            .filter(|d| d["code"] == "INSERT_OUTSIDE_HOST_WALL")
            .collect();
        assert_eq!(outside_host.len(), 1, "expected 1 collapsed host-wall finding: {:?}", defs);
        assert_eq!(outside_host[0]["count"], 5);
        assert!((outside_host[0]["delta_z_mm"].as_f64().unwrap() - 9900.0).abs() < 1.0);

        // Relaxing tolerance beyond shift removes level/building anomalies while keeping host-wall check.
        let mut doc_relaxed = doc.clone();
        let rep_relaxed = audit_scene_with_config(
            &mut doc_relaxed,
            None,
            "standard",
            &AuditConfig {
                level_tolerance_mm: 15000.0,
            },
        )
        .unwrap();
        let defs_relaxed = rep_relaxed["defects"].as_array().unwrap();
        assert!(defs_relaxed.iter().all(|d| d["code"] != "ELEMENT_OUTSIDE_LEVEL_BAND"));
        assert!(defs_relaxed.iter().all(|d| d["code"] != "ELEMENT_ABOVE_BUILDING"));
        assert!(defs_relaxed.iter().any(|d| d["code"] == "INSERT_OUTSIDE_HOST_WALL"));
    }
}
