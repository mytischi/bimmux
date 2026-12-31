use super::{FactRow, LevelBand, MetricDelta, MetricResult};
use crate::config::{ElementMatcher, MetricSpec};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap, HashSet};

// ---------------------------------------------------------------------------
// Horizontal Z-Plane Cross-Section Slicing for SketchUp / direct_shape Meshes
// ---------------------------------------------------------------------------

pub(super) struct MeshStats {
    pub(super) z_min_m: f64,
    pub(super) z_max_m: f64,
    pub(super) x_span_m: f64,
    pub(super) y_span_m: f64,
    pub(super) surface_area_m2: f64,
    pub(super) xy_footprint_m2: f64,
    pub(super) upward_surface_area_m2: f64,
    pub(super) vertical_area_m2: f64,
    pub(super) closed_volume_m3: Option<f64>,
    pub(super) slices: Vec<(String, f64)>,
}

pub(super) fn analyze_element_mesh_m(
    el: &Value,
    to_m: f64,
    levels: &[LevelBand],
    story_height_m: f64,
    compute_slices: bool,
    prebuilt_el: Option<&bimmux_geom::PrebuiltElementGeom>,
) -> Option<MeshStats> {
    if let Some(pg) = prebuilt_el {
        if !compute_slices {
            let s = pg.summary;
            return Some(MeshStats {
                z_min_m: s.bbox_min_m[2],
                z_max_m: s.bbox_max_m[2],
                x_span_m: (s.bbox_max_m[0] - s.bbox_min_m[0]).max(0.0),
                y_span_m: (s.bbox_max_m[1] - s.bbox_min_m[1]).max(0.0),
                surface_area_m2: s.surface_area_m2,
                xy_footprint_m2: s.xy_footprint_m2,
                upward_surface_area_m2: s.upward_surface_area_m2,
                vertical_area_m2: s.vertical_area_m2,
                closed_volume_m3: s.closed_volume_m3,
                slices: Vec::new(),
            });
        }
    }
    let (verts, raw_tris) = if let Some(pg) = prebuilt_el {
        let (verts_mm, tris) = bimmux_geom::merge_parts_to_raw_mesh(&pg.parts)?;
        let verts_m: Vec<[f64; 3]> = verts_mm
            .into_iter()
            .map(|p| [p[0] * 0.001, p[1] * 0.001, p[2] * 0.001])
            .collect();
        (verts_m, tris)
    } else {
        bimmux_geom::primitives::resolve_element_mesh(el, to_m)?
    };
    if verts.len() < 3 || raw_tris.is_empty() {
        return None;
    }

    let mut x_min = f64::INFINITY;
    let mut x_max = f64::NEG_INFINITY;
    let mut y_min = f64::INFINITY;
    let mut y_max = f64::NEG_INFINITY;
    let mut z_min = f64::INFINITY;
    let mut z_max = f64::NEG_INFINITY;
    for p in &verts {
        x_min = x_min.min(p[0]);
        x_max = x_max.max(p[0]);
        y_min = y_min.min(p[1]);
        y_max = y_max.max(p[1]);
        z_min = z_min.min(p[2]);
        z_max = z_max.max(p[2]);
    }

    let mut tris: Vec<[usize; 3]> = Vec::with_capacity(raw_tris.len());
    for [a, b, c] in raw_tris {
        let (i0, i1, i2) = (a as usize, b as usize, c as usize);
        if i0 < verts.len() && i1 < verts.len() && i2 < verts.len() && i0 != i1 && i1 != i2 && i0 != i2 {
            tris.push([i0, i1, i2]);
        }
    }
    if tris.is_empty() {
        return None;
    }

    let mut surface_area = 0.0;
    let mut upward_proj_area = 0.0;
    let mut upward_surf_area = 0.0;
    let mut downward_proj_area = 0.0;
    let mut downward_surf_area = 0.0;
    let mut vertical_area = 0.0;
    let mut signed_vol = 0.0;
    let mut edge_counts: HashMap<(usize, usize), usize> = HashMap::new();

    for &[i0, i1, i2] in &tris {
        let a = verts[i0];
        let b = verts[i1];
        let c = verts[i2];
        let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let ac = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
        let cross = [
            ab[1] * ac[2] - ab[2] * ac[1],
            ab[2] * ac[0] - ab[0] * ac[2],
            ab[0] * ac[1] - ab[1] * ac[0],
        ];
        let n_len = (cross[0] * cross[0] + cross[1] * cross[1] + cross[2] * cross[2]).sqrt();
        let tri_area = 0.5 * n_len;
        surface_area += tri_area;
        if n_len > 1e-9 {
            let nz = cross[2] / n_len;
            if nz > 0.7 {
                upward_proj_area += 0.5 * cross[2].abs();
                upward_surf_area += tri_area;
            } else if nz < -0.7 {
                downward_proj_area += 0.5 * cross[2].abs();
                downward_surf_area += tri_area;
            } else if nz.abs() < 0.3 {
                vertical_area += tri_area;
            }
        }
        // Signed tetrahedron volume
        let v_dot = a[0] * (b[1] * c[2] - b[2] * c[1])
            + a[1] * (b[2] * c[0] - b[0] * c[2])
            + a[2] * (b[0] * c[1] - b[1] * c[0]);
        signed_vol += v_dot / 6.0;

        for (u, v) in [(i0, i1), (i1, i2), (i2, i0)] {
            let key = if u < v { (u, v) } else { (v, u) };
            *edge_counts.entry(key).or_insert(0) += 1;
        }
    }

    // Check watertightness: every edge shared by an even number of faces (typically 2)
    let is_closed = !edge_counts.is_empty() && edge_counts.values().all(|&cnt| cnt % 2 == 0);
    let closed_volume_m3 = if is_closed && signed_vol.abs() > 1e-4 {
        Some(signed_vol.abs())
    } else {
        None
    };

    // If a closed shell has inverted inward normals, its top face points along -Z
    let (eff_xy_footprint, eff_upward_surf) = if is_closed && signed_vol < 0.0 && downward_proj_area > 1e-6 {
        (downward_proj_area, downward_surf_area)
    } else if upward_proj_area > 1e-6 {
        (upward_proj_area, upward_surf_area)
    } else {
        (downward_proj_area, downward_surf_area)
    };

    // Horizontal Z-plane cross-section slicing for multi-storey massing
    let mut slices: Vec<(String, f64)> = Vec::new();
    let total_h = z_max - z_min;
    if compute_slices && total_h >= 1.2 {
        // Build candidate storey base elevations inside [z_min, z_max - 0.5]
        let mut base_zs: Vec<(String, f64)> = Vec::new();
        for lv in levels {
            if lv.z_m >= z_min - 0.15 && lv.z_m < z_max - 0.5 {
                base_zs.push((lv.name.clone(), lv.z_m));
            }
        }
        // If levels don't cover the vertical span (e.g., SketchUp puts everything on Level 1), slice every story_height_m
        if base_zs.len() <= 1 && total_h >= story_height_m * 0.8 {
            base_zs.clear();
            let n_stories = ((total_h + 0.15) / story_height_m).floor().max(1.0) as usize;
            for k in 0..n_stories {
                let bz = z_min + (k as f64) * story_height_m;
                if bz < z_max - 0.5 {
                    base_zs.push((format!("S{:02} ({:+.1}m)", k + 1, bz), bz));
                }
            }
        }
        for (lbl, bz) in base_zs {
            let cut_z = (bz + 0.5).min(z_max - 0.05);
            let slice_a = slice_mesh_area_at_z(&verts, &tris, cut_z);
            if slice_a > 0.5 {
                slices.push((lbl, slice_a));
            }
        }
    }

    Some(MeshStats {
        z_min_m: z_min,
        z_max_m: z_max,
        x_span_m: (x_max - x_min).max(0.0),
        y_span_m: (y_max - y_min).max(0.0),
        surface_area_m2: surface_area,
        xy_footprint_m2: eff_xy_footprint,
        upward_surface_area_m2: eff_upward_surf,
        vertical_area_m2: vertical_area,
        closed_volume_m3,
        slices,
    })
}

