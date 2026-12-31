use serde_json::{json, Map, Value};

pub(super) fn clean_polygon_ring_2d(pts: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let mut clean: Vec<[f64; 2]> = Vec::with_capacity(pts.len());
    for &p in pts {
        if let Some(&last) = clean.last() {
            if (p[0] - last[0]).hypot(p[1] - last[1]) < 1e-4 {
                continue;
            }
        }
        clean.push(p);
    }
    if let [first, .., last] = clean[..] {
        if (first[0] - last[0]).hypot(first[1] - last[1]) < 1e-4 {
            clean.pop();
        }
    }
    clean
}

pub(super) fn point_to_segment_dist_2d(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let len_sq = dx * dx + dy * dy;
    if len_sq < 1e-12 {
        return (p[0] - a[0]).hypot(p[1] - a[1]);
    }
    let t = (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / len_sq).clamp(0.0, 1.0);
    let px = a[0] + t * dx;
    let py = a[1] + t * dy;
    (p[0] - px).hypot(p[1] - py)
}

/// If `pts` is a rectangle (ignoring collinear intermediate vertices), returns the edge
/// indices along its two shorter ends (matching BIMCraft `Roof.gable: true` semantics).
pub(super) fn rect_gable_short_end_indices(pts: &[[f64; 2]]) -> Option<Vec<usize>> {
    let clean = clean_polygon_ring_2d(pts);
    let n = clean.len();
    if n < 4 {
        return None;
    }
    let mut corners: Vec<[f64; 2]> = Vec::with_capacity(n);
    for i in 0..n {
        let prev = clean[(i + n - 1) % n];
        let curr = clean[i];
        let next = clean[(i + 1) % n];
        let v1 = [curr[0] - prev[0], curr[1] - prev[1]];
        let v2 = [next[0] - curr[0], next[1] - curr[1]];
        let l1 = v1[0].hypot(v1[1]);
        let l2 = v2[0].hypot(v2[1]);
        if l1 < 1e-4 || l2 < 1e-4 {
            continue;
        }
        let u1 = [v1[0] / l1, v1[1] / l1];
        let u2 = [v2[0] / l2, v2[1] / l2];
        let cross = u1[0] * u2[1] - u1[1] * u2[0];
        let dot = u1[0] * u2[0] + u1[1] * u2[1];
        if cross.abs() > 1e-4 || dot < 0.0 {
            corners.push(curr);
        }
    }
    if corners.len() != 4 {
        return None;
    }
    let [a, b, c, d] = [corners[0], corners[1], corners[2], corners[3]];
    let is_square = |p0: [f64; 2], p1: [f64; 2], p2: [f64; 2]| -> bool {
        let v1 = [p1[0] - p0[0], p1[1] - p0[1]];
        let v2 = [p2[0] - p1[0], p2[1] - p1[1]];
        let l1 = v1[0].hypot(v1[1]);
        let l2 = v2[0].hypot(v2[1]);
        if l1 < 1e-3 || l2 < 1e-3 {
            return false;
        }
        let dot = (v1[0] * v2[0] + v1[1] * v2[1]) / (l1 * l2);
        dot.abs() < 1e-3
    };
    if !(is_square(a, b, c) && is_square(b, c, d) && is_square(c, d, a)) {
        return None;
    }
    let dab = (b[0] - a[0]).hypot(b[1] - a[1]);
    let dbc = (c[0] - b[0]).hypot(c[1] - b[1]);
    let ends = if dab >= dbc {
        [(b, c), (d, a)]
    } else {
        [(a, b), (c, d)]
    };

    let mut out = Vec::new();
    for i in 0..n {
        let p = clean[i];
        let q = clean[(i + 1) % n];
        if ends.iter().any(|&(ea, eb)| {
            point_to_segment_dist_2d(p, ea, eb) < 1.0 && point_to_segment_dist_2d(q, ea, eb) < 1.0
        }) {
            out.push(i);
        }
    }
    Some(out)
}

pub(super) struct BimcRoofSlopeRead {
    pub(super) slope_deg: Option<f64>,
    pub(super) edge_slopes: Option<Vec<Value>>,
    pub(super) unsupported_reasons: Vec<String>,
}

