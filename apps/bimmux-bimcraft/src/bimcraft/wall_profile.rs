use super::helpers::read_point3_mm;
use serde_json::{json, Map, Value};

#[derive(Clone, Copy, Debug)]
pub(super) struct WallTypeGeom {
    pub(super) thickness_mm: f64,
    /// Core layer span `(c0, c1)` measured inward from the exterior face in mm
    /// (matches BIMCraft `walls::depth`: first `structure` layer start to last `structure` layer end,
    /// or `(0.0, thickness_mm)` when the wall type has no `structure` layer).
    pub(super) core_span: (f64, f64),
}

/// How far to the left of its BIMCraft location line the middle of a plain wall lies (ARC-129).
/// Matches BIMCraft `crates/core/src/walls.rs::{depth, faces, centre}`.
/// Returns `None` when the location line cannot be resolved (unknown location name, unknown wall
/// thickness for a non-centre location, or a slanted non-centre wall).
pub(super) fn plain_wall_middle_offset(el: &Value, geom: Option<WallTypeGeom>) -> Option<f64> {
    let loc = el
        .get("location")
        .and_then(Value::as_str)
        .unwrap_or("centre")
        .trim()
        .to_ascii_lowercase();
    if loc == "centre" || loc == "center" {
        return Some(0.0);
    }
    if el
        .get("slant")
        .and_then(Value::as_f64)
        .is_some_and(|s| s.is_finite() && s.abs() > 1e-4)
    {
        return None;
    }
    let g = geom.filter(|g| g.thickness_mm.is_finite() && g.thickness_mm > 0.0)?;
    let (c0, c1) = g.core_span;
    let ext = match loc.as_str() {
        "core-centre" | "core-center" => (c0 + c1) * 0.5,
        "exterior-finish" => 0.0,
        "interior-finish" => g.thickness_mm,
        "exterior-core" => c0,
        "interior-core" => c1,
        _ => return None,
    };
    Some(ext - g.thickness_mm * 0.5)
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Arc2d {
    pub(super) center: [f64; 2],
    pub(super) radius: f64,
    pub(super) start_ang: f64,
    pub(super) sweep: f64,
}

impl Arc2d {
    /// Build a circular arc from `start` to `end` turning `arc_deg` degrees counter-clockwise
    /// (BIMCraft convention: positive `arc_deg` bulges to the right of `start -> end`).
    pub(super) fn from_start_end_turn(start: [f64; 2], end: [f64; 2], arc_deg: f64) -> Option<Self> {
        if !arc_deg.is_finite() || arc_deg.abs() <= 1e-4 || arc_deg.abs() >= 359.999 {
            return None;
        }
        let dx = end[0] - start[0];
        let dy = end[1] - start[1];
        let chord = dx.hypot(dy);
        if chord < 1e-4 {
            return None;
        }
        let theta = arc_deg.to_radians();
        let half = theta * 0.5;
        let left = [-dy / chord, dx / chord];
        let d_left = if (half.abs() - std::f64::consts::FRAC_PI_2).abs() < 1e-9 {
            0.0
        } else {
            (chord * 0.5) / half.tan()
        };
        let center = [
            (start[0] + end[0]) * 0.5 + left[0] * d_left,
            (start[1] + end[1]) * 0.5 + left[1] * d_left,
        ];
        let radius = (start[0] - center[0]).hypot(start[1] - center[1]);
        if !radius.is_finite() || radius < 1e-3 {
            return None;
        }
        let start_ang = (start[1] - center[1]).atan2(start[0] - center[0]);
        Some(Self {
            center,
            radius,
            start_ang,
            sweep: theta,
        })
    }

    pub(super) fn arc_length(&self) -> f64 {
        self.radius * self.sweep.abs()
    }

    pub(super) fn point_at_t(&self, t: f64) -> [f64; 2] {
        let ang = self.start_ang + self.sweep * t;
        [
            self.center[0] + self.radius * ang.cos(),
            self.center[1] + self.radius * ang.sin(),
        ]
    }

    pub(super) fn mid(&self) -> [f64; 2] {
        self.point_at_t(0.5)
    }

    pub(super) fn point_and_tangent_at_offset(&self, offset: f64) -> ([f64; 2], [f64; 2]) {
        let len = self.arc_length().max(1e-6);
        let t = (offset / len).clamp(0.0, 1.0);
        let ang = self.start_ang + self.sweep * t;
        let pt = [
            self.center[0] + self.radius * ang.cos(),
            self.center[1] + self.radius * ang.sin(),
        ];
        let sign = self.sweep.signum();
        let tang = [-sign * ang.sin(), sign * ang.cos()];
        (pt, tang)
    }

    pub(super) fn tessellate_segments(&self, max_step_deg: f64) -> Vec<([f64; 2], [f64; 2])> {
        let n = ((self.sweep.abs().to_degrees() / max_step_deg.max(1.0)).ceil() as usize)
            .clamp(4, 36);
        let mut out = Vec::with_capacity(n);
        let mut prev = self.point_at_t(0.0);
        for k in 1..=n {
            let cur = self.point_at_t(k as f64 / n as f64);
            out.push((prev, cur));
            prev = cur;
        }
        out
    }
}

pub(super) fn wall_length(start: [f64; 2], end: [f64; 2], arc_deg: f64) -> f64 {
    Arc2d::from_start_end_turn(start, end, arc_deg)
        .map(|a| a.arc_length())
        .unwrap_or_else(|| (end[0] - start[0]).hypot(end[1] - start[1]))
}

/// The wall line moved `shift` mm to its left; an arc keeps its centre and turn.
pub(super) fn offset_wall_line(start: [f64; 2], end: [f64; 2], arc_deg: f64, shift: f64) -> ([f64; 2], [f64; 2]) {
    let moved = |p: [f64; 2], t: [f64; 2]| [p[0] - t[1] * shift, p[1] + t[0] * shift];
    if let Some(arc) = Arc2d::from_start_end_turn(start, end, arc_deg) {
        let (_, t0) = arc.point_and_tangent_at_offset(0.0);
        let (_, t1) = arc.point_and_tangent_at_offset(arc.arc_length());
        return (moved(start, t0), moved(end, t1));
    }
    let len = (end[0] - start[0]).hypot(end[1] - start[1]).max(1e-6);
    let t = [(end[0] - start[0]) / len, (end[1] - start[1]) / len];
    (moved(start, t), moved(end, t))
}

/// Result of converting a BIMCraft wall's `profile` (`Vec<Vec<[along, up] | curve>>` in mm)
/// into closed 3D Scene/BIM IR `wall.profile` (outer loop) + `wall.profile_openings` (inner loops).
pub(super) enum BimcWallProfileResult {
    None,
    Loops {
        outer: Vec<Value>,
        openings: Vec<Vec<Value>>,
    },
    Unsupported {
        reason: String,
        loop_count: Option<usize>,
    },
}

pub(super) fn clean_profile_coord(v: f64) -> f64 {
    if v.abs() < 1e-9 { 0.0 } else { v }
}

pub(super) fn polygon_signed_area_2d(pts: &[[f64; 2]]) -> f64 {
    if pts.len() < 3 {
        return 0.0;
    }
    let mut sum = 0.0;
    for i in 0..pts.len() {
        let a = pts[i];
        let b = pts[(i + 1) % pts.len()];
        sum += a[0] * b[1] - b[0] * a[1];
    }
    sum * 0.5
}

pub(super) fn cross_2d(o: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0])
}