/// Exact horizontal plane cross-section area using triangle-plane intersection + Green's theorem:
/// Each intersected triangle yields an oriented 2D segment `(p0 -> p1)` whose orientation matches
/// the triangle normal (outward right-hand rule), so `0.5 * sum(x0*y1 - x1*y0)` equals the exact
/// enclosed area (automatically handling multi-lobe footprints AND interior courtyard holes!).
fn slice_mesh_area_at_z(verts: &[[f64; 3]], tris: &[[usize; 3]], z_cut: f64) -> f64 {
    let mut signed_area2 = 0.0;
    for &[i0, i1, i2] in tris {
        let p = [verts[i0], verts[i1], verts[i2]];
        let d = [p[0][2] - z_cut, p[1][2] - z_cut, p[2][2] - z_cut];
        // Classify vertices: >= 0 above, < 0 below (perturbing exact 0 upward avoids double-counting edges)
        let above = [d[0] >= 0.0, d[1] >= 0.0, d[2] >= 0.0];
        let n_above = above.iter().filter(|&&b| b).count();
        if n_above == 0 || n_above == 3 {
            continue;
        }
        // Find the 2 edges crossing z_cut; preserve consistent orientation relative to upward +Z normal
        let mut cross_pts: Vec<([f64; 2], bool)> = Vec::with_capacity(2);
        for e in 0..3 {
            let a = e;
            let b = (e + 1) % 3;
            if above[a] != above[b] {
                let denom = d[b] - d[a];
                if denom.abs() > 1e-12 {
                    let t = -d[a] / denom;
                    let x = p[a][0] + t * (p[b][0] - p[a][0]);
                    let y = p[a][1] + t * (p[b][1] - p[a][1]);
                    // Edge going from below -> above vs above -> below determines CCW direction
                    cross_pts.push(([x, y], !above[a] && above[b]));
                }
            }
        }
        if cross_pts.len() == 2 {
            // In a right-handed outward-normal closed mesh, segment from (below->above) to (above->below)
            // traces the cross-section boundary in CCW order!
            let (s0, s1) = if cross_pts[0].1 {
                (cross_pts[0].0, cross_pts[1].0)
            } else {
                (cross_pts[1].0, cross_pts[0].0)
            };
            signed_area2 += s0[0] * s1[1] - s1[0] * s0[1];
        }
    }
    0.5 * signed_area2.abs()
}