pub(super) fn compute_bimc_roof_slopes_for_read(
    el: &Value,
    raw_pts: &[[f64; 2]],
    emitted_pts: &[[f64; 2]],
) -> BimcRoofSlopeRead {
    let raw_slope_opt = el
        .get("slope")
        .and_then(Value::as_f64)
        .filter(|s| s.is_finite() && (0.0..90.0).contains(s));
    let base_slope = raw_slope_opt.unwrap_or(0.0);
    let has_gable_flag = el.get("gable").and_then(Value::as_bool) == Some(true);
    let raw_gables = el.get("gables").and_then(Value::as_array);
    let has_gables_field = raw_gables.is_some_and(|a| !a.is_empty());
    let raw_slopes = el.get("slopes").and_then(Value::as_array);
    let has_slope_overrides = raw_slopes.is_some_and(|a| {
        a.iter()
            .any(|v| v.as_f64().is_some_and(|s| s.is_finite() && s > 1e-6 && s < 90.0))
    });
    let has_positive_pitch = base_slope > 1e-6 || has_slope_overrides;

    let clean_raw = clean_polygon_ring_2d(raw_pts);
    let clean_emitted = clean_polygon_ring_2d(emitted_pts);
    let rect_ends = rect_gable_short_end_indices(&clean_raw);

    let mut unsupported_reasons = Vec::new();
    if el
        .get("plate_offsets")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty())
    {
        unsupported_reasons.push("non-empty plate_offsets".to_string());
    }
    if el
        .get("courtyards")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty())
        && has_positive_pitch
    {
        unsupported_reasons.push("sloped courtyards".to_string());
    }
    if has_gable_flag && rect_ends.is_none() {
        unsupported_reasons.push("gable: true on non-rectangular boundary".to_string());
    }

    let n_raw = clean_raw.len();
    let mut is_gable = vec![false; n_raw];
    if let Some(gs) = raw_gables {
        for v in gs {
            if let Some(idx) = v.as_u64().map(|u| u as usize) {
                if idx < n_raw {
                    is_gable[idx] = true;
                }
            }
        }
    }
    if has_gable_flag {
        if let Some(ends) = &rect_ends {
            for &idx in ends {
                if idx < n_raw {
                    is_gable[idx] = true;
                }
            }
        }
    }

    let mut raw_resolved: Vec<(bool, f64)> = Vec::with_capacity(n_raw);
    for (i, &gable) in is_gable.iter().enumerate() {
        let own = raw_slopes
            .and_then(|a| a.get(i))
            .and_then(Value::as_f64)
            .filter(|s| s.is_finite() && *s > 1e-6 && *s < 90.0);
        let eff = own.unwrap_or(base_slope);
        let defines = !gable && eff > 1e-6 && eff < 90.0;
        raw_resolved.push((defines, if defines { eff } else { 0.0 }));
    }

    // Align per-edge slopes with the emitted polygon (identical 1-to-1 unless split by shafts).
    let emitted_resolved: Vec<(bool, f64)> = if clean_emitted.len() == n_raw
        && clean_emitted
            .iter()
            .zip(clean_raw.iter())
            .all(|(a, b)| (a[0] - b[0]).hypot(a[1] - b[1]) < 1e-3)
    {
        raw_resolved
    } else {
        let m = clean_emitted.len();
        let mut mapped = Vec::with_capacity(m);
        for i in 0..m {
            let p = clean_emitted[i];
            let q = clean_emitted[(i + 1) % m];
            if (q[0] - p[0]).hypot(q[1] - p[1]) < 1e-3 {
                continue;
            }
            let mut matched = (false, 0.0);
            for j in 0..n_raw {
                let ra = clean_raw[j];
                let rb = clean_raw[(j + 1) % n_raw];
                if point_to_segment_dist_2d(p, ra, rb) < 1.0
                    && point_to_segment_dist_2d(q, ra, rb) < 1.0
                {
                    matched = raw_resolved[j];
                    break;
                }
            }
            mapped.push(matched);
        }
        mapped
    };

    let edges_differ = emitted_resolved
        .windows(2)
        .any(|w| w[0].0 != w[1].0 || (w[0].1 - w[1].1).abs() > 1e-6);

    let emit_edge_slopes = !emitted_resolved.is_empty()
        && (has_gables_field || has_gable_flag || has_slope_overrides || edges_differ);

    let edge_slopes = if emit_edge_slopes {
        Some(
            emitted_resolved
                .iter()
                .map(|&(defines, deg)| {
                    if defines {
                        json!({ "defines_slope": true, "slope_deg": deg })
                    } else {
                        json!({ "defines_slope": false })
                    }
                })
                .collect(),
        )
    } else {
        None
    };

    let pos_slopes: Vec<f64> = emitted_resolved
        .iter()
        .filter_map(|&(defines, deg)| (defines && deg > 1e-6).then_some(deg))
        .collect();
    let slope_deg = if let Some(&first_pos) = pos_slopes.first() {
        if pos_slopes.iter().all(|&s| (s - first_pos).abs() < 1e-6) {
            Some(first_pos)
        } else if base_slope > 1e-6 {
            Some(base_slope)
        } else {
            Some(first_pos)
        }
    } else {
        raw_slope_opt
    };

    BimcRoofSlopeRead {
        slope_deg,
        edge_slopes,
        unsupported_reasons,
    }
}

pub(super) fn remap_ir_edge_slopes_to_target_boundary(
    ir_pts: &[[f64; 2]],
    ir_slopes: &[(bool, f64)],
    target_pts: &[[f64; 2]],
    fallback: (bool, f64),
) -> Vec<(bool, f64)> {
    let clean_ir = clean_polygon_ring_2d(ir_pts);
    let clean_target = clean_polygon_ring_2d(target_pts);
    let m = clean_ir.len().min(ir_slopes.len());
    let k = clean_target.len();
    if k == 0 {
        return Vec::new();
    }
    if m < 3 {
        return vec![fallback; k];
    }
    let mut out = Vec::with_capacity(k);
    for j in 0..k {
        let ba = clean_target[j];
        let bb = clean_target[(j + 1) % k];
        let dx = bb[0] - ba[0];
        let dy = bb[1] - ba[1];
        let len = dx.hypot(dy);
        if len < 1e-3 {
            out.push(fallback);
            continue;
        }
        let ux = dx / len;
        let uy = dy / len;
        let nx = -uy;
        let ny = ux;

        let mut best: Option<(f64, (bool, f64))> = None;
        for i in 0..m {
            let ia = clean_ir[i];
            let ib = clean_ir[(i + 1) % clean_ir.len()];
            let da = ((ia[0] - ba[0]) * nx + (ia[1] - ba[1]) * ny).abs();
            let db = ((ib[0] - ba[0]) * nx + (ib[1] - ba[1]) * ny).abs();
            if da > 1.0 || db > 1.0 {
                continue;
            }
            let ta = (ia[0] - ba[0]) * ux + (ia[1] - ba[1]) * uy;
            let tb = (ib[0] - ba[0]) * ux + (ib[1] - ba[1]) * uy;
            let overlap = (ta.max(tb).min(len) - ta.min(tb).max(0.0)).max(0.0);
            if overlap <= 1.0 {
                continue;
            }
            let cand = ir_slopes[i];
            let replace = match best {
                None => true,
                Some((best_ov, best_val)) => {
                    overlap > best_ov + 1.0
                        || ((overlap - best_ov).abs() <= 1.0 && cand.0 && !best_val.0)
                }
            };
            if replace {
                best = Some((overlap, cand));
            }
        }
        out.push(best.map_or(fallback, |(_, v)| v));
    }
    out
}