pub(super) fn on_segment_2d(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> bool {
    let eps = 1e-6;
    p[0] >= a[0].min(b[0]) - eps
        && p[0] <= a[0].max(b[0]) + eps
        && p[1] >= a[1].min(b[1]) - eps
        && p[1] <= a[1].max(b[1]) + eps
}

pub(super) fn segments_intersect_2d(a: [f64; 2], b: [f64; 2], c: [f64; 2], d: [f64; 2]) -> bool {
    let eps = 1e-6;
    let d1 = cross_2d(a, b, c);
    let d2 = cross_2d(a, b, d);
    let d3 = cross_2d(c, d, a);
    let d4 = cross_2d(c, d, b);

    if ((d1 > eps && d2 < -eps) || (d1 < -eps && d2 > eps))
        && ((d3 > eps && d4 < -eps) || (d3 < -eps && d4 > eps))
    {
        return true;
    }
    let ab_len = (b[0] - a[0]).hypot(b[1] - a[1]).max(1e-9);
    let cd_len = (d[0] - c[0]).hypot(d[1] - c[1]).max(1e-9);
    if (d1 / ab_len).abs() <= eps && on_segment_2d(c, a, b) {
        return true;
    }
    if (d2 / ab_len).abs() <= eps && on_segment_2d(d, a, b) {
        return true;
    }
    if (d3 / cd_len).abs() <= eps && on_segment_2d(a, c, d) {
        return true;
    }
    if (d4 / cd_len).abs() <= eps && on_segment_2d(b, c, d) {
        return true;
    }
    false
}

pub(super) fn loop_self_intersects_2d(pts: &[[f64; 2]]) -> bool {
    let n = pts.len();
    if n < 4 {
        return false;
    }
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        for j in (i + 2)..n {
            if i == 0 && j == n - 1 {
                continue;
            }
            let c = pts[j];
            let d = pts[(j + 1) % n];
            if segments_intersect_2d(a, b, c, d) {
                return true;
            }
        }
    }
    false
}

