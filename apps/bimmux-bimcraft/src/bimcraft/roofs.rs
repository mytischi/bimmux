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
    if el.get("extrusion").is_some_and(|v| !v.is_null()) {
        unsupported_reasons.push("extrusion roof geometry".to_string());
    }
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