pub(super) fn apply_ir_roof_slopes_to_bimc_rec(
    rec: &mut Map<String, Value>,
    el: &Value,
    ir_bnd_pts: &[[f64; 2]],
    bnd_ccw: &[[f64; 2]],
    boundary_reversed: bool,
    preserve_base_geometry: bool,
) {
    let scalar_slope = el
        .get("slope_deg")
        .and_then(Value::as_f64)
        .filter(|s| s.is_finite() && (0.0..90.0).contains(s));
    let raw_edge_slopes = el
        .get("edge_slopes")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty());
    let ext = el.get("extensions").and_then(Value::as_object);

    // Always clear any stale --base roof pitch/gable fields so flattening or slope edits
    // round-trip cleanly without leaking old --base state.
    rec.remove("gable");
    rec.remove("gables");
    rec.remove("slopes");

    if let Some(es_arr) = raw_edge_slopes {
        let mut resolved: Vec<(bool, f64)> = es_arr
            .iter()
            .map(|item| {
                let defines = item
                    .get("defines_slope")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if !defines {
                    return (false, 0.0);
                }
                let deg = item
                    .get("slope_deg")
                    .and_then(Value::as_f64)
                    .filter(|s| s.is_finite() && *s > 1e-6 && *s < 90.0)
                    .or_else(|| scalar_slope.filter(|s| *s > 1e-6));
                match deg {
                    Some(d) => (true, d),
                    None => (false, 0.0),
                }
            })
            .collect();

        let target_clean = clean_polygon_ring_2d(bnd_ccw);
        if preserve_base_geometry || (!target_clean.is_empty() && resolved.len() != target_clean.len()) {
            let fallback = match scalar_slope.filter(|s| *s > 1e-6) {
                Some(s) => (true, s),
                None => (false, 0.0),
            };
            resolved = remap_ir_edge_slopes_to_target_boundary(
                ir_bnd_pts,
                &resolved,
                &target_clean,
                fallback,
            );
        } else {
            let n = resolved.len();
            if boundary_reversed && n >= 3 {
                let orig = resolved.clone();
                for (k, slot) in resolved.iter_mut().enumerate() {
                    let orig_idx = if k + 1 == n { n - 1 } else { n - 2 - k };
                    *slot = orig[orig_idx];
                }
            }
        }

        let gables: Vec<usize> = resolved
            .iter()
            .enumerate()
            .filter_map(|(i, &(defines, deg))| (!defines || deg <= 1e-6).then_some(i))
            .collect();
        let defining: Vec<(usize, f64)> = resolved
            .iter()
            .enumerate()
            .filter_map(|(i, &(defines, deg))| (defines && deg > 1e-6).then_some((i, deg)))
            .collect();

        if defining.is_empty() {
            rec.insert("slope".to_string(), json!(0.0));
        } else {
            let primary_slope = scalar_slope
                .filter(|s| defining.iter().any(|(_, d)| (*d - *s).abs() < 1e-6))
                .unwrap_or_else(|| {
                    let mut best = defining[0].1;
                    let mut best_count = 0usize;
                    for &(_, cand) in &defining {
                        let cnt = defining
                            .iter()
                            .filter(|(_, d)| (*d - cand).abs() < 1e-6)
                            .count();
                        if cnt > best_count {
                            best_count = cnt;
                            best = cand;
                        }
                    }
                    best
                });
            rec.insert("slope".to_string(), json!(primary_slope));

            let has_overrides = defining
                .iter()
                .any(|(_, d)| (*d - primary_slope).abs() > 1e-6);
            if has_overrides {
                let slopes_vec: Vec<f64> = resolved
                    .iter()
                    .map(|&(defines, deg)| {
                        if defines && (deg - primary_slope).abs() > 1e-6 {
                            deg
                        } else {
                            0.0
                        }
                    })
                    .collect();
                rec.insert("slopes".to_string(), json!(slopes_vec));
            }

            if !gables.is_empty() {
                let preserve_rect_gable_flag = ext
                    .and_then(|e| e.get("bimcraft_roof_gable"))
                    .and_then(Value::as_bool)
                    == Some(true)
                    && rect_gable_short_end_indices(bnd_ccw).as_ref() == Some(&gables);
                if preserve_rect_gable_flag {
                    rec.insert("gable".to_string(), json!(true));
                } else {
                    rec.insert("gables".to_string(), json!(gables));
                }
            }
        }
    } else if let Some(sl) = scalar_slope {
        rec.insert("slope".to_string(), json!(sl));
        if let Some(ext_obj) = ext {
            if ext_obj.get("bimcraft_roof_gable").and_then(Value::as_bool) == Some(true) {
                rec.insert("gable".to_string(), json!(true));
            }
            if let Some(gs) = ext_obj
                .get("bimcraft_roof_gables")
                .and_then(Value::as_array)
                .filter(|a| !a.is_empty())
            {
                rec.insert("gables".to_string(), Value::Array(gs.clone()));
            }
            if let Some(sls) = ext_obj
                .get("bimcraft_roof_slopes")
                .and_then(Value::as_array)
                .filter(|a| !a.is_empty())
            {
                rec.insert("slopes".to_string(), Value::Array(sls.clone()));
            }
        }
    } else {
        // Neither `edge_slopes` nor `slope_deg` present -> flat roof (clear stale --base slope).
        rec.remove("slope");
    }

    if let Some(ext_obj) = ext {
        if let Some(ov) = ext_obj.get("bimcraft_roof_overhang").and_then(Value::as_f64) {
            rec.insert("overhang".to_string(), json!(ov));
        }
        if let Some(cs) = ext_obj
            .get("bimcraft_roof_courtyards")
            .and_then(Value::as_array)
        {
            rec.insert("courtyards".to_string(), Value::Array(cs.clone()));
        }
    }
}