fn parse_profile_pt2(v: Option<&Value>) -> Result<[f64; 2], String> {
    let Some(pair) = v.and_then(Value::as_array) else {
        return Err("invalid vertex in profile loop (expected [along, up] array)".to_string());
    };
    if pair.len() != 2 {
        return Err(format!(
            "invalid vertex with {} entries in profile loop (expected [along, up])",
            pair.len()
        ));
    }
    let (Some(along), Some(up)) = (
        pair[0].as_f64().filter(|n| n.is_finite()),
        pair[1].as_f64().filter(|n| n.is_finite()),
    ) else {
        return Err("non-finite or non-numeric coordinate in profile loop".to_string());
    };
    Ok([along, up])
}

/// Convert one 2D BIMCraft wall profile loop (either `[[along, up], ...]` vertices OR
/// `[{ "type": "line"|"arc"|"circle", ... }, ...]` curve segments) into closed 3D IR curves.
fn convert_bimc_profile_loop_2d(
    raw_loop: &[Value],
    loop_label: &str,
    to_pt3: &dyn Fn([f64; 2]) -> [f64; 3],
) -> Result<Vec<Value>, String> {
    if raw_loop.is_empty() {
        return Err(format!("{} is empty", loop_label));
    }
    let has_objects = raw_loop.iter().any(Value::is_object);
    if has_objects {
        if !raw_loop.iter().all(Value::is_object) {
            return Err(format!(
                "{} mixes curve objects and raw [along, up] vertices",
                loop_label
            ));
        }
        let mut curves: Vec<Value> = Vec::with_capacity(raw_loop.len());
        let mut seg_endpoints: Vec<([f64; 2], [f64; 2])> = Vec::with_capacity(raw_loop.len());
        let mut sample_pts: Vec<[f64; 2]> = Vec::new();
        let push_sample = |out: &mut Vec<[f64; 2]>, p: [f64; 2]| {
            if out
                .last()
                .is_some_and(|&prev| (prev[0] - p[0]).hypot(prev[1] - p[1]) < 1e-3)
            {
                return;
            }
            out.push(p);
        };

        for (idx, seg) in raw_loop.iter().enumerate() {
            let st = seg
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if st == "circle"
                || (seg.get("radius").is_some()
                    && (seg.get("center").is_some() || seg.get("centre").is_some()))
            {
                let c = parse_profile_pt2(seg.get("center").or_else(|| seg.get("centre")))?;
                let Some(r) = seg
                    .get("radius")
                    .or_else(|| seg.get("r"))
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite() && *v >= 1.0)
                else {
                    return Err(format!(
                        "{} circle segment {} has invalid radius",
                        loop_label, idx
                    ));
                };
                let p_r = [c[0] + r, c[1]];
                let p_t = [c[0], c[1] + r];
                let p_l = [c[0] - r, c[1]];
                let p_b = [c[0], c[1] - r];
                curves.push(json!({
                    "type": "arc",
                    "start": to_pt3(p_r),
                    "mid": to_pt3(p_t),
                    "end": to_pt3(p_l),
                }));
                curves.push(json!({
                    "type": "arc",
                    "start": to_pt3(p_l),
                    "mid": to_pt3(p_b),
                    "end": to_pt3(p_r),
                }));
                seg_endpoints.push((p_r, p_l));
                seg_endpoints.push((p_l, p_r));
                for k in 0..16 {
                    let ang = 2.0 * std::f64::consts::PI * (k as f64 / 16.0);
                    push_sample(&mut sample_pts, [c[0] + r * ang.cos(), c[1] + r * ang.sin()]);
                }
                continue;
            }
            if !matches!(st.as_str(), "line" | "arc" | "") {
                return Err(format!(
                    "unsupported segment type '{}' in {}",
                    st, loop_label
                ));
            }
            let p_a = parse_profile_pt2(seg.get("start"))?;
            let p_b = parse_profile_pt2(seg.get("end"))?;
            let seg_len = (p_b[0] - p_a[0]).hypot(p_b[1] - p_a[1]);
            if !seg_len.is_finite() || seg_len < 1.0 {
                return Err(format!(
                    "{} has segment shorter than 1.0 mm ({:.3} mm)",
                    loop_label, seg_len
                ));
            }
            let mid_opt = if seg.get("mid").is_some() {
                Some(parse_profile_pt2(seg.get("mid"))?)
            } else {
                let turn_deg = seg
                    .get("turn_deg")
                    .or_else(|| seg.get("turn"))
                    .or_else(|| seg.get("arc_deg"))
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite())
                    .or_else(|| {
                        seg.get("bulge")
                            .and_then(Value::as_f64)
                            .filter(|b| b.is_finite() && b.abs() > 1e-6)
                            .map(|b| (4.0 * b.atan()).to_degrees())
                    });
                match turn_deg {
                    Some(td) => Arc2d::from_start_end_turn(p_a, p_b, td).map(|arc| arc.mid()),
                    None => None,
                }
            };

            if st == "arc" || mid_opt.is_some() {
                let Some(p_m) = mid_opt else {
                    return Err(format!(
                        "unsupported arc segment in {} (missing mid or turn/bulge)",
                        loop_label
                    ));
                };
                let Some(arc) = bimmux_geom::fit_arc_2d(p_a, p_m, p_b) else {
                    return Err(format!(
                        "invalid or collinear arc segment {} in {}",
                        idx, loop_label
                    ));
                };
                let a3 = to_pt3(p_a);
                let m3 = to_pt3(p_m);
                let b3 = to_pt3(p_b);
                if !a3.iter().all(|v| v.is_finite())
                    || !m3.iter().all(|v| v.is_finite())
                    || !b3.iter().all(|v| v.is_finite())
                {
                    return Err(format!(
                        "non-finite 3D coordinate computed for {}",
                        loop_label
                    ));
                }
                curves.push(json!({
                    "type": "arc",
                    "start": a3,
                    "mid": m3,
                    "end": b3,
                }));
                seg_endpoints.push((p_a, p_b));
                let steps = ((arc.sweep.abs().to_degrees() / 15.0).ceil() as usize).clamp(4, 24);
                for k in 0..steps {
                    push_sample(&mut sample_pts, arc.point_at_t(k as f64 / steps as f64));
                }
            } else {
                let a3 = to_pt3(p_a);
                let b3 = to_pt3(p_b);
                if !a3.iter().all(|v| v.is_finite()) || !b3.iter().all(|v| v.is_finite()) {
                    return Err(format!(
                        "non-finite 3D coordinate computed for {}",
                        loop_label
                    ));
                }
                curves.push(json!({
                    "type": "line",
                    "start": a3,
                    "end": b3,
                }));
                seg_endpoints.push((p_a, p_b));
                push_sample(&mut sample_pts, p_a);
            }
        }

        if seg_endpoints.len() < 2 {
            return Err(format!(
                "degenerate {} with {} curve segment(s)",
                loop_label,
                seg_endpoints.len()
            ));
        }
        for i in 0..seg_endpoints.len() {
            let next = (i + 1) % seg_endpoints.len();
            let gap = (seg_endpoints[next].0[0] - seg_endpoints[i].1[0])
                .hypot(seg_endpoints[next].0[1] - seg_endpoints[i].1[1]);
            if gap > 2.0 {
                return Err(format!(
                    "{} is not closed (gap {:.2} mm between segments {} and {})",
                    loop_label, gap, i, next
                ));
            }
        }
        if let [first, .., last] = sample_pts[..] {
            if (first[0] - last[0]).hypot(first[1] - last[1]) < 1e-3 {
                sample_pts.pop();
            }
        }
        if sample_pts.len() < 3 || polygon_signed_area_2d(&sample_pts).abs() <= 1.0 {
            return Err(format!("degenerate {} encloses zero area", loop_label));
        }
        if loop_self_intersects_2d(&sample_pts) {
            return Err(format!("{} self-intersects", loop_label));
        }
        return Ok(curves);
    }

    let mut raw_pts: Vec<[f64; 2]> = Vec::with_capacity(raw_loop.len());
    for item in raw_loop {
        raw_pts.push(parse_profile_pt2(Some(item))?);
    }

    let mut clean: Vec<[f64; 2]> = Vec::with_capacity(raw_pts.len());
    for p in raw_pts {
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

    if clean.len() < 3 {
        return Err(format!(
            "degenerate {} with {} unique vertices (need at least 3)",
            loop_label,
            clean.len()
        ));
    }
    if polygon_signed_area_2d(&clean).abs() <= 1.0 {
        return Err(format!("degenerate {} encloses zero area", loop_label));
    }
    if loop_self_intersects_2d(&clean) {
        return Err(format!("{} self-intersects", loop_label));
    }

    let mut curves: Vec<Value> = Vec::with_capacity(clean.len());
    for i in 0..clean.len() {
        let p_a = clean[i];
        let p_b = clean[(i + 1) % clean.len()];
        let seg_len = (p_b[0] - p_a[0]).hypot(p_b[1] - p_a[1]);
        if !seg_len.is_finite() || seg_len < 1.0 {
            return Err(format!(
                "{} has segment shorter than 1.0 mm ({:.3} mm)",
                loop_label, seg_len
            ));
        }
        let a = to_pt3(p_a);
        let b = to_pt3(p_b);
        if !a.iter().all(|v| v.is_finite()) || !b.iter().all(|v| v.is_finite()) {
            return Err(format!(
                "non-finite 3D coordinate computed for {}",
                loop_label
            ));
        }
        curves.push(json!({
            "type": "line",
            "start": a,
            "end": b,
        }));
    }
    Ok(curves)
}