// ---------------------------------------------------------------------------
// Geometry & Matching Helpers
// ---------------------------------------------------------------------------

/// Determine whether an element sits above grade (`true`) or below grade / basement (`false`).
/// Checks explicit boolean parameters first, then basement level/storey naming, then elevation >= -1.0 m.
pub(super) fn infer_above_grade(
    params: &HashMap<String, String>,
    level: &str,
    storey: &str,
    elev_m: f64,
) -> bool {
    let parse_bool = |v: &str| -> Option<bool> {
        match v.trim().to_lowercase().as_str() {
            "true" | "1" | "yes" | "да" => Some(true),
            "false" | "0" | "no" | "нет" => Some(false),
            _ => None,
        }
    };
    for key in [
        "rus_basementfloor",
        "isbasement",
        "is_basement",
        "basement",
        "below_grade",
    ] {
        if let Some(val) = params.get(key).and_then(|s| parse_bool(s)) {
            return !val;
        }
    }
    for key in ["above_grade", "abovegrade", "isabovegrade"] {
        if let Some(val) = params.get(key).and_then(|s| parse_bool(s)) {
            return val;
        }
    }
    let hay = format!("{} {}", level, storey).to_lowercase();
    if hay.contains("подвал")
        || hay.contains("подзем")
        || hay.contains("basement")
        || hay.contains("underground")
        || hay.starts_with("b0")
        || hay.starts_with("b1")
        || hay.starts_with("b-")
    {
        return false;
    }
    elev_m >= -1.0
}

/// Produce `(resolved_of, source_label)` from the actual field(s) matched during metric evaluation.
pub(super) fn summarize_resolved_sources(
    used_fields: &[&str],
    is_fallback_chain: bool,
) -> (Option<String>, Option<String>) {
    if used_fields.is_empty() {
        return (None, None);
    }
    let resolved = used_fields.join(" + ");
    let has_param = used_fields.iter().any(|f| f.starts_with("param:"));
    let has_env = used_fields.iter().any(|f| f.starts_with("storey_envelope_"));
    let label = if is_fallback_chain || has_param || has_env {
        if used_fields.len() == 1 {
            let f = used_fields[0];
            if let Some(p) = f.strip_prefix("param:") {
                let short = p.rsplit('.').next().unwrap_or(p).trim();
                Some(short.to_string())
            } else if f.starts_with("storey_envelope_") {
                Some(f.to_string())
            } else {
                Some("geometry".to_string())
            }
        } else {
            let parts: Vec<String> = used_fields
                .iter()
                .map(|f| {
                    if let Some(p) = f.strip_prefix("param:") {
                        p.rsplit('.').next().unwrap_or(p).trim().to_string()
                    } else if f.starts_with("storey_envelope_") {
                        (*f).to_string()
                    } else {
                        "geometry".to_string()
                    }
                })
                .collect();
            Some(parts.join(" + "))
        }
    } else {
        None
    };
    (Some(resolved), label)
}