// ---------------------------------------------------------------------------
// Extrusion Roofs (ARC-250): BIMCraft <-> Scene/BIM IR
// ---------------------------------------------------------------------------

fn read_vec2(v: Option<&Value>) -> Option<[f64; 2]> {
    let arr = v?.as_array()?;
    if arr.len() < 2 {
        return None;
    }
    let x = arr[0].as_f64()?;
    let y = arr[1].as_f64()?;
    (x.is_finite() && y.is_finite()).then_some([x, y])
}

fn read_vec3(v: Option<&Value>) -> Option<[f64; 3]> {
    let arr = v?.as_array()?;
    if arr.len() < 3 {
        return None;
    }
    let x = arr[0].as_f64()?;
    let y = arr[1].as_f64()?;
    let z = arr[2].as_f64()?;
    (x.is_finite() && y.is_finite() && z.is_finite()).then_some([x, y, z])
}

fn normalize3(v: [f64; 3]) -> Option<[f64; 3]> {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    (len.is_finite() && len > 1e-9).then_some([v[0] / len, v[1] / len, v[2] / len])
}

fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn arc_mid_2d_from_turn(start: [f64; 2], end: [f64; 2], turn_deg: f64) -> Option<[f64; 2]> {
    let dx = end[0] - start[0];
    let dy = end[1] - start[1];
    let chord = dx.hypot(dy);
    if !chord.is_finite()
        || chord < 1e-4
        || !turn_deg.is_finite()
        || turn_deg.abs() < 1e-4
        || turn_deg.abs() >= 359.999
    {
        return None;
    }
    let theta = turn_deg.to_radians();
    let half = theta * 0.5;
    let left = [-dy / chord, dx / chord];
    let d_left = if (half.abs() - std::f64::consts::FRAC_PI_2).abs() < 1e-9 {
        0.0
    } else {
        (chord * 0.5) / half.tan()
    };
    let cx = (start[0] + end[0]) * 0.5 + left[0] * d_left;
    let cy = (start[1] + end[1]) * 0.5 + left[1] * d_left;
    let r = (start[0] - cx).hypot(start[1] - cy);
    if !r.is_finite() || r < 1e-4 {
        return None;
    }
    let a0 = (start[1] - cy).atan2(start[0] - cx);
    let amid = a0 + half;
    let mx = cx + r * amid.cos();
    let my = cy + r * amid.sin();
    (mx.is_finite() && my.is_finite()).then_some([mx, my])
}