/// Convert a BIMCraft `Wall.profile` (`[outer_loop, inner_loop_1, ...]` in mm along the wall's
/// `start -> end` direction and up from `base_z = level_elev + base_offset`) into closed
/// 3D IR `wall.profile` + `wall.profile_openings` curve loops in the wall's vertical plane.
pub(super) fn convert_bimc_wall_profile(
    el: &Value,
    start: [f64; 2],
    end: [f64; 2],
    arc_deg: f64,
    base_z: f64,
    origin_shift: [f64; 3],
) -> BimcWallProfileResult {
    let Some(raw_profile) = el.get("profile").filter(|v| !v.is_null()) else {
        return BimcWallProfileResult::None;
    };
    let Some(loops) = raw_profile.as_array() else {
        return BimcWallProfileResult::Unsupported {
            reason: "profile is not an array of loops".to_string(),
            loop_count: None,
        };
    };
    if loops.is_empty() {
        return BimcWallProfileResult::None;
    }

    if Arc2d::from_start_end_turn(start, end, arc_deg).is_some() || arc_deg.abs() > 1e-4 {
        return BimcWallProfileResult::Unsupported {
            reason: "curved wall cannot carry a planar wall profile".to_string(),
            loop_count: Some(loops.len()),
        };
    }
    if el
        .get("slant")
        .and_then(Value::as_f64)
        .is_some_and(|s| s.is_finite() && s.abs() > 1e-6)
    {
        return BimcWallProfileResult::Unsupported {
            reason: "slanted wall cannot carry a vertical wall profile".to_string(),
            loop_count: Some(loops.len()),
        };
    }

    let dx = end[0] - start[0];
    let dy = end[1] - start[1];
    let wall_len = dx.hypot(dy);
    if !wall_len.is_finite() || wall_len < 1e-3 {
        return BimcWallProfileResult::Unsupported {
            reason: "wall has zero or degenerate length".to_string(),
            loop_count: Some(loops.len()),
        };
    }
    let ux = dx / wall_len;
    let uy = dy / wall_len;

    let to_pt3 = |p: [f64; 2]| -> [f64; 3] {
        [
            clean_profile_coord(start[0] + ux * p[0] - origin_shift[0]),
            clean_profile_coord(start[1] + uy * p[0] - origin_shift[1]),
            clean_profile_coord(base_z + p[1] - origin_shift[2]),
        ]
    };

    let Some(outer_raw) = loops.first().and_then(Value::as_array) else {
        return BimcWallProfileResult::Unsupported {
            reason: "outer profile loop is not an array of vertices or curves".to_string(),
            loop_count: Some(loops.len()),
        };
    };

    let outer = match convert_bimc_profile_loop_2d(outer_raw, "outer profile loop", &to_pt3) {
        Ok(c) => c,
        Err(reason) => {
            return BimcWallProfileResult::Unsupported {
                reason,
                loop_count: Some(loops.len()),
            };
        }
    };

    let mut openings: Vec<Vec<Value>> = Vec::with_capacity(loops.len().saturating_sub(1));
    for (idx, inner_val) in loops.iter().enumerate().skip(1) {
        let Some(inner_raw) = inner_val.as_array() else {
            return BimcWallProfileResult::Unsupported {
                reason: format!(
                    "inner profile opening loop {} is not an array of vertices or curves",
                    idx
                ),
                loop_count: Some(loops.len()),
            };
        };
        let label = format!("inner profile opening loop {}", idx);
        match convert_bimc_profile_loop_2d(inner_raw, &label, &to_pt3) {
            Ok(c) => openings.push(c),
            Err(reason) => {
                return BimcWallProfileResult::Unsupported {
                    reason,
                    loop_count: Some(loops.len()),
                };
            }
        }
    }

    BimcWallProfileResult::Loops { outer, openings }
}