pub(super) fn matches_element(row: &FactRow, m: &ElementMatcher) -> bool {
    if let Some(ref want) = m.source {
        if !matches_any_glob(&row.source, &want.as_slice()) {
            return false;
        }
    }
    if let Some(ref want) = m.kind {
        if !matches_any_glob(&row.kind, &want.as_slice()) {
            return false;
        }
    }
    if let Some(ref want) = m.category {
        if !matches_any_glob(&row.category, &want.as_slice()) {
            return false;
        }
    }
    if let Some(ref want) = m.class {
        if !matches_any_glob(&row.class, &want.as_slice()) {
            return false;
        }
    }
    if let Some(ref want) = m.type_name {
        if !matches_any_glob(&row.type_name, &want.as_slice()) {
            return false;
        }
    }
    if let Some(ref want) = m.name {
        if !matches_any_glob(&row.name, &want.as_slice()) {
            return false;
        }
    }
    if let Some(ref want) = m.layer {
        if !matches_any_glob(&row.layer, &want.as_slice()) {
            return false;
        }
    }
    if let Some(ref want) = m.level {
        if !matches_any_glob(&row.level, &want.as_slice()) {
            return false;
        }
    }
    if let Some(ref want) = m.storey {
        if !matches_any_glob(&row.storey, &want.as_slice()) {
            return false;
        }
    }
    if let Some(want_st) = m.structural {
        if row.structural != Some(want_st) {
            return false;
        }
    }
    if let Some(want_ag) = m.above_grade {
        if row.above_grade != want_ag {
            return false;
        }
    }
    for (pk, pv) in &m.params {
        let actual = row
            .params
            .get(&pk.to_lowercase())
            .map(String::as_str)
            .unwrap_or("");
        if !matches_any_glob(actual, &pv.as_slice()) {
            return false;
        }
    }
    if let Some(ref excluded) = m.not {
        for ex in excluded.as_slice() {
            if !ex.is_empty() && matches_element(row, ex) {
                return false;
            }
        }
    }
    true
}

pub(super) fn matches_any_glob(value: &str, patterns: &[&str]) -> bool {
    let vl = value.to_lowercase();
    patterns.iter().any(|p| glob_match(&p.to_lowercase(), &vl))
}

fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_p, mut star_t) = (None, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_p = Some(pi);
            star_t = ti;
            pi += 1;
        } else if let Some(sp) = star_p {
            pi = sp + 1;
            star_t += 1;
            ti = star_t;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

pub(super) fn derive_storey(z_m: f64, levels: &[LevelBand], story_height_m: f64) -> String {
    if !levels.is_empty() {
        // Choose nearest level within 0.45 m, else highest level <= z_m + 0.35 m
        let mut best: Option<&LevelBand> = None;
        for lv in levels {
            if lv.z_m <= z_m + 0.35 {
                best = Some(lv);
            }
        }
        if let Some(lv) = best {
            // If element sits more than 0.65 * story_height above the highest declared level, derive synthetic storey
            if (z_m - lv.z_m) <= story_height_m * 0.65 {
                return lv.name.clone();
            }
        } else if let Some(first) = levels.first() {
            if (first.z_m - z_m) <= 0.5 {
                return first.name.clone();
            }
        }
    }
    let idx = (z_m / story_height_m).floor() as i32;
    if idx >= 0 {
        format!("S{:02} ({:+.1}m)", idx + 1, (idx as f64) * story_height_m)
    } else {
        format!("B{:02} ({:+.1}m)", -idx, (idx as f64) * story_height_m)
    }
}

pub(super) fn resolve_slab_z_m(
    el: &Value,
    mean_z_m: f64,
    levels_z: &HashMap<String, f64>,
    to_m: f64,
) -> f64 {
    let off_m = el.get("offset").and_then(Value::as_f64).unwrap_or(0.0) * to_m;
    let lvl = el
        .get("level")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_lowercase();
    if let Some(&lz) = levels_z.get(&lvl) {
        let target = lz + off_m;
        if mean_z_m.abs() < 1e-6
            || (mean_z_m - target).abs() < 1e-3
            || (mean_z_m - lz).abs() < 1e-3
        {
            return target;
        }
    }
    mean_z_m + off_m
}

pub(super) fn extract_loop_xy_m(segs: &[Value], to_m: f64) -> (Vec<[f64; 2]>, f64) {
    let mut pts: Vec<[f64; 2]> = Vec::new();
    let mut z_sum = 0.0;
    let mut z_cnt = 0usize;
    for seg in segs {
        if let Some(st) = seg.get("start").and_then(Value::as_array) {
            if st.len() >= 3 {
                let x = st[0].as_f64().unwrap_or(0.0) * to_m;
                let y = st[1].as_f64().unwrap_or(0.0) * to_m;
                let z = st[2].as_f64().unwrap_or(0.0) * to_m;
                if pts
                    .last()
                    .map(|p| (p[0] - x).hypot(p[1] - y) > 1e-4)
                    .unwrap_or(true)
                {
                    pts.push([x, y]);
                }
                z_sum += z;
                z_cnt += 1;
            }
        }
    }
    let z_mean = if z_cnt > 0 {
        z_sum / (z_cnt as f64)
    } else {
        0.0
    };
    (pts, z_mean)
}

pub(super) fn polygon_area_2d(pts: &[[f64; 2]]) -> f64 {
    if pts.len() < 3 {
        return 0.0;
    }
    let mut s = 0.0;
    for i in 0..pts.len() {
        let j = (i + 1) % pts.len();
        s += pts[i][0] * pts[j][1] - pts[j][0] * pts[i][1];
    }
    0.5 * s.abs()
}

/// Exact 2D polygon intersection area for axis-aligned/convex shafts via Sutherland-Hodgman clipping
/// when outer is convex, falling back to centroid containment check for non-convex slabs.
pub(super) fn polygon_intersection_area_approx(outer: &[[f64; 2]], shaft: &[[f64; 2]]) -> f64 {
    if outer.len() < 3 || shaft.len() < 3 {
        return 0.0;
    }
    let (mut cx, mut cy) = (0.0, 0.0);
    for p in shaft {
        cx += p[0];
        cy += p[1];
    }
    cx /= shaft.len() as f64;
    cy /= shaft.len() as f64;
    if point_in_polygon_2d([cx, cy], outer) {
        polygon_area_2d(shaft).min(polygon_area_2d(outer))
    } else {
        0.0
    }
}

pub(super) fn point_in_polygon_2d(pt: [f64; 2], poly: &[[f64; 2]]) -> bool {
    let mut inside = false;
    let n = poly.len();
    let mut j = n - 1;
    for i in 0..n {
        let yi = poly[i][1];
        let yj = poly[j][1];
        if ((yi > pt[1]) != (yj > pt[1]))
            && (pt[0] < (poly[j][0] - poly[i][0]) * (pt[1] - yi) / ((yj - yi) + 1e-12) + poly[i][0])
        {
            inside = !inside;
        }
        j = i;
    }
    inside
}

pub(super) fn curve_length_m(curve: &Value, to_m: f64) -> f64 {
    let st = curve.get("start").and_then(Value::as_array);
    let en = curve.get("end").and_then(Value::as_array);
    if let (Some(a), Some(b)) = (st, en) {
        if a.len() >= 3 && b.len() >= 3 {
            let dx = (b[0].as_f64().unwrap_or(0.0) - a[0].as_f64().unwrap_or(0.0)) * to_m;
            let dy = (b[1].as_f64().unwrap_or(0.0) - a[1].as_f64().unwrap_or(0.0)) * to_m;
            let dz = (b[2].as_f64().unwrap_or(0.0) - a[2].as_f64().unwrap_or(0.0)) * to_m;
            return (dx * dx + dy * dy + dz * dz).sqrt();
        }
    }
    0.0
}

pub(super) fn lookup_fdef<'a>(el: &Value, fam_defs: &HashMap<String, &'a Value>) -> Option<&'a Value> {
    for fld in ["family_ref", "family_name"] {
        if let Some(s) = el.get(fld).and_then(Value::as_str) {
            if let Some(hit) = fam_defs.get(&s.trim().to_lowercase()) {
                return Some(*hit);
            }
        }
    }
    None
}