/// Convert a BIMCraft roof `extrusion` object into a Scene/BIM IR `extrusion` object.
pub(super) fn convert_bimc_roof_extrusion_for_read(
    el: &Value,
    lvl_elev: f64,
    offset: f64,
    origin_shift: [f64; 3],
) -> Result<Value, String> {
    let ext = el
        .get("extrusion")
        .and_then(Value::as_object)
        .ok_or_else(|| "missing or non-object extrusion field".to_string())?;

    let z_base = lvl_elev + offset;

    // 1. Resolve reference plane (origin, u_axis, v_axis, normal).
    let (origin_world, u_axis, v_axis, normal) = if let Some(line_val) = ext.get("line") {
        let (p0, p1) = if let Some(arr) = line_val.as_array() {
            if arr.len() < 2 {
                return Err("extrusion.line must contain 2 endpoints".to_string());
            }
            (
                read_vec2(arr.first()).ok_or_else(|| "invalid extrusion.line[0]".to_string())?,
                read_vec2(arr.get(1)).ok_or_else(|| "invalid extrusion.line[1]".to_string())?,
            )
        } else if let Some(lobj) = line_val.as_object() {
            (
                read_vec2(lobj.get("start"))
                    .ok_or_else(|| "invalid extrusion.line.start".to_string())?,
                read_vec2(lobj.get("end"))
                    .ok_or_else(|| "invalid extrusion.line.end".to_string())?,
            )
        } else {
            return Err("extrusion.line must be a 2-point array or {start, end} object".to_string());
        };
        let dx = p1[0] - p0[0];
        let dy = p1[1] - p0[1];
        let len = dx.hypot(dy);
        if !len.is_finite() || len < 1e-3 {
            return Err("extrusion.line has zero length".to_string());
        }
        let u = [dx / len, dy / len, 0.0];
        let v = [0.0, 0.0, 1.0];
        let explicit_n = ext
            .get("normal")
            .or_else(|| ext.get("direction"))
            .and_then(|nv| {
                read_vec3(Some(nv))
                    .or_else(|| read_vec2(Some(nv)).map(|[nx, ny]| [nx, ny, 0.0]))
            })
            .and_then(normalize3);
        let n = explicit_n.unwrap_or([-dy / len, dx / len, 0.0]);
        ([p0[0], p0[1], z_base], u, v, n)
    } else if let Some(plane_obj) = ext.get("plane").and_then(Value::as_object) {
        let orig = read_vec3(plane_obj.get("origin").or_else(|| plane_obj.get("start")))
            .or_else(|| {
                read_vec2(plane_obj.get("origin").or_else(|| plane_obj.get("start")))
                    .map(|[x, y]| [x, y, z_base])
            })
            .ok_or_else(|| "extrusion.plane missing valid origin/start".to_string())?;
        if let (Some(e3), Some(up3)) = (
            read_vec3(plane_obj.get("end")),
            read_vec3(plane_obj.get("up")),
        ) {
            let u = normalize3([e3[0] - orig[0], e3[1] - orig[1], e3[2] - orig[2]])
                .ok_or_else(|| "extrusion.plane start/end coincide".to_string())?;
            let ux = dot3(up3, u);
            let v = normalize3([up3[0] - u[0] * ux, up3[1] - u[1] * ux, up3[2] - u[2] * ux])
                .ok_or_else(|| "extrusion.plane up vector is collinear with axis".to_string())?;
            let n = normalize3(cross3(v, u))
                .ok_or_else(|| "extrusion.plane degenerate normal".to_string())?;
            (orig, u, v, n)
        } else {
            let n = plane_obj
                .get("normal")
                .or_else(|| ext.get("normal"))
                .or_else(|| ext.get("direction"))
                .and_then(|nv| {
                    read_vec3(Some(nv))
                        .or_else(|| read_vec2(Some(nv)).map(|[nx, ny]| [nx, ny, 0.0]))
                })
                .and_then(normalize3)
                .ok_or_else(|| "extrusion.plane missing valid normal".to_string())?;
            let up = if n[2].abs() < 0.999 {
                [0.0, 0.0, 1.0]
            } else {
                [0.0, 1.0, 0.0]
            };
            let vn = dot3(up, n);
            let v = normalize3([up[0] - n[0] * vn, up[1] - n[1] * vn, up[2] - n[2] * vn])
                .ok_or_else(|| "extrusion.plane degenerate vertical axis".to_string())?;
            let u = plane_obj
                .get("u_axis")
                .or_else(|| plane_obj.get("x"))
                .and_then(|uv| read_vec3(Some(uv)))
                .and_then(|raw_u| {
                    let un = dot3(raw_u, n);
                    let uv = dot3(raw_u, v);
                    normalize3([
                        raw_u[0] - n[0] * un - v[0] * uv,
                        raw_u[1] - n[1] * un - v[1] * uv,
                        raw_u[2] - n[2] * un - v[2] * uv,
                    ])
                })
                .or_else(|| normalize3(cross3(n, v)))
                .ok_or_else(|| "extrusion.plane degenerate u_axis".to_string())?;
            (orig, u, v, n)
        }
    } else if let (Some(orig_v), Some(norm_v)) = (
        ext.get("origin"),
        ext.get("normal").or_else(|| ext.get("direction")),
    ) {
        let orig = read_vec3(Some(orig_v))
            .or_else(|| read_vec2(Some(orig_v)).map(|[x, y]| [x, y, z_base]))
            .ok_or_else(|| "invalid extrusion.origin".to_string())?;
        let n = read_vec3(Some(norm_v))
            .or_else(|| read_vec2(Some(norm_v)).map(|[nx, ny]| [nx, ny, 0.0]))
            .and_then(normalize3)
            .ok_or_else(|| "invalid extrusion.normal".to_string())?;
        let up = if n[2].abs() < 0.999 {
            [0.0, 0.0, 1.0]
        } else {
            [0.0, 1.0, 0.0]
        };
        let vn = dot3(up, n);
        let v = normalize3([up[0] - n[0] * vn, up[1] - n[1] * vn, up[2] - n[2] * vn])
            .ok_or_else(|| "degenerate vertical axis for extrusion normal".to_string())?;
        let u = ext
            .get("u_axis")
            .and_then(|uv| read_vec3(Some(uv)))
            .and_then(normalize3)
            .or_else(|| normalize3(cross3(n, v)))
            .ok_or_else(|| "degenerate u_axis for extrusion normal".to_string())?;
        (orig, u, v, n)
    } else {
        return Err(
            "extrusion roof missing reference plane (expected 'line', 'plane', or 'origin'+'normal')"
                .to_string(),
        );
    };

    // 2. Resolve extrusion extents (`from`/`to` or `extrusion_start`/`extrusion_end` or `start`/`end`).
    let ext_start = ext
        .get("from")
        .or_else(|| ext.get("extrusion_start"))
        .or_else(|| ext.get("start"))
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .unwrap_or(0.0);
    let ext_end = ext
        .get("to")
        .or_else(|| ext.get("extrusion_end"))
        .or_else(|| ext.get("end"))
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .ok_or_else(|| "extrusion roof missing numeric 'to' / 'extrusion_end'".to_string())?;
    if (ext_end - ext_start).abs() < 1.0 {
        return Err(format!(
            "extrusion depth {:.3} mm is smaller than 1.0 mm",
            (ext_end - ext_start).abs()
        ));
    }

    let origin = [
        origin_world[0] - origin_shift[0],
        origin_world[1] - origin_shift[1],
        origin_world[2] - origin_shift[2],
    ];
    let lift_2d = |p: [f64; 2]| -> [f64; 3] {
        [
            origin[0] + p[0] * u_axis[0] + p[1] * v_axis[0],
            origin[1] + p[0] * u_axis[1] + p[1] * v_axis[1],
            origin[2] + p[0] * u_axis[2] + p[1] * v_axis[2],
        ]
    };
    let shift_3d = |p: [f64; 3]| -> [f64; 3] {
        [
            p[0] - origin_shift[0],
            p[1] - origin_shift[1],
            p[2] - origin_shift[2],
        ]
    };

    // 3. Parse profile curves (supports 2D point polylines, 2D line/arc curve objects, and 3D IR curves).
    let raw_profile = ext
        .get("profile")
        .or_else(|| ext.get("curves"))
        .or_else(|| ext.get("sketch"))
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .ok_or_else(|| "extrusion roof missing non-empty 'profile' / 'curves' / 'sketch'".to_string())?;

    let mut ir_curves: Vec<Value> = Vec::new();
    let is_point_list = raw_profile.iter().all(|item| item.is_array());
    if is_point_list {
        let pts2: Vec<[f64; 2]> = raw_profile
            .iter()
            .filter_map(|p| read_vec2(Some(p)))
            .collect();
        if pts2.len() < 2 {
            return Err("extrusion.profile polyline must contain at least 2 points".to_string());
        }
        let seg_turns = ext
            .get("arcs")
            .or_else(|| ext.get("turns"))
            .and_then(Value::as_array);
        for i in 0..(pts2.len() - 1) {
            let a = pts2[i];
            let b = pts2[i + 1];
            if (b[0] - a[0]).hypot(b[1] - a[1]) < 1.0 {
                continue;
            }
            let turn_deg = seg_turns
                .and_then(|arr| arr.get(i))
                .and_then(Value::as_f64)
                .filter(|t| t.is_finite() && t.abs() > 1e-4 && t.abs() < 359.999);
            if let Some(td) = turn_deg {
                if let Some(mid2) = arc_mid_2d_from_turn(a, b, td) {
                    ir_curves.push(json!({
                        "type": "arc",
                        "start": lift_2d(a),
                        "mid": lift_2d(mid2),
                        "end": lift_2d(b),
                    }));
                    continue;
                }
            }
            ir_curves.push(json!({
                "type": "line",
                "start": lift_2d(a),
                "end": lift_2d(b),
            }));
        }
    } else {
        for seg in raw_profile {
            let Some(sobj) = seg.as_object() else {
                continue;
            };
            // Circular arc by centre + radius + start_deg/end_deg
            if let (Some(c2), Some(r)) = (
                read_vec2(sobj.get("centre").or_else(|| sobj.get("center"))),
                sobj.get("radius").and_then(Value::as_f64).filter(|r| r.is_finite() && *r > 0.5),
            ) {
                let s_deg = sobj
                    .get("start_deg")
                    .or_else(|| sobj.get("from"))
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                let e_deg = sobj
                    .get("end_deg")
                    .or_else(|| sobj.get("to"))
                    .and_then(Value::as_f64)
                    .unwrap_or(180.0);
                if (e_deg - s_deg).abs() > 1e-3 && (e_deg - s_deg).abs() < 359.999 {
                    let s_rad = s_deg.to_radians();
                    let m_rad = (0.5 * (s_deg + e_deg)).to_radians();
                    let e_rad = e_deg.to_radians();
                    let s2 = [c2[0] + r * s_rad.cos(), c2[1] + r * s_rad.sin()];
                    let m2 = [c2[0] + r * m_rad.cos(), c2[1] + r * m_rad.sin()];
                    let e2 = [c2[0] + r * e_rad.cos(), c2[1] + r * e_rad.sin()];
                    ir_curves.push(json!({
                        "type": "arc",
                        "start": lift_2d(s2),
                        "mid": lift_2d(m2),
                        "end": lift_2d(e2),
                    }));
                    continue;
                }
            }

            // 3D curve directly in world coordinates
            if let (Some(s3), Some(e3)) = (read_vec3(sobj.get("start")), read_vec3(sobj.get("end"))) {
                if let Some(m3) = read_vec3(sobj.get("mid").or_else(|| sobj.get("through"))) {
                    ir_curves.push(json!({
                        "type": "arc",
                        "start": shift_3d(s3),
                        "mid": shift_3d(m3),
                        "end": shift_3d(e3),
                    }));
                } else {
                    let len = ((e3[0] - s3[0]).powi(2)
                        + (e3[1] - s3[1]).powi(2)
                        + (e3[2] - s3[2]).powi(2))
                    .sqrt();
                    if len >= 1.0 {
                        ir_curves.push(json!({
                            "type": "line",
                            "start": shift_3d(s3),
                            "end": shift_3d(e3),
                        }));
                    }
                }
                continue;
            }

            // 2D segment object in reference-plane (u, v) coordinates
            if let (Some(s2), Some(e2)) = (read_vec2(sobj.get("start")), read_vec2(sobj.get("end"))) {
                if (e2[0] - s2[0]).hypot(e2[1] - s2[1]) < 1.0 {
                    continue;
                }
                if let Some(m2) = read_vec2(sobj.get("mid").or_else(|| sobj.get("through"))) {
                    ir_curves.push(json!({
                        "type": "arc",
                        "start": lift_2d(s2),
                        "mid": lift_2d(m2),
                        "end": lift_2d(e2),
                    }));
                    continue;
                }
                let turn_deg = sobj
                    .get("turn")
                    .or_else(|| sobj.get("turn_deg"))
                    .or_else(|| sobj.get("arc"))
                    .and_then(Value::as_f64)
                    .or_else(|| {
                        sobj.get("bulge")
                            .and_then(Value::as_f64)
                            .filter(|b| b.is_finite() && b.abs() > 1e-6)
                            .map(|b| 4.0 * b.atan().to_degrees())
                    });
                if let Some(td) = turn_deg.filter(|t| t.is_finite() && t.abs() > 1e-4 && t.abs() < 359.999) {
                    if let Some(mid2) = arc_mid_2d_from_turn(s2, e2, td) {
                        ir_curves.push(json!({
                            "type": "arc",
                            "start": lift_2d(s2),
                            "mid": lift_2d(mid2),
                            "end": lift_2d(e2),
                        }));
                        continue;
                    }
                }
                ir_curves.push(json!({
                    "type": "line",
                    "start": lift_2d(s2),
                    "end": lift_2d(e2),
                }));
            }
        }
    }

    if ir_curves.is_empty() {
        return Err("extrusion.profile produced zero valid line/arc segments".to_string());
    }

    let mut out = Map::new();
    out.insert("origin".to_string(), json!(origin));
    out.insert("u_axis".to_string(), json!(u_axis));
    out.insert("normal".to_string(), json!(normal));
    out.insert("extrusion_start".to_string(), json!(ext_start));
    out.insert("extrusion_end".to_string(), json!(ext_end));
    out.insert("profile".to_string(), Value::Array(ir_curves));
    if let Some(ts) = ext
        .get("thickness_side")
        .and_then(Value::as_str)
        .filter(|s| s.eq_ignore_ascii_case("up") || s.eq_ignore_ascii_case("down"))
    {
        out.insert("thickness_side".to_string(), json!(ts.to_ascii_lowercase()));
    }
    Ok(Value::Object(out))
}