/// Derive horizontal start/end points and height (mm) from a profile-only IR wall
/// when `curve` is omitted.
pub(super) fn derive_wall_span_from_profile(
    profile_val: Option<&Value>,
    unit_scale: f64,
) -> Option<([f64; 3], [f64; 3], f64)> {
    let segs = profile_val?.as_array()?;
    if segs.len() < 3 {
        return None;
    }
    let mut pts: Vec<[f64; 3]> = Vec::with_capacity(segs.len());
    for seg in segs {
        let p = read_point3_mm(seg.get("start"), unit_scale)?;
        if !p.iter().all(|v| v.is_finite()) {
            return None;
        }
        pts.push(p);
    }
    let mut best_a = pts[0];
    let mut best_b = pts[0];
    let mut best_d2 = 0.0f64;
    for i in 0..pts.len() {
        for j in (i + 1)..pts.len() {
            let dx = pts[j][0] - pts[i][0];
            let dy = pts[j][1] - pts[i][1];
            let d2 = dx * dx + dy * dy;
            if d2 > best_d2 {
                best_d2 = d2;
                best_a = pts[i];
                best_b = pts[j];
            }
        }
    }
    let d = best_d2.sqrt();
    if !d.is_finite() || d < 1.0 {
        return None;
    }
    let ux = (best_b[0] - best_a[0]) / d;
    let uy = (best_b[1] - best_a[1]) / d;
    let mut s_min = f64::INFINITY;
    let mut s_max = f64::NEG_INFINITY;
    let mut z_min = f64::INFINITY;
    let mut z_max = f64::NEG_INFINITY;
    for p in &pts {
        let s = (p[0] - best_a[0]) * ux + (p[1] - best_a[1]) * uy;
        s_min = s_min.min(s);
        s_max = s_max.max(s);
        z_min = z_min.min(p[2]);
        z_max = z_max.max(p[2]);
    }
    let start = [
        clean_profile_coord(best_a[0] + ux * s_min),
        clean_profile_coord(best_a[1] + uy * s_min),
        clean_profile_coord(z_min),
    ];
    let end = [
        clean_profile_coord(best_a[0] + ux * s_max),
        clean_profile_coord(best_a[1] + uy * s_max),
        clean_profile_coord(z_min),
    ];
    let height = (z_max - z_min).max(100.0);
    Some((start, end, height))
}