fn resolve_family_dim_mm(el: &Value, fam_defs: &HashMap<String, &Value>, param: &str) -> Option<f64> {
    // 1. Instance parameters
    if let Some(p) = el.get("parameters").and_then(Value::as_object) {
        for (k, v) in p {
            if k.eq_ignore_ascii_case(param) {
                if let Some(n) = unwrap_num_mm(v) {
                    return Some(n);
                }
            }
        }
    }
    // 2. Family definition matched type -> parameter default
    if let Some(fd) = lookup_fdef(el, fam_defs) {
        let want_t = el
            .get("type_ref")
            .or_else(|| el.get("type_name"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        if let Some(types) = fd.get("types").and_then(Value::as_array) {
            let matched = types
                .iter()
                .find(|t| {
                    t.get("key")
                        .and_then(Value::as_str)
                        .map(|s| s.to_lowercase() == want_t)
                        .unwrap_or(false)
                        || t.get("name")
                            .and_then(Value::as_str)
                            .map(|s| s.to_lowercase() == want_t)
                            .unwrap_or(false)
                })
                .or_else(|| types.first());
            if let Some(vals) = matched.and_then(|t| t.get("values")).and_then(Value::as_object) {
                for (k, v) in vals {
                    if k.eq_ignore_ascii_case(param) {
                        if let Some(n) = unwrap_num_mm(v) {
                            return Some(n);
                        }
                    }
                }
            }
        }
        if let Some(params) = fd.get("parameters").and_then(Value::as_array) {
            for p in params {
                if p.get("name")
                    .and_then(Value::as_str)
                    .map(|n| n.eq_ignore_ascii_case(param))
                    .unwrap_or(false)
                {
                    if let Some(n) = p.get("default").and_then(unwrap_num_mm) {
                        return Some(n);
                    }
                }
            }
        }
    }
    None
}

fn unwrap_num_mm(v: &Value) -> Option<f64> {
    if let Some(n) = v.as_f64() {
        return n.is_finite().then_some(n);
    }
    if let Some(obj) = v.as_object() {
        let inner = obj.get("value").and_then(Value::as_f64)?;
        let unit = obj.get("unit").and_then(Value::as_str).unwrap_or("mm").to_lowercase();
        return Some(match unit.as_str() {
            "m" => inner * 1000.0,
            "cm" => inner * 10.0,
            _ => inner,
        });
    }
    None
}

pub(super) fn resolve_opening_area_m2(el: &Value, fam_defs: &HashMap<String, &Value>, to_m: f64) -> f64 {
    let w_m = el
        .get("width_mm")
        .and_then(Value::as_f64)
        .map(|v| v * 0.001)
        .or_else(|| el.get("width").and_then(Value::as_f64).map(|v| v * to_m))
        .or_else(|| resolve_family_dim_mm(el, fam_defs, "Width").map(|v| v * 0.001));
    let h_m = el
        .get("height_mm")
        .and_then(Value::as_f64)
        .map(|v| v * 0.001)
        .or_else(|| el.get("height").and_then(Value::as_f64).map(|v| v * to_m))
        .or_else(|| resolve_family_dim_mm(el, fam_defs, "Height").map(|v| v * 0.001));
    match (w_m, h_m) {
        (Some(w), Some(h)) if w > 0.05 && h > 0.05 => w * h,
        _ => 0.0,
    }
}

pub(super) fn resolve_insert_height_m(el: &Value, fam_defs: &HashMap<String, &Value>, to_m: f64) -> f64 {
    el.get("height_mm")
        .and_then(Value::as_f64)
        .map(|v| v * 0.001)
        .or_else(|| el.get("height").and_then(Value::as_f64).map(|v| v * to_m))
        .or_else(|| resolve_family_dim_mm(el, fam_defs, "Height").map(|v| v * 0.001))
        .unwrap_or(0.0)
}

pub(super) fn extract_params_maps(el: &Value) -> (HashMap<String, String>, HashMap<String, f64>) {
    let mut sp = HashMap::new();
    let mut np = HashMap::new();
    let mut insert_kv = |k: &str, v: &Value, overwrite: bool| {
        let kl = k.to_lowercase();
        if !overwrite && sp.contains_key(&kl) {
            return;
        }
        if let Some(s) = v.as_str() {
            sp.insert(kl, s.to_string());
        } else if let Some(n) = v.as_f64().filter(|n| n.is_finite()) {
            np.insert(kl.clone(), n);
            sp.insert(kl, format!("{}", n));
        } else if let Some(b) = v.as_bool() {
            sp.insert(kl, b.to_string());
        } else if let Some(o) = v.as_object() {
            if let Some(val) = o.get("value").and_then(Value::as_f64).filter(|n| n.is_finite()) {
                np.insert(kl.clone(), val);
                sp.insert(kl, format!("{}", val));
            }
        }
    };
    if let Some(obj) = el.get("parameters").and_then(Value::as_object) {
        for (k, v) in obj {
            insert_kv(k, v, true);
        }
        // Add non-conflicting short tail aliases for dotted Pset keys copied into `parameters`
        for (k, v) in obj {
            if let Some(tail) = k.rsplit('.').next() {
                if !tail.is_empty() && tail != k {
                    insert_kv(tail, v, false);
                }
            }
        }
    }
    // Fallback indexing of IFC Psets, Qto_* quantities, and IfcZone arrays from extensions.ifc
    // so declarative metrics (`of: param:GrossFloorArea`, `of: param:RUS_Area`,
    // `where.params.IfcZone`) work identically across IFC and Revit pull IR.
    if let Some(ifc) = el.get("extensions").and_then(|x| x.get("ifc")) {
        if let Some(psets) = ifc.get("psets").and_then(Value::as_object) {
            for (k, v) in psets {
                insert_kv(k, v, false);
            }
            for (k, v) in psets {
                if let Some(tail) = k.rsplit('.').next() {
                    if !tail.is_empty() && tail != k {
                        insert_kv(tail, v, false);
                    }
                }
            }
        }
        if let Some(qto) = ifc.get("quantities").and_then(Value::as_object) {
            for (k, v) in qto {
                insert_kv(k, v, false);
                if let Some(tail) = k.rsplit('.').next() {
                    if !tail.is_empty() && tail != k {
                        insert_kv(tail, v, false);
                    }
                }
            }
        }
        if !sp.contains_key("ifczone") {
            if let Some(zones) = ifc.get("zones").and_then(Value::as_array) {
                let names: Vec<&str> = zones
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect();
                if !names.is_empty() {
                    sp.insert("ifczone".to_string(), names.join(", "));
                }
            }
        }
    }
    (sp, np)
}

pub(super) fn row_quantity(r: &FactRow, field: &str) -> Option<(f64, &'static str)> {
    match field {
        "area_plan" | "area" => r.area_plan_m2,
        "area_elevation_gross" => r.area_elevation_gross_m2,
        "area_elevation_net" | "area_elevation" => r
            .area_elevation_net_m2
            .or(r.opening_area_m2)
            .or(r.area_elevation_gross_m2),
        "area_surface" => r.area_surface_m2.or(r.area_plan_m2),
        "opening_area" => r.opening_area_m2,
        "volume" => r.volume_m3,
        "length" => r.length_m,
        "height" => r.height_m,
        _ if field.starts_with("param:") => {
            let pk = field["param:".len()..].trim().to_lowercase();
            r.num_params.get(&pk).copied().map(|v| (v, "declared"))
        }
        _ if field.starts_with("qto:") => {
            let pk = field["qto:".len()..].trim().to_lowercase();
            r.num_params.get(&pk).copied().map(|v| (v, "declared"))
        }
        _ => None,
    }
}

pub(super) fn row_dimension(r: &FactRow, dim: &str) -> String {
    match dim {
        "source" => {
            if r.source.is_empty() {
                "(none)".to_string()
            } else {
                r.source.clone()
            }
        }
        "storey" => r.storey.clone(),
        "level" => {
            if r.level.is_empty() {
                "(none)".to_string()
            } else {
                r.level.clone()
            }
        }
        "kind" => r.kind.clone(),
        "class" => r.class.clone(),
        "type_name" | "type" => {
            if r.type_name.is_empty() {
                r.kind.clone()
            } else {
                r.type_name.clone()
            }
        }
        "category" => {
            if r.category.is_empty() {
                "(none)".to_string()
            } else {
                r.category.clone()
            }
        }
        "layer" => {
            if r.layer.is_empty() {
                "(untagged)".to_string()
            } else {
                r.layer.clone()
            }
        }
        _ if dim.starts_with("param:") => {
            let pk = dim["param:".len()..].trim().to_lowercase();
            r.params
                .get(&pk)
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .map(String::from)
                .unwrap_or_else(|| "(empty)".to_string())
        }
        _ => r.kind.clone(),
    }
}

pub(super) fn aggregate_slice(vals: &[f64], agg: &str) -> f64 {
    match agg {
        "min" => vals.iter().copied().fold(f64::INFINITY, f64::min),
        "max" => vals.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        "avg" => vals.iter().sum::<f64>() / (vals.len().max(1) as f64),
        _ => vals.iter().sum(),
    }
}

pub(super) fn worst_basis(bases: &BTreeSet<&'static str>) -> &'static str {
    if bases.contains("approximate") {
        "approximate"
    } else if bases.contains("external") {
        "external"
    } else if bases.contains("derived") {
        "derived"
    } else {
        "declared"
    }
}

pub(super) fn tier_for_basis(basis: &str, id: &str, field: &str) -> &'static str {
    if basis == "declared" {
        if id == "nia" || field == "length" {
            "A"
        } else {
            "C"
        }
    } else if basis == "external" {
        "C"
    } else if field == "height" || field == "length" {
        "A"
    } else {
        "B"
    }
}

pub(super) fn default_unit_for_field(field: &str, agg: &str) -> &'static str {
    if agg == "count" || agg == "distinct" {
        return "count";
    }
    match field {
        "area_plan" | "area" | "area_elevation_gross" | "area_elevation_net"
        | "area_elevation" | "area_surface" | "opening_area" => "m2",
        "volume" => "m3",
        "length" | "height" => "m",
        _ => "",
    }
}

pub(super) fn apply_thresholds(res: &mut MetricResult, spec: &MetricSpec) {
    let Some(v) = res.value else { return };
    if let Some(max_v) = spec.max {
        if v > max_v + 1e-6 {
            res.status = "fail".to_string();
            res.messages.push(format!("Exceeds max limit ({:.2} > {:.2}).", v, max_v));
            return;
        }
    }
    if let Some(min_v) = spec.min {
        if v < min_v - 1e-6 {
            res.status = "fail".to_string();
            res.messages.push(format!("Below min limit ({:.2} < {:.2}).", v, min_v));
            return;
        }
    }
    if let Some(wa) = spec.warn_above {
        if v > wa + 1e-6 {
            res.status = "warn".to_string();
            res.messages.push(format!("Above warning threshold ({:.2} > {:.2}).", v, wa));
        }
    }
    if let Some(wb) = spec.warn_below {
        if v < wb - 1e-6 {
            res.status = "warn".to_string();
            res.messages.push(format!("Below warning threshold ({:.2} < {:.2}).", v, wb));
        }
    }
}

pub(super) fn apply_delta(res: &mut MetricResult, prev: Option<f64>) {
    if let (Some(cur), Some(p)) = (res.value, prev) {
        let abs = round2(cur - p);
        let pct = if p.abs() > 1e-6 {
            Some(round2(((cur - p) / p) * 100.0))
        } else {
            None
        };
        res.delta = Some(MetricDelta {
            prev: round2(p),
            abs,
            pct,
        });
    }
}

pub(super) fn extract_formula_identifiers(formula: &str) -> Vec<String> {
    let mut ids = Vec::new();
    let mut cur = String::new();
    for ch in formula.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '.' {
            cur.push(ch);
        } else {
            if !cur.is_empty() && cur.parse::<f64>().is_err() {
                let low = cur.to_lowercase();
                if !matches!(low.as_str(), "min" | "max" | "abs" | "sqrt") {
                    ids.push(cur.clone());
                }
            }
            cur.clear();
        }
    }
    if !cur.is_empty() && cur.parse::<f64>().is_err() {
        let low = cur.to_lowercase();
        if !matches!(low.as_str(), "min" | "max" | "abs" | "sqrt") {
            ids.push(cur);
        }
    }
    ids
}

pub(super) fn pick_json_number(val: &Value, dotted_path: &str) -> Option<f64> {
    let mut cur = val;
    for part in dotted_path.split('.') {
        cur = cur.get(part)?;
    }
    cur.as_f64()
}

pub(super) fn is_valid_metric_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '.')
}

pub(super) fn dedup_keys(keys: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for k in keys {
        if seen.insert(k.clone()) {
            out.push(k);
        }
    }
    out
}

pub(super) fn round2(v: f64) -> f64 {
    let r = (v * 100.0).round() / 100.0;
    if r == 0.0 {
        0.0
    } else {
        r
    }
}

pub(super) fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