/// Convert an IR roof `extrusion` object back into BIMCraft `Roof.extrusion` fields on write.
///
/// Preserves exact 3D Z-elevation when `origin[2] != lvl_elev + offset_mm` by anchoring vertical
/// reference planes to `(origin[0], origin[1], lvl_elev + offset_mm)` (so `v` is relative to
/// `lvl_elev + offset_mm` matching `convert_bimc_roof_extrusion_for_read`), and emits a full 3D
/// `plane` object when the extrusion normal is tilted (`|normal.z| > 1e-4`).
pub(super) fn apply_ir_roof_extrusion_to_bimc_rec(
    rec: &mut Map<String, Value>,
    el: &Value,
    lvl_elev: f64,
    offset_mm: f64,
    unit_scale: f64,
) -> Result<(), String> {
    let ext = el
        .get("extrusion")
        .and_then(Value::as_object)
        .ok_or_else(|| "missing extrusion object".to_string())?;
    let origin = read_vec3(ext.get("origin"))
        .map(|p| [p[0] * unit_scale, p[1] * unit_scale, p[2] * unit_scale])
        .ok_or_else(|| "invalid extrusion.origin".to_string())?;
    let normal = read_vec3(ext.get("normal"))
        .and_then(normalize3)
        .ok_or_else(|| "invalid extrusion.normal".to_string())?;
    let is_tilted_normal = normal[2].abs() > 1e-4;
    let up_seed = if normal[2].abs() < 0.999 {
        [0.0, 0.0, 1.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let vn = dot3(up_seed, normal);
    let v_axis = normalize3([
        up_seed[0] - normal[0] * vn,
        up_seed[1] - normal[1] * vn,
        up_seed[2] - normal[2] * vn,
    ])
    .ok_or_else(|| "degenerate extrusion vertical axis".to_string())?;
    let u_axis = ext
        .get("u_axis")
        .and_then(|v| read_vec3(Some(v)))
        .and_then(|raw_u| {
            let un = dot3(raw_u, normal);
            let uv = dot3(raw_u, v_axis);
            normalize3([
                raw_u[0] - normal[0] * un - v_axis[0] * uv,
                raw_u[1] - normal[1] * un - v_axis[1] * uv,
                raw_u[2] - normal[2] * un - v_axis[2] * uv,
            ])
        })
        .or_else(|| normalize3(cross3(normal, v_axis)))
        .ok_or_else(|| "degenerate extrusion u_axis".to_string())?;

    let from_mm = ext
        .get("extrusion_start")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .ok_or_else(|| "invalid extrusion_start".to_string())?
        * unit_scale;
    let to_mm = ext
        .get("extrusion_end")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .ok_or_else(|| "invalid extrusion_end".to_string())?
        * unit_scale;
    if (to_mm - from_mm).abs() < 1.0 {
        return Err("extrusion depth is less than 1.0 mm".to_string());
    }

    let profile = ext
        .get("profile")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .ok_or_else(|| "missing extrusion.profile".to_string())?;

    // For vertical reference planes (`normal.z == 0`), anchor the projected `(u, v)` frame at
    // `z = lvl_elev + offset_mm` so `line`-based BIMCraft read restores exact 3D Z coordinates
    // even when IR `origin[2] != lvl_elev + offset_mm`.
    let anchor_origin = if is_tilted_normal {
        origin
    } else {
        [origin[0], origin[1], lvl_elev + offset_mm]
    };

    let proj2 = |p: [f64; 3]| -> [f64; 2] {
        let d = [
            p[0] - anchor_origin[0],
            p[1] - anchor_origin[1],
            p[2] - anchor_origin[2],
        ];
        [dot3(d, u_axis), dot3(d, v_axis)]
    };

    let mut has_arc = false;
    let mut segs_2d: Vec<([f64; 2], [f64; 2], Option<f64>)> = Vec::with_capacity(profile.len());
    let mut max_u = 0.0_f64;
    for seg in profile {
        let Some(sobj) = seg.as_object() else {
            continue;
        };
        let ctype = sobj
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("line")
            .to_ascii_lowercase();
        let (Some(s3), Some(e3)) = (read_vec3(sobj.get("start")), read_vec3(sobj.get("end"))) else {
            continue;
        };
        let s2 = proj2([s3[0] * unit_scale, s3[1] * unit_scale, s3[2] * unit_scale]);
        let e2 = proj2([e3[0] * unit_scale, e3[1] * unit_scale, e3[2] * unit_scale]);
        max_u = max_u.max(s2[0]).max(e2[0]);
        if ctype == "arc" {
            if let Some(m3) = read_vec3(sobj.get("mid")) {
                let m2 = proj2([m3[0] * unit_scale, m3[1] * unit_scale, m3[2] * unit_scale]);
                max_u = max_u.max(m2[0]);
                if let Some(arc) = bimmux_geom::fit_arc_2d(s2, m2, e2) {
                    has_arc = true;
                    segs_2d.push((s2, e2, Some(arc.sweep.to_degrees())));
                    continue;
                }
            }
        }
        segs_2d.push((s2, e2, None));
    }
    if segs_2d.is_empty() {
        return Err("extrusion.profile contains no valid segments".to_string());
    }

    let bimc_profile = if !has_arc {
        let mut pts: Vec<Value> = Vec::with_capacity(segs_2d.len() + 1);
        pts.push(json!(segs_2d[0].0));
        for &(_, e2, _) in &segs_2d {
            pts.push(json!(e2));
        }
        Value::Array(pts)
    } else {
        let mut items: Vec<Value> = Vec::with_capacity(segs_2d.len());
        for &(s2, e2, turn_opt) in &segs_2d {
            if let Some(td) = turn_opt {
                items.push(json!({ "start": s2, "end": e2, "turn": td }));
            } else {
                items.push(json!({ "start": s2, "end": e2 }));
            }
        }
        Value::Array(items)
    };

    let mut bimc_ext = Map::new();
    if is_tilted_normal {
        bimc_ext.insert(
            "plane".to_string(),
            json!({
                "origin": origin,
                "u_axis": u_axis,
                "normal": normal,
            }),
        );
        bimc_ext.insert("profile".to_string(), bimc_profile);
        bimc_ext.insert("from".to_string(), json!(from_mm));
        bimc_ext.insert("to".to_string(), json!(to_mm));
    } else {
        let line_len = max_u.max(1000.0);
        let line_p0 = [origin[0], origin[1]];
        let line_p1 = [origin[0] + u_axis[0] * line_len, origin[1] + u_axis[1] * line_len];

        // Check if the IR normal matches the default left-hand normal of `line` ([-uy, ux, 0]);
        // if flipped, negate from/to so the BIMCraft extrusion sweeps the exact same 3D volume.
        let default_left_n = [-u_axis[1], u_axis[0], 0.0];
        let n_dot = dot3(normal, default_left_n);
        let (bimc_from, bimc_to, explicit_normal) = if n_dot > 1.0 - 1e-4 {
            (from_mm, to_mm, None)
        } else if n_dot < -1.0 + 1e-4 {
            (-from_mm, -to_mm, None)
        } else {
            (from_mm, to_mm, Some(normal))
        };

        bimc_ext.insert("line".to_string(), json!([line_p0, line_p1]));
        bimc_ext.insert("profile".to_string(), bimc_profile);
        bimc_ext.insert("from".to_string(), json!(bimc_from));
        bimc_ext.insert("to".to_string(), json!(bimc_to));
        if let Some(en) = explicit_normal {
            bimc_ext.insert("normal".to_string(), json!(en));
        }
    }
    if let Some(ts) = ext
        .get("thickness_side")
        .and_then(Value::as_str)
        .filter(|s| s.eq_ignore_ascii_case("up"))
    {
        bimc_ext.insert("thickness_side".to_string(), json!(ts.to_ascii_lowercase()));
    }

    // Clear footprint-only roof fields so the record is a clean extrusion roof.
    for k in ["boundary", "openings", "slope", "gable", "gables", "slopes", "overhang", "courtyards"] {
        rec.remove(k);
    }
    rec.insert("extrusion".to_string(), Value::Object(bimc_ext));
    Ok(())
}