pub(super) struct IrWallProfileWriteCtx<'a> {
    pub(super) start: [f64; 3],
    pub(super) end: [f64; 3],
    pub(super) arc_deg: f64,
    pub(super) slant_deg: f64,
    pub(super) is_curtain: bool,
    pub(super) base_z: f64,
    pub(super) unit_scale: f64,
    pub(super) coord_xform: &'a crate::drawings::CoordXform,
    pub(super) rec: &'a Map<String, Value>,
}

/// Project a closed 3D IR `wall.profile` curve loop back into BIMCraft's 2D `[along, up]` mm
/// outer loop, validating all BIMCraft `Model::check` invariants so the written `.bimc` stays valid.
pub(super) fn convert_ir_wall_profile_to_bimc(
    raw_profile: &Value,
    ctx: &IrWallProfileWriteCtx<'_>,
) -> Result<Vec<[f64; 2]>, String> {
    if ctx.arc_deg.abs() > 1e-4 {
        return Err("curved wall cannot carry a profile in BIMCraft".to_string());
    }
    let rec_slant = ctx
        .rec
        .get("slant")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .unwrap_or(0.0);
    if ctx.slant_deg.abs() > 1e-6 || rec_slant.abs() > 1e-6 {
        return Err("slanted wall cannot carry a profile in BIMCraft".to_string());
    }
    if ctx.rec.get("panel_of").is_some_and(|v| !v.is_null()) {
        return Err("curtain panel wall cannot carry a profile in BIMCraft".to_string());
    }
    if !ctx.is_curtain
        && (ctx.rec.get("attach_top").is_some_and(|v| !v.is_null())
            || ctx.rec.get("attach_base").is_some_and(|v| !v.is_null()))
    {
        return Err("attached non-curtain wall cannot carry a profile in BIMCraft".to_string());
    }

    let dx = ctx.end[0] - ctx.start[0];
    let dy = ctx.end[1] - ctx.start[1];
    let wall_len = dx.hypot(dy);
    if !wall_len.is_finite() || wall_len < 1.0 {
        return Err("wall has zero or degenerate length".to_string());
    }
    let ux = dx / wall_len;
    let uy = dy / wall_len;
    let nx = -uy;
    let ny = ux;

    let Some(segs) = raw_profile.as_array() else {
        return Err("profile is not an array of curve segments".to_string());
    };
    if segs.is_empty() {
        return Err("profile curve loop is empty".to_string());
    }

    let mut pairs: Vec<([f64; 3], [f64; 3])> = Vec::with_capacity(segs.len());
    for (idx, seg) in segs.iter().enumerate() {
        let Some(obj) = seg.as_object() else {
            return Err(format!("profile segment {} is not a curve object", idx));
        };
        let seg_type = obj.get("type").and_then(Value::as_str).unwrap_or("");
        if !seg_type.eq_ignore_ascii_case("line") {
            return Err(format!(
                "unsupported curve segment type '{}' in wall profile (BIMCraft wall profiles only support line segments)",
                seg_type
            ));
        }
        let (Some(p0), Some(p1)) = (
            read_point3_mm(obj.get("start"), ctx.unit_scale),
            read_point3_mm(obj.get("end"), ctx.unit_scale),
        ) else {
            return Err(format!(
                "profile segment {} has invalid start or end coordinates",
                idx
            ));
        };
        if !p0.iter().all(|v| v.is_finite()) || !p1.iter().all(|v| v.is_finite()) {
            return Err(format!("profile segment {} has non-finite coordinates", idx));
        }
        pairs.push((p0, p1));
    }

    for i in 0..pairs.len() {
        let next = (i + 1) % pairs.len();
        let a = pairs[i].1;
        let b = pairs[next].0;
        let gap = ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2) + (b[2] - a[2]).powi(2)).sqrt();
        if gap > 5.0 {
            return Err(format!(
                "profile curve loop is not closed (gap {:.1} mm between segments {} and {})",
                gap, i, next
            ));
        }
    }

    let mut pts2: Vec<[f64; 2]> = Vec::with_capacity(pairs.len());
    for (idx, (p, _)) in pairs.iter().enumerate() {
        let rx = p[0] - ctx.start[0];
        let ry = p[1] - ctx.start[1];
        let perp = (rx * nx + ry * ny).abs();
        if perp > 5.0 {
            return Err(format!(
                "profile vertex {} lies {:.1} mm off the wall plane",
                idx, perp
            ));
        }
        let mut along = clean_profile_coord(rx * ux + ry * uy);
        if (along - wall_len).abs() < 1e-6 {
            along = wall_len;
        }
        let up = clean_profile_coord(p[2] - ctx.base_z);
        if let Some(&last) = pts2.last() {
            if (along - last[0]).hypot(up - last[1]) < 1e-3 {
                continue;
            }
        }
        pts2.push([along, up]);
    }
    if let [first, .., last] = pts2[..] {
        if (first[0] - last[0]).hypot(first[1] - last[1]) < 1e-3 {
            pts2.pop();
        }
    }

    if pts2.len() < 3 {
        return Err(format!(
            "degenerate profile loop with {} unique vertices (need at least 3)",
            pts2.len()
        ));
    }
    if polygon_signed_area_2d(&pts2).abs() <= 1.0 {
        return Err("degenerate profile loop encloses zero area".to_string());
    }
    if loop_self_intersects_2d(&pts2) {
        return Err("profile loop self-intersects".to_string());
    }

    let mut s_min = f64::INFINITY;
    let mut s_max = f64::NEG_INFINITY;
    let mut z_min = f64::INFINITY;
    for p in &pts2 {
        s_min = s_min.min(p[0]);
        s_max = s_max.max(p[0]);
        z_min = z_min.min(p[1]);
    }
    // BIMCraft `Model::check` enforces TOL = 1.0 mm on both horizontal extent [0, length] and base z = 0.
    if s_min.abs() > 1.0 || (s_max - wall_len).abs() > 1.0 {
        return Err(format!(
            "profile spans [{:.1}, {:.1}] mm along wall instead of [0, {:.1}] mm",
            s_min, s_max, wall_len
        ));
    }
    if z_min.abs() > 1.0 {
        return Err(format!(
            "profile lowest point is {:.1} mm above wall base (BIMCraft requires 0 mm)",
            z_min
        ));
    }

    Ok(pts2)
}

pub(super) struct ConvertedOpeningLoops {
    pub(super) loops: Vec<Vec<[f64; 2]>>,
    pub(super) had_curved: bool,
}

/// Project IR `wall.profile_openings` (each a closed 3D curve loop supporting `line`, `arc`,
/// and `nurbs`) back into BIMCraft 2D `[along, up]` mm inner loops `Wall.profile[1..]`.
pub(super) fn convert_ir_wall_profile_openings_to_bimc(
    raw_openings: &Value,
    ctx: &IrWallProfileWriteCtx<'_>,
) -> Result<ConvertedOpeningLoops, String> {
    let Some(loops) = raw_openings.as_array() else {
        return Err("profile_openings is not an array of curve loops".to_string());
    };
    if loops.is_empty() {
        return Ok(ConvertedOpeningLoops {
            loops: Vec::new(),
            had_curved: false,
        });
    }

    let dx = ctx.end[0] - ctx.start[0];
    let dy = ctx.end[1] - ctx.start[1];
    let wall_len = dx.hypot(dy);
    if !wall_len.is_finite() || wall_len < 1.0 {
        return Err("wall has zero or degenerate length".to_string());
    }
    let ux = dx / wall_len;
    let uy = dy / wall_len;
    let nx = -uy;
    let ny = ux;

    let mut out_loops: Vec<Vec<[f64; 2]>> = Vec::with_capacity(loops.len());
    let mut had_curved = false;

    for (loop_idx, loop_val) in loops.iter().enumerate() {
        let Some(segs) = loop_val.as_array() else {
            return Err(format!(
                "profile_openings[{}] is not an array of curve segments",
                loop_idx
            ));
        };
        if segs.is_empty() {
            return Err(format!("profile_openings[{}] is empty", loop_idx));
        }
        for seg in segs {
            let st = seg
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("");
            if !st.eq_ignore_ascii_case("line") {
                had_curved = true;
            }
        }
        let pts_3d = bimmux_geom::extract_curve_loop_3d(segs, ctx.unit_scale);
        if pts_3d.len() < 3 {
            return Err(format!(
                "profile_openings[{}] has fewer than 3 sampled vertices",
                loop_idx
            ));
        }

        let mut pts2: Vec<[f64; 2]> = Vec::with_capacity(pts_3d.len());
        for (v_idx, raw_p) in pts_3d.iter().enumerate() {
            let p = if ctx.coord_xform.is_identity() {
                *raw_p
            } else {
                ctx.coord_xform.untransform_p3(*raw_p)
            };
            if !p.iter().all(|v| v.is_finite()) {
                return Err(format!(
                    "profile_openings[{}] vertex {} has non-finite coordinates",
                    loop_idx, v_idx
                ));
            }
            let rx = p[0] - ctx.start[0];
            let ry = p[1] - ctx.start[1];
            let perp = (rx * nx + ry * ny).abs();
            if perp > 5.0 {
                return Err(format!(
                    "profile_openings[{}] vertex {} lies {:.1} mm off the wall plane",
                    loop_idx, v_idx, perp
                ));
            }
            let along = clean_profile_coord(rx * ux + ry * uy);
            let up = clean_profile_coord(p[2] - ctx.base_z);
            if along < -1.0 || along > wall_len + 1.0 {
                return Err(format!(
                    "profile_openings[{}] vertex {} lies outside wall span [0, {:.1}] mm (along={:.1})",
                    loop_idx, v_idx, wall_len, along
                ));
            }
            if let Some(&last) = pts2.last() {
                if (along - last[0]).hypot(up - last[1]) < 1e-3 {
                    continue;
                }
            }
            pts2.push([along, up]);
        }
        if let [first, .., last] = pts2[..] {
            if (first[0] - last[0]).hypot(first[1] - last[1]) < 1e-3 {
                pts2.pop();
            }
        }
        if pts2.len() < 3 || polygon_signed_area_2d(&pts2).abs() <= 1.0 {
            return Err(format!(
                "profile_openings[{}] is degenerate or encloses zero area",
                loop_idx
            ));
        }
        if loop_self_intersects_2d(&pts2) {
            return Err(format!("profile_openings[{}] self-intersects", loop_idx));
        }
        out_loops.push(pts2);
    }

    Ok(ConvertedOpeningLoops {
        loops: out_loops,
        had_curved,
    })
}

pub(super) fn base_profile_fits_wall_length(raw_profile: &Value, wall_len: f64) -> bool {
    let Some(outer) = raw_profile
        .as_array()
        .and_then(|loops| loops.first())
        .and_then(Value::as_array)
    else {
        return false;
    };
    let mut s_min = f64::INFINITY;
    let mut s_max = f64::NEG_INFINITY;
    for pt in outer {
        let Some(s) = pt
            .as_array()
            .and_then(|a| a.first())
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
        else {
            return false;
        };
        s_min = s_min.min(s);
        s_max = s_max.max(s);
    }
    s_min.is_finite() && s_max.is_finite() && s_min.abs() <= 1.0 && (s_max - wall_len).abs() <= 1.0
}

pub(super) fn base_profile_incompatibility_reason(
    base_prof: &Value,
    arc_deg: f64,
    slant_deg: f64,
    is_curtain: bool,
    bimc_len: f64,
    rec: &Map<String, Value>,
) -> Option<&'static str> {
    if arc_deg.abs() > 1e-4 || slant_deg.abs() > 1e-6 {
        Some("curved or slanted wall cannot retain --base profile")
    } else if rec.get("panel_of").is_some_and(|v| !v.is_null()) {
        Some("curtain panel wall cannot retain --base profile")
    } else if !is_curtain
        && (rec.get("attach_top").is_some_and(|v| !v.is_null())
            || rec.get("attach_base").is_some_and(|v| !v.is_null()))
    {
        Some("attached non-curtain wall cannot retain --base profile")
    } else if !base_profile_fits_wall_length(base_prof, bimc_len) {
        Some("wall length changed and no longer matches --base profile span")
    } else {
        None
    }
}
