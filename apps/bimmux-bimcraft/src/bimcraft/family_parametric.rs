use super::family_sketch::*;
use super::helpers::{build_box_mesh_bounds, raw_mesh_bounds, raw_mesh_to_json};
use super::rooms_stairs::{point_in_poly_2d, polygon_area_xy_mm2, signed_area_xy};
use bimmux_ir::expr::eval_arith;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

pub(super) fn extract_sketch_polygon_loops(
    sketch: &[Value],
    vars: &HashMap<String, f64>,
) -> ExtractedSketchLoops {
    type OpenSketchSeg = ([f64; 2], [f64; 2], [String; 2], [String; 2]);
    let mut closed_loops: Vec<PolygonLoop2d> = Vec::new();
    let mut open_segs: Vec<OpenSketchSeg> = Vec::new();
    let mut used_arc_or_circle = false;
    let mut open_or_invalid = false;
    let mut invalid_reasons: Vec<String> = Vec::new();

    for seg in sketch {
        // Elliptical arc / full ellipse: { centre/center: [cx, cy], rx, ry, start_deg?, end_deg?, rotation_deg? }
        // Tessellated to polygon approximation (triggers BIMCRAFT_FORM_CURVE_TESSELLATED on polygon_extrusion).
        if seg.get("rx").is_some() && seg.get("ry").is_some() {
            let c_arr = seg
                .get("centre")
                .or_else(|| seg.get("center"))
                .and_then(Value::as_array);
            if let (Some(c_arr), Some(rx_v), Some(ry_v)) = (c_arr, seg.get("rx"), seg.get("ry")) {
                if c_arr.len() >= 2 {
                    if let (Some(cx), Some(cy), Some(rx), Some(ry)) = (
                        eval_simple_expr(&c_arr[0], vars),
                        eval_simple_expr(&c_arr[1], vars),
                        eval_simple_expr(rx_v, vars),
                        eval_simple_expr(ry_v, vars),
                    ) {
                        if cx.is_finite() && cy.is_finite() && rx.is_finite() && ry.is_finite() && rx > 0.1 && ry > 0.1 {
                            let rot_deg = seg
                                .get("rotation_deg")
                                .or_else(|| seg.get("angle"))
                                .and_then(|v| eval_simple_expr(v, vars))
                                .unwrap_or(0.0);
                            let start_deg = seg
                                .get("start_deg")
                                .or_else(|| seg.get("from"))
                                .and_then(|v| eval_simple_expr(v, vars))
                                .unwrap_or(0.0);
                            let end_deg = seg
                                .get("end_deg")
                                .or_else(|| seg.get("to"))
                                .and_then(|v| eval_simple_expr(v, vars))
                                .unwrap_or(360.0);
                            let span = end_deg - start_deg;
                            if span.abs() > 1e-4 {
                                let (sr, cr) = rot_deg.to_radians().sin_cos();
                                let eval_pt = |deg: f64| -> [f64; 2] {
                                    let r = deg.to_radians();
                                    let lx = rx * r.cos();
                                    let ly = ry * r.sin();
                                    [cx + lx * cr - ly * sr, cy + lx * sr + ly * cr]
                                };
                                let n_steps = ((span.abs() / 15.0).ceil() as usize).clamp(4, 32);
                                if span.abs() >= 359.5 {
                                    let mut pts = Vec::with_capacity(n_steps);
                                    let mut exprs = Vec::with_capacity(n_steps);
                                    for k in 0..n_steps {
                                        let p = eval_pt(start_deg + span * (k as f64 / n_steps as f64));
                                        pts.push(p);
                                        exprs.push([fmt_num_expr(p[0]), fmt_num_expr(p[1])]);
                                    }
                                    match simplify_and_validate_family_loop(
                                        PolygonLoop2d { pts, exprs },
                                        FAMILY_SKETCH_MIN_EDGE_MM,
                                    ) {
                                        Ok(clean_lp) => closed_loops.push(clean_lp),
                                        Err(reason) => {
                                            open_or_invalid = true;
                                            invalid_reasons.push(reason);
                                        }
                                    }
                                } else {
                                    let mut prev = eval_pt(start_deg);
                                    let mut prev_ex = [fmt_num_expr(prev[0]), fmt_num_expr(prev[1])];
                                    for k in 1..=n_steps {
                                        let cur = eval_pt(start_deg + span * (k as f64 / n_steps as f64));
                                        let cur_ex = [fmt_num_expr(cur[0]), fmt_num_expr(cur[1])];
                                        open_segs.push((prev, cur, prev_ex, cur_ex.clone()));
                                        prev = cur;
                                        prev_ex = cur_ex;
                                    }
                                }
                                used_arc_or_circle = true;
                                continue;
                            }
                        }
                    }
                }
            }
            open_or_invalid = true;
            invalid_reasons.push("invalid elliptical arc segment in sketch".to_string());
            continue;
        }

        // Whole circle: { centre/center: [cx, cy], radius: r }
        if let (Some(c_arr), Some(r_val)) = (
            seg.get("centre")
                .or_else(|| seg.get("center"))
                .and_then(Value::as_array),
            seg.get("radius"),
        ) {
            if c_arr.len() >= 2 {
                if let (Some(cx), Some(cy), Some(r)) = (
                    eval_simple_expr(&c_arr[0], vars),
                    eval_simple_expr(&c_arr[1], vars),
                    eval_simple_expr(r_val, vars),
                ) {
                    if r > 0.1 && cx.is_finite() && cy.is_finite() && r.is_finite() {
                        let circle_segs = ((std::f64::consts::TAU * r
                            / (FAMILY_SKETCH_MIN_EDGE_MM * 1.1))
                            .floor() as usize)
                            .clamp(3, 32);
                        let mut pts = Vec::with_capacity(circle_segs);
                        let mut exprs = Vec::with_capacity(circle_segs);
                        for i in 0..circle_segs {
                            let ang =
                                (i as f64) * std::f64::consts::TAU / (circle_segs as f64);
                            let px = cx + r * ang.cos();
                            let py = cy + r * ang.sin();
                            pts.push([px, py]);
                            exprs.push([fmt_num_expr(px), fmt_num_expr(py)]);
                        }
                        match simplify_and_validate_family_loop(
                            PolygonLoop2d { pts, exprs },
                            FAMILY_SKETCH_MIN_EDGE_MM,
                        ) {
                            Ok(clean_lp) => closed_loops.push(clean_lp),
                            Err(reason) => {
                                open_or_invalid = true;
                                invalid_reasons.push(reason);
                            }
                        }
                        used_arc_or_circle = true;
                        continue;
                    }
                }
            }
            open_or_invalid = true;
            invalid_reasons.push("invalid circle segment in sketch".to_string());
            continue;
        }

        let Some(s_arr) = seg.get("start").and_then(Value::as_array) else {
            open_or_invalid = true;
            invalid_reasons.push("sketch segment missing 'start' point".to_string());
            continue;
        };
        let Some(e_arr) = seg.get("end").and_then(Value::as_array) else {
            open_or_invalid = true;
            invalid_reasons.push("sketch segment missing 'end' point".to_string());
            continue;
        };
        if s_arr.len() < 2 || e_arr.len() < 2 {
            open_or_invalid = true;
            invalid_reasons.push("sketch segment endpoint has fewer than 2 coordinates".to_string());
            continue;
        }
        let (Some(su), Some(sv), Some(eu), Some(ev)) = (
            eval_simple_expr(&s_arr[0], vars),
            eval_simple_expr(&s_arr[1], vars),
            eval_simple_expr(&e_arr[0], vars),
            eval_simple_expr(&e_arr[1], vars),
        ) else {
            open_or_invalid = true;
            invalid_reasons.push("sketch segment expression could not be evaluated".to_string());
            continue;
        };
        if !su.is_finite() || !sv.is_finite() || !eu.is_finite() || !ev.is_finite() {
            open_or_invalid = true;
            invalid_reasons.push("sketch segment has non-finite coordinates".to_string());
            continue;
        }

        let s_pt = [su, sv];
        let e_pt = [eu, ev];
        let s_expr = [
            value_to_expr_string(&s_arr[0]).unwrap_or_else(|| fmt_num_expr(su)),
            value_to_expr_string(&s_arr[1]).unwrap_or_else(|| fmt_num_expr(sv)),
        ];
        let e_expr = [
            value_to_expr_string(&e_arr[0]).unwrap_or_else(|| fmt_num_expr(eu)),
            value_to_expr_string(&e_arr[1]).unwrap_or_else(|| fmt_num_expr(ev)),
        ];

        // Arc segment: { start, end, turn/turn_deg: degrees CCW } or { start, end, mid }
        let resolved_turn_deg = seg
            .get("turn")
            .or_else(|| seg.get("turn_deg"))
            .and_then(|v| eval_simple_expr(v, vars))
            .filter(|t| t.is_finite() && t.abs() > 1e-4 && t.abs() < 359.999)
            .or_else(|| {
                let m_arr = seg.get("mid").and_then(Value::as_array)?;
                if m_arr.len() < 2 {
                    return None;
                }
                let mu = eval_simple_expr(&m_arr[0], vars)?;
                let mv = eval_simple_expr(&m_arr[1], vars)?;
                let arc_p = bimmux_geom::fit_arc_2d([su, sv], [mu, mv], [eu, ev])?;
                let deg = arc_p.sweep.to_degrees();
                (deg.is_finite() && deg.abs() > 1e-4 && deg.abs() < 359.999).then_some(deg)
            });
        if let Some(turn_deg) = resolved_turn_deg {
            let dx = eu - su;
            let dy = ev - sv;
            let chord = dx.hypot(dy);
            if chord > 1e-4 {
                let theta = turn_deg.to_radians();
                let half = theta * 0.5;
                let left = [-dy / chord, dx / chord];
                let d_left = if (half.abs() - std::f64::consts::FRAC_PI_2).abs() < 1e-9 {
                    0.0
                } else {
                    (chord * 0.5) / half.tan()
                };
                let cx = (su + eu) * 0.5 + left[0] * d_left;
                let cy = (sv + ev) * 0.5 + left[1] * d_left;
                let r = (su - cx).hypot(sv - cy);
                let a0 = (sv - cy).atan2(su - cx);
                let max_by_len = ((r * theta.abs() / (FAMILY_SKETCH_MIN_EDGE_MM * 1.1)).floor()
                    as usize)
                    .max(1);
                let n_steps = ((turn_deg.abs() / 15.0).ceil() as usize)
                    .clamp(4, 48)
                    .min(max_by_len);
                let mut prev_pt = s_pt;
                let mut prev_ex = s_expr.clone();
                for k in 1..=n_steps {
                    let (cur_pt, cur_ex) = if k == n_steps {
                        (e_pt, e_expr.clone())
                    } else {
                        let a = a0 + theta * (k as f64) / (n_steps as f64);
                        let p = [cx + r * a.cos(), cy + r * a.sin()];
                        (p, [fmt_num_expr(p[0]), fmt_num_expr(p[1])])
                    };
                    open_segs.push((prev_pt, cur_pt, prev_ex, cur_ex.clone()));
                    prev_pt = cur_pt;
                    prev_ex = cur_ex;
                }
                used_arc_or_circle = true;
                continue;
            }
        }

        if (eu - su).hypot(ev - sv) > 1e-4 {
            open_segs.push((s_pt, e_pt, s_expr, e_expr));
        }
    }

    // Chain open segments into closed loops (segments may appear in any order).
    // Prefer exact endpoint matches (<= 1e-3 mm) before fuzzy closing (<= 0.5 mm)
    // so short (< 0.5 mm) segments are still consumed cleanly into the loop before
    // vertex simplification removes edges shorter than Revit's tolerance.
    let mut used = vec![false; open_segs.len()];
    const EXACT_SNAP_TOL: f64 = 1e-3;
    const SNAP_TOL: f64 = 0.5;
    for start_idx in 0..open_segs.len() {
        if used[start_idx] {
            continue;
        }
        used[start_idx] = true;
        let (p0, p1, e0, e1) = open_segs[start_idx].clone();
        let mut pts = vec![p0, p1];
        let mut exprs = vec![e0, e1];
        let mut closed = false;

        loop {
            let tail = pts[pts.len() - 1];
            let head = pts[0];
            let close_dist = (tail[0] - head[0]).hypot(tail[1] - head[1]);
            if pts.len() >= 3 && close_dist <= EXACT_SNAP_TOL {
                pts.pop();
                exprs.pop();
                closed = true;
                break;
            }

            let mut exact_match: Option<(usize, bool, f64)> = None;
            let mut fuzzy_match: Option<(usize, bool, f64)> = None;
            for (j, seg) in open_segs.iter().enumerate() {
                if used[j] {
                    continue;
                }
                let d_fwd = (seg.0[0] - tail[0]).hypot(seg.0[1] - tail[1]);
                if d_fwd <= EXACT_SNAP_TOL && exact_match.is_none_or(|(_, _, bd)| d_fwd < bd) {
                    exact_match = Some((j, false, d_fwd));
                }
                if d_fwd <= SNAP_TOL && fuzzy_match.is_none_or(|(_, _, bd)| d_fwd < bd) {
                    fuzzy_match = Some((j, false, d_fwd));
                }
                let d_rev = (seg.1[0] - tail[0]).hypot(seg.1[1] - tail[1]);
                if d_rev <= EXACT_SNAP_TOL && exact_match.is_none_or(|(_, _, bd)| d_rev < bd) {
                    exact_match = Some((j, true, d_rev));
                }
                if d_rev <= SNAP_TOL && fuzzy_match.is_none_or(|(_, _, bd)| d_rev < bd) {
                    fuzzy_match = Some((j, true, d_rev));
                }
            }

            if let Some((j, rev, _)) = exact_match {
                used[j] = true;
                if rev {
                    pts.push(open_segs[j].0);
                    exprs.push(open_segs[j].2.clone());
                } else {
                    pts.push(open_segs[j].1);
                    exprs.push(open_segs[j].3.clone());
                }
                continue;
            }

            if pts.len() >= 3 && close_dist <= SNAP_TOL {
                pts.pop();
                exprs.pop();
                closed = true;
                break;
            }

            if let Some((j, rev, _)) = fuzzy_match {
                used[j] = true;
                if rev {
                    pts.push(open_segs[j].0);
                    exprs.push(open_segs[j].2.clone());
                } else {
                    pts.push(open_segs[j].1);
                    exprs.push(open_segs[j].3.clone());
                }
            } else {
                break;
            }
        }

        if closed {
            match simplify_and_validate_family_loop(
                PolygonLoop2d { pts, exprs },
                FAMILY_SKETCH_MIN_EDGE_MM,
            ) {
                Ok(clean_lp) => closed_loops.push(clean_lp),
                Err(reason) => {
                    open_or_invalid = true;
                    invalid_reasons.push(reason);
                }
            }
        } else {
            open_or_invalid = true;
            invalid_reasons.push("sketch segments do not form a closed loop".to_string());
        }
    }

    if closed_loops.is_empty() {
        return ExtractedSketchLoops {
            solids: Vec::new(),
            used_arc_or_circle,
            open_or_invalid: true,
            invalid_reasons,
        };
    }

    // Classify loops into outers (even nesting depth) and holes (odd nesting depth)
    let areas: Vec<f64> = closed_loops
        .iter()
        .map(|l| polygon_area_xy_mm2(&l.pts))
        .collect();
    let mut depths: Vec<usize> = vec![0; closed_loops.len()];
    let mut immediate_parent: Vec<Option<usize>> = vec![None; closed_loops.len()];

    for i in 0..closed_loops.len() {
        let probe = closed_loops[i].pts[0];
        let mut best_parent: Option<(usize, f64)> = None;
        for j in 0..closed_loops.len() {
            if i == j || areas[j] <= areas[i] + 1e-3 {
                continue;
            }
            if point_in_poly_2d(probe, &closed_loops[j].pts) {
                depths[i] += 1;
                if best_parent.is_none_or(|(_, ba)| areas[j] < ba) {
                    best_parent = Some((j, areas[j]));
                }
            }
        }
        immediate_parent[i] = best_parent.map(|(p, _)| p);
    }

    let mut outer_to_solid_idx: HashMap<usize, usize> = HashMap::new();
    let mut solids: Vec<PolygonSolid2d> = Vec::new();

    for (i, lp) in closed_loops.iter().enumerate() {
        if depths[i].is_multiple_of(2) {
            let mut pts = lp.pts.clone();
            let mut exprs = lp.exprs.clone();
            if signed_area_xy(&pts) < 0.0 {
                pts.reverse();
                exprs.reverse();
            }
            outer_to_solid_idx.insert(i, solids.len());
            solids.push(PolygonSolid2d {
                outer: PolygonLoop2d { pts, exprs },
                holes: Vec::new(),
            });
        }
    }
    for (i, lp) in closed_loops.iter().enumerate() {
        if depths[i] % 2 == 1 {
            if let Some(p_idx) = immediate_parent[i] {
                if let Some(&s_idx) = outer_to_solid_idx.get(&p_idx) {
                    let mut pts = lp.pts.clone();
                    let mut exprs = lp.exprs.clone();
                    if signed_area_xy(&pts) > 0.0 {
                        pts.reverse();
                        exprs.reverse();
                    }
                    solids[s_idx].holes.push(PolygonLoop2d { pts, exprs });
                }
            }
        }
    }

    ExtractedSketchLoops {
        solids,
        used_arc_or_circle,
        open_or_invalid,
        invalid_reasons,
    }
}

pub(super) fn build_polygon_extrusion_raw_mesh_in_frame(
    solid: &PolygonSolid2d,
    frame: &RefPlaneFrame,
    from_v: f64,
    to_v: f64,
) -> Option<bimmux_geom::RawMesh> {
    let holes: Vec<Vec<[f64; 2]>> = solid.holes.iter().map(|h| h.pts.clone()).collect();
    let (verts_uvw, idx) =
        bimmux_geom::extruded_polygon_prism_with_holes(&solid.outer.pts, &holes, from_v, to_v)?;
    let verts_xyz: Vec<[f64; 3]> = verts_uvw
        .into_iter()
        .map(|[u, v, w]| frame.point(u, v, w))
        .collect();
    Some((verts_xyz, idx))
}

pub(super) fn eval_form_meshes_for_vars(
    form: &Value,
    plane_frames: &HashMap<String, RefPlaneFrame>,
    vars: &HashMap<String, f64>,
) -> Vec<bimmux_geom::RawMesh> {
    if detect_unsupported_form_reason(form).is_some() {
        return Vec::new();
    }
    let (sketch_opt, from_val, to_val) = normalize_bimc_form_sketch_and_bounds(form);
    let Some(sketch) = sketch_opt else {
        return Vec::new();
    };
    let Some((frame, _)) = resolve_form_plane_frame(form, plane_frames) else {
        return Vec::new();
    };
    let (Some(from_v), Some(to_v)) = (
        eval_simple_expr(&from_val, vars),
        eval_simple_expr(&to_val, vars),
    ) else {
        return Vec::new();
    };
    if !from_v.is_finite() || !to_v.is_finite() || (to_v - from_v).abs() < 0.1 {
        return Vec::new();
    }

    if let Some(top_arr) = form
        .get("top")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
    {
        if let (Some((_, bot_eval)), Some((_, top_eval))) = (
            extract_bimc_sketch_curves(&sketch, vars),
            extract_bimc_sketch_curves(top_arr, vars),
        ) {
            if frame.is_datum {
                if let Some(m) = bimmux_geom::build_blend_prism_mesh(
                    &bot_eval,
                    &top_eval,
                    frame.axis.as_str(),
                    from_v,
                    to_v,
                ) {
                    return vec![m];
                }
            } else if let Some((verts_xy, idx)) = bimmux_geom::build_blend_prism_mesh(
                &bot_eval,
                &top_eval,
                "xy",
                from_v,
                to_v,
            ) {
                let verts = verts_xy
                    .into_iter()
                    .map(|[u, v, w]| frame.point(u, v, w))
                    .collect();
                return vec![(verts, idx)];
            }
        }
        return Vec::new();
    }

    let extracted = extract_sketch_polygon_loops(&sketch, vars);
    let mut out = Vec::with_capacity(extracted.solids.len());
    for solid in &extracted.solids {
        if let Some(m) = build_polygon_extrusion_raw_mesh_in_frame(solid, &frame, from_v, to_v) {
            out.push(m);
        }
    }
    out
}

pub(super) fn value_to_expr_string(val: &Value) -> Option<String> {
    if let Some(n) = val.as_f64() {
        if !n.is_finite() {
            return None;
        }
        if (n - n.round()).abs() < 1e-6 {
            Some(format!("{}", n.round() as i64))
        } else {
            let s = format!("{:.4}", n);
            Some(s.trim_end_matches('0').trim_end_matches('.').to_string())
        }
    } else {
        val.as_str().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
    }
}

pub(super) fn negate_expr(expr: &str) -> String {
    let t = expr.trim();
    if t == "0" || t == "0.0" || t == "-0" || t == "-0.0" {
        "0".to_string()
    } else if let Ok(n) = t.parse::<f64>() {
        let neg = -n;
        if (neg - neg.round()).abs() < 1e-6 {
            format!("{}", neg.round() as i64)
        } else {
            format!("{}", neg)
        }
    } else {
        format!("-({})", t)
    }
}

pub(super) fn extract_plane_axes(fam_val: &Value) -> HashMap<String, PlaneAxis> {
    let mut map = HashMap::new();
    if let Some(planes) = fam_val.get("planes").and_then(Value::as_array) {
        for p in planes {
            let Some(guid) = p.get("guid").and_then(Value::as_str) else {
                continue;
            };
            let axis = match p.get("reference").and_then(Value::as_str).unwrap_or("") {
                "bottom" | "top" => PlaneAxis::Xy,
                "center_front_back" | "front" | "back" => PlaneAxis::Xz,
                "center_left_right" | "left" | "right" => PlaneAxis::Yz,
                _ => {
                    if p.get("level").and_then(Value::as_bool).unwrap_or(false) {
                        PlaneAxis::Xy
                    } else if let (Some(s), Some(e), Some(u)) = (
                        p.get("start").and_then(Value::as_array),
                        p.get("end").and_then(Value::as_array),
                        p.get("up").and_then(Value::as_array),
                    ) {
                        if s.len() == 3 && e.len() == 3 && u.len() == 3 {
                            let dx = e[0].as_f64().unwrap_or(0.0) - s[0].as_f64().unwrap_or(0.0);
                            let dy = e[1].as_f64().unwrap_or(0.0) - s[1].as_f64().unwrap_or(0.0);
                            let dz = e[2].as_f64().unwrap_or(0.0) - s[2].as_f64().unwrap_or(0.0);
                            let ux = u[0].as_f64().unwrap_or(0.0);
                            let uy = u[1].as_f64().unwrap_or(0.0);
                            let uz = u[2].as_f64().unwrap_or(0.0);
                            let nx = (dy * uz - dz * uy).abs();
                            let ny = (dz * ux - dx * uz).abs();
                            let nz = (dx * uy - dy * ux).abs();
                            if nz >= nx && nz >= ny {
                                PlaneAxis::Xy
                            } else if ny >= nx {
                                PlaneAxis::Xz
                            } else {
                                PlaneAxis::Yz
                            }
                        } else {
                            PlaneAxis::Xy
                        }
                    } else {
                        PlaneAxis::Xy
                    }
                }
            };
            map.insert(guid.to_string(), axis);
        }
    }
    map
}

pub(super) fn extract_rect_uv_exprs(
    sketch: &[Value],
    vars: &HashMap<String, f64>,
) -> Option<(String, String, String, String)> {
    if sketch.len() != 4 {
        return None;
    }
    let mut u_vals: Vec<(f64, String)> = Vec::new();
    let mut v_vals: Vec<(f64, String)> = Vec::new();

    for seg in sketch {
        if seg.get("arc").is_some()
            || seg.get("radius").is_some()
            || seg.get("centre").is_some()
            || seg
                .get("turn")
                .and_then(Value::as_f64)
                .is_some_and(|t| t.abs() > 1e-6)
            || seg.get("axis").and_then(Value::as_bool).unwrap_or(false)
        {
            return None;
        }
        let s = seg.get("start")?.as_array()?;
        let e = seg.get("end")?.as_array()?;
        if s.len() < 2 || e.len() < 2 {
            return None;
        }
        let su = eval_simple_expr(&s[0], vars)?;
        let sv = eval_simple_expr(&s[1], vars)?;
        let eu = eval_simple_expr(&e[0], vars)?;
        let ev = eval_simple_expr(&e[1], vars)?;
        // Must be axis-aligned in sketch UV
        if (eu - su).abs() > 0.2 && (ev - sv).abs() > 0.2 {
            return None;
        }
        let su_str = value_to_expr_string(&s[0])?;
        let sv_str = value_to_expr_string(&s[1])?;
        let eu_str = value_to_expr_string(&e[0])?;
        let ev_str = value_to_expr_string(&e[1])?;

        for (uv, us) in [(su, su_str), (eu, eu_str)] {
            if !u_vals.iter().any(|(x, _)| (x - uv).abs() < 0.2) {
                u_vals.push((uv, us));
            }
        }
        for (vv, vs) in [(sv, sv_str), (ev, ev_str)] {
            if !v_vals.iter().any(|(y, _)| (y - vv).abs() < 0.2) {
                v_vals.push((vv, vs));
            }
        }
    }

    if u_vals.len() != 2 || v_vals.len() != 2 {
        return None;
    }
    u_vals.sort_by(|a, b| a.0.total_cmp(&b.0));
    v_vals.sort_by(|a, b| a.0.total_cmp(&b.0));
    if (u_vals[1].0 - u_vals[0].0) < 0.5 || (v_vals[1].0 - v_vals[0].0) < 0.5 {
        return None;
    }
    Some((
        u_vals[0].1.clone(),
        u_vals[1].1.clone(),
        v_vals[0].1.clone(),
        v_vals[1].1.clone(),
    ))
}

pub(super) fn eval_form_box_for_vars(
    form: &Value,
    plane_axes: &HashMap<String, PlaneAxis>,
    vars: &HashMap<String, f64>,
) -> Option<[f64; 6]> {
    let sketch = form.get("sketch")?.as_array()?;
    let axis = resolve_form_plane_axis(form, plane_axes)?;
    let from_v = eval_simple_expr(form.get("from")?, vars)?;
    let to_v = eval_simple_expr(form.get("to")?, vars)?;

    let mut min_u = f64::INFINITY;
    let mut max_u = f64::NEG_INFINITY;
    let mut min_v = f64::INFINITY;
    let mut max_v = f64::NEG_INFINITY;
    for seg in sketch {
        for key in ["start", "end"] {
            if let Some(arr) = seg.get(key).and_then(Value::as_array) {
                if arr.len() >= 2 {
                    if let (Some(u), Some(v)) = (eval_simple_expr(&arr[0], vars), eval_simple_expr(&arr[1], vars)) {
                        min_u = min_u.min(u);
                        max_u = max_u.max(u);
                        min_v = min_v.min(v);
                        max_v = max_v.max(v);
                    }
                }
            }
        }
    }
    if !min_u.is_finite() || !min_v.is_finite() {
        return None;
    }
    let (x0, x1, y0, y1, z0, z1) = match axis {
        PlaneAxis::Xy => (min_u, max_u, min_v, max_v, from_v.min(to_v), from_v.max(to_v)),
        PlaneAxis::Xz => (min_u, max_u, (-to_v).min(-from_v), (-to_v).max(-from_v), min_v, max_v),
        PlaneAxis::Yz => (from_v.min(to_v), from_v.max(to_v), min_u, max_u, min_v, max_v),
    };
    Some([x0, x1, y0, y1, z0, z1])
}

pub(super) fn boxes_overlap(a: &[f64; 6], b: &[f64; 6]) -> bool {
    let eps = 0.1;
    (a[1] - b[0]) > eps
        && (b[1] - a[0]) > eps
        && (a[3] - b[2]) > eps
        && (b[3] - a[2]) > eps
        && (a[5] - b[4]) > eps
        && (b[5] - a[4]) > eps
}

pub(super) fn infer_form_subcategory(
    bc_cat: &str,
    mat_param: Option<&str>,
    mat_name: Option<&str>,
) -> Option<&'static str> {
    if bc_cat != "door" && bc_cat != "window" {
        return None;
    }
    if let Some(mn) = mat_name {
        if mn.to_ascii_lowercase().contains("glass") {
            return Some("glass");
        }
    }
    if let Some(mp) = mat_param {
        let low = mp.to_ascii_lowercase();
        if low.contains("frame") {
            return Some("frame");
        }
        if low.contains("leaf") || low.contains("panel") {
            return Some("panel");
        }
        if low.contains("glass") || low.contains("glaz") {
            return Some("glass");
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
pub(super) fn extract_parametric_family_spec(
    fam_name: &str,
    fam_key: &str,
    fam_val: &Value,
    bc_cat: &str,
    default_vars: &HashMap<String, f64>,
    material_param_names: &HashSet<String>,
    guid_to_name: &HashMap<String, String>,
    diagnostics_out: &mut Vec<Value>,
) -> Option<Value> {
    let forms_arr = fam_val.get("forms").and_then(Value::as_array)?;
    if forms_arr.is_empty() {
        return None;
    }

    let plane_axes = extract_plane_axes(fam_val);
    let plane_frames = extract_plane_frames(fam_val);
    let mut used_custom_planes: BTreeMap<String, Value> = BTreeMap::new();
    let mut forms_out: Vec<Value> = Vec::with_capacity(forms_arr.len());
    let mut prior_solids: Vec<(String, [f64; 6])> = Vec::new();
    let mut had_non_mesh_forms = false;
    let mut dropped_reasons: Vec<String> = Vec::new();

    for (idx, form) in forms_arr.iter().enumerate() {
        let form_id = format!("form_{}", idx);
        let is_void = form.get("void").and_then(Value::as_bool).unwrap_or(false);
        let void_cuts = if is_void {
            form.get("cuts")
                .and_then(Value::as_str)
                .filter(|s| matches!(*s, "both" | "host" | "forms"))
        } else {
            None
        };

        if let Some(reason) = detect_unsupported_form_reason(form) {
            had_non_mesh_forms = true;
            dropped_reasons.push(format!("{}: unsupported '{}' geometry", form_id, reason));
            diagnostics_out.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": "BIMCRAFT_UNSUPPORTED_FAMILY_FORM",
                "message": format!(
                    "Family '{}' form '{}' uses unsupported '{}' geometry; skipped exact parametric/baked extrusion instead of substituting a bounding box.",
                    fam_name, form_id, reason
                ),
                "metrics": { "family": fam_name, "form_id": form_id, "unsupported_kind": reason }
            }));
            continue;
        }

        // Mesh-only imported forms have no sketch and are handled by `extract_form_triangle_meshes`.
        let (sketch_owned, from_val, to_val) = normalize_bimc_form_sketch_and_bounds(form);
        let has_mesh_only = form
            .get("mesh")
            .and_then(Value::as_array)
            .is_some_and(|a| !a.is_empty())
            && sketch_owned.is_none();
        if has_mesh_only {
            continue;
        }
        had_non_mesh_forms = true;

        let Some((frame, custom_plane_guid)) = resolve_form_plane_frame(form, &plane_frames) else {
            dropped_reasons.push(format!("{}: unsupported host plane/line", form_id));
            diagnostics_out.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": "BIMCRAFT_UNSUPPORTED_FAMILY_FORM",
                "message": format!(
                    "Family '{}' form '{}' is hosted on an unsupported work plane/line.",
                    fam_name, form_id
                ),
                "metrics": { "family": fam_name, "form_id": form_id, "unsupported_kind": "host_plane" }
            }));
            continue;
        };
        let axis = frame.axis;
        if let (Some(cpg), Some(rp)) = (&custom_plane_guid, &frame.raw_plane) {
            used_custom_planes.entry(cpg.clone()).or_insert_with(|| rp.clone());
        }

        let raw_mat = form
            .get("material")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let (mat_param, mat_name) = match raw_mat {
            Some(m) if material_param_names.contains(m) => (Some(m.to_string()), None),
            Some(m) => {
                let resolved = guid_to_name.get(m).cloned().unwrap_or_else(|| m.to_string());
                (None, Some(resolved))
            }
            None => (None, None),
        };
        let subcat = infer_form_subcategory(bc_cat, mat_param.as_deref(), mat_name.as_deref());
        let visible_expr = form
            .get("visible")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let sketch = sketch_owned.as_deref();
        let top_sketch = form
            .get("top")
            .and_then(Value::as_array)
            .filter(|a| !a.is_empty());
        let from_str = value_to_expr_string(&from_val);
        let to_str = value_to_expr_string(&to_val);

        // Blend form (`sketch` at `from` lofted to `top` at `to`)
        if let Some(top_sk) = top_sketch {
            if let (Some(bot_sk), Some(f_expr), Some(t_expr), Some(from_v), Some(to_v)) = (
                sketch,
                from_str,
                to_str,
                eval_simple_expr(&from_val, default_vars),
                eval_simple_expr(&to_val, default_vars),
            ) {
                if let (Some((bot_json, bot_eval)), Some((top_json, top_eval))) = (
                    extract_bimc_sketch_curves(bot_sk, default_vars),
                    extract_bimc_sketch_curves(top_sk, default_vars),
                ) {
                    let raw_mesh_opt = if frame.is_datum {
                        bimmux_geom::build_blend_prism_mesh(
                            &bot_eval,
                            &top_eval,
                            axis.as_str(),
                            from_v,
                            to_v,
                        )
                    } else {
                        bimmux_geom::build_blend_prism_mesh(
                            &bot_eval,
                            &top_eval,
                            "xy",
                            from_v,
                            to_v,
                        )
                        .map(|(vs, idx)| {
                            (
                                vs.into_iter().map(|[u, v, w]| frame.point(u, v, w)).collect(),
                                idx,
                            )
                        })
                    };
                    if let Some(raw_mesh) = raw_mesh_opt {
                        let mut cuts_ids: Vec<String> = Vec::new();
                        if let Some(m_bb) = raw_mesh_bounds(&raw_mesh) {
                            if is_void {
                                for (sid, sb) in &prior_solids {
                                    if boxes_overlap(&m_bb, sb) {
                                        cuts_ids.push(sid.clone());
                                    }
                                }
                            } else {
                                prior_solids.push((form_id.clone(), m_bb));
                            }
                        }

                        let mut fo = Map::new();
                        fo.insert("id".to_string(), json!(form_id));
                        fo.insert("kind".to_string(), json!("blend"));
                        fo.insert("is_void".to_string(), json!(is_void));
                        if let Some(vc) = void_cuts {
                            fo.insert("cuts".to_string(), json!(vc));
                        }
                        if !cuts_ids.is_empty() {
                            fo.insert("cuts_form_ids".to_string(), json!(cuts_ids));
                        }
                        fo.insert("plane".to_string(), json!(axis.as_str()));
                        if let Some(ref cpg) = custom_plane_guid {
                            fo.insert("host_plane".to_string(), json!(cpg));
                        }
                        fo.insert("bottom_curves".to_string(), Value::Array(bot_json));
                        fo.insert("top_curves".to_string(), Value::Array(top_json));
                        fo.insert("from".to_string(), json!(f_expr));
                        fo.insert("to".to_string(), json!(t_expr));
                        if let Some(vis) = visible_expr {
                            fo.insert("visible".to_string(), json!(vis));
                        }
                        if let Some(mp) = mat_param {
                            fo.insert("material_param".to_string(), json!(mp));
                        }
                        if let Some(mn) = mat_name {
                            fo.insert("material".to_string(), json!(mn));
                        }
                        if let Some(sc) = subcat {
                            fo.insert("subcategory".to_string(), json!(sc));
                        }
                        fo.insert("fallback_mesh".to_string(), raw_mesh_to_json(&raw_mesh));
                        forms_out.push(Value::Object(fo));
                        continue;
                    }
                }
            }
            dropped_reasons.push(format!(
                "{}: blend contours or from/to bounds could not be extracted",
                form_id
            ));
            diagnostics_out.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": "BIMCRAFT_UNSUPPORTED_FAMILY_FORM",
                "message": format!(
                    "Family '{}' form '{}' is a 'blend' whose bottom/top contours or from/to bounds could not be extracted into closed parallel loops; skipped instead of substituting a bounding box.",
                    fam_name, form_id
                ),
                "metrics": { "family": fam_name, "form_id": form_id, "unsupported_kind": "blend" }
            }));
            continue;
        }

        let rect_uv = if frame.is_datum {
            sketch.and_then(|sk| extract_rect_uv_exprs(sk, default_vars))
        } else {
            None
        };
        let eval_bbox = eval_form_box_for_vars(form, &plane_axes, default_vars);

        if let (Some((u0, u1, v0, v1)), Some(f_expr), Some(t_expr)) =
            (rect_uv, from_str.clone(), to_str.clone())
        {
            let mut cuts_ids: Vec<String> = Vec::new();
            if is_void {
                if let Some(vb) = eval_bbox {
                    for (sid, sb) in &prior_solids {
                        if boxes_overlap(&vb, sb) {
                            cuts_ids.push(sid.clone());
                        }
                    }
                }
            } else if let Some(sb) = eval_bbox {
                prior_solids.push((form_id.clone(), sb));
            }

            let (mut x0, mut x1, mut y0, mut y1, mut z0, mut z1) = match axis {
                PlaneAxis::Xy => (u0, u1, v0, v1, f_expr, t_expr),
                PlaneAxis::Xz => (u0, u1, negate_expr(&t_expr), negate_expr(&f_expr), v0, v1),
                PlaneAxis::Yz => (f_expr, t_expr, u0, u1, v0, v1),
            };

            // Ensure min < max ordering under default values
            if let (Some(a), Some(b)) = (
                eval_simple_expr(&Value::String(x0.clone()), default_vars),
                eval_simple_expr(&Value::String(x1.clone()), default_vars),
            ) {
                if a > b {
                    std::mem::swap(&mut x0, &mut x1);
                }
            }
            if let (Some(a), Some(b)) = (
                eval_simple_expr(&Value::String(y0.clone()), default_vars),
                eval_simple_expr(&Value::String(y1.clone()), default_vars),
            ) {
                if a > b {
                    std::mem::swap(&mut y0, &mut y1);
                }
            }
            if let (Some(a), Some(b)) = (
                eval_simple_expr(&Value::String(z0.clone()), default_vars),
                eval_simple_expr(&Value::String(z1.clone()), default_vars),
            ) {
                if a > b {
                    std::mem::swap(&mut z0, &mut z1);
                }
            }

            let mut fo = Map::new();
            fo.insert("id".to_string(), json!(form_id));
            fo.insert("kind".to_string(), json!("box_extrusion"));
            fo.insert("is_void".to_string(), json!(is_void));
            if let Some(vc) = void_cuts {
                fo.insert("cuts".to_string(), json!(vc));
            }
            if !cuts_ids.is_empty() {
                fo.insert("cuts_form_ids".to_string(), json!(cuts_ids));
            }
            fo.insert("x0".to_string(), json!(x0));
            fo.insert("x1".to_string(), json!(x1));
            fo.insert("y0".to_string(), json!(y0));
            fo.insert("y1".to_string(), json!(y1));
            fo.insert("z0".to_string(), json!(z0));
            fo.insert("z1".to_string(), json!(z1));
            if let Some(vis) = visible_expr {
                fo.insert("visible".to_string(), json!(vis));
            }
            if let Some(mp) = mat_param {
                fo.insert("material_param".to_string(), json!(mp));
            }
            if let Some(mn) = mat_name {
                fo.insert("material".to_string(), json!(mn));
            }
            if let Some(sc) = subcat {
                fo.insert("subcategory".to_string(), json!(sc));
            }
            if let Some(bb) = eval_bbox {
                fo.insert(
                    "fallback_mesh".to_string(),
                    build_box_mesh_bounds(bb[0], bb[1], bb[2], bb[3], bb[4], bb[5]),
                );
            }
            forms_out.push(Value::Object(fo));
        } else if let (Some(sk), Some(f_expr), Some(t_expr), Some(from_v), Some(to_v)) = (
            sketch,
            from_str,
            to_str,
            eval_simple_expr(&from_val, default_vars),
            eval_simple_expr(&to_val, default_vars),
        ) {
            let extracted = extract_sketch_polygon_loops(sk, default_vars);
            let exact_curve_loops = extract_bimc_sketch_curve_loops(sk, default_vars);
            let exact_curves = extract_bimc_sketch_curves(sk, default_vars).map(|(jc, _)| jc);
            let lossless_curves_preserved = exact_curve_loops.as_ref().is_some_and(|cl| {
                cl.all_lines_and_arcs
                    && cl.all_segments_chained
                    && !cl.solids.is_empty()
                    && cl.solids.len() == extracted.solids.len()
            });
            if extracted.used_arc_or_circle && !lossless_curves_preserved {
                diagnostics_out.push(json!({
                    "filter": "bimmux-bimcraft",
                    "level": "warn",
                    "code": "BIMCRAFT_FORM_CURVE_TESSELLATED",
                    "message": format!(
                        "Family '{}' form '{}' contains unsupported curved sketch segments that could not be preserved as lossless line/arc loops; tessellated to a polygon_extrusion approximation.",
                        fam_name, form_id
                    ),
                    "metrics": { "family": fam_name, "form_id": form_id }
                }));
            }
            if extracted.solids.is_empty() || (to_v - from_v).abs() < 0.1 {
                let detail = if (to_v - from_v).abs() < 0.1 {
                    "extrusion depth is less than 0.1 mm".to_string()
                } else if !extracted.invalid_reasons.is_empty() {
                    extracted.invalid_reasons.join(", ")
                } else {
                    "sketch could not be extracted into a closed extrusion polygon".to_string()
                };
                dropped_reasons.push(format!("{}: {}", form_id, detail));
                diagnostics_out.push(json!({
                    "filter": "bimmux-bimcraft",
                    "level": "warn",
                    "code": "BIMCRAFT_UNSUPPORTED_FAMILY_FORM",
                    "message": format!(
                        "Family '{}' form '{}' sketch could not be extracted into a closed extrusion polygon ({}); skipped instead of substituting a bounding box.",
                        fam_name, form_id, detail
                    ),
                    "metrics": { "family": fam_name, "form_id": form_id, "unsupported_kind": "invalid_sketch", "reason": detail }
                }));
                continue;
            }
            if extracted.open_or_invalid {
                diagnostics_out.push(json!({
                    "filter": "bimmux-bimcraft",
                    "level": "warn",
                    "code": "BIMCRAFT_UNSUPPORTED_FAMILY_FORM",
                    "message": format!(
                        "Family '{}' form '{}' contained unclosed or invalid sketch segments that were ignored.",
                        fam_name, form_id
                    ),
                    "metrics": { "family": fam_name, "form_id": form_id, "unsupported_kind": "partial_sketch" }
                }));
            }

            let multi = extracted.solids.len() > 1;
            let mut matched_curve_solids: Vec<Option<usize>> = vec![None; extracted.solids.len()];
            if let Some(ref cl) = exact_curve_loops {
                if cl.all_lines_and_arcs && cl.all_segments_chained && cl.solids.len() == extracted.solids.len() {
                    let mut used_cs = vec![false; cl.solids.len()];
                    for (s_idx, solid) in extracted.solids.iter().enumerate() {
                        let s_area = polygon_area_xy_mm2(&solid.outer.pts);
                        let s_cx = solid.outer.pts.iter().map(|p| p[0]).sum::<f64>()
                            / (solid.outer.pts.len().max(1) as f64);
                        let s_cy = solid.outer.pts.iter().map(|p| p[1]).sum::<f64>()
                            / (solid.outer.pts.len().max(1) as f64);
                        let mut best: Option<(usize, f64)> = None;
                        for (c_idx, cs) in cl.solids.iter().enumerate() {
                            if used_cs[c_idx] {
                                continue;
                            }
                            let c_area = polygon_area_xy_mm2(&cs.outer_sampled);
                            let c_cx = cs.outer_sampled.iter().map(|p| p[0]).sum::<f64>()
                                / (cs.outer_sampled.len().max(1) as f64);
                            let c_cy = cs.outer_sampled.iter().map(|p| p[1]).sum::<f64>()
                                / (cs.outer_sampled.len().max(1) as f64);
                            let score = (c_cx - s_cx).hypot(c_cy - s_cy)
                                + (c_area - s_area).abs() / (s_area.max(1.0));
                            if best.is_none_or(|(_, bs)| score < bs) {
                                best = Some((c_idx, score));
                            }
                        }
                        if let Some((c_idx, _)) = best {
                            used_cs[c_idx] = true;
                            matched_curve_solids[s_idx] = Some(c_idx);
                        }
                    }
                }
            }

            for (s_idx, solid) in extracted.solids.iter().enumerate() {
                let Some(raw_mesh) =
                    build_polygon_extrusion_raw_mesh_in_frame(solid, &frame, from_v, to_v)
                else {
                    dropped_reasons.push(format!(
                        "{}: polygon extrusion mesh triangulation failed",
                        form_id
                    ));
                    diagnostics_out.push(json!({
                        "filter": "bimmux-bimcraft",
                        "level": "warn",
                        "code": "BIMCRAFT_UNSUPPORTED_FAMILY_FORM",
                        "message": format!(
                            "Family '{}' form '{}' polygon extrusion could not be triangulated into a valid solid mesh.",
                            fam_name, form_id
                        ),
                        "metrics": { "family": fam_name, "form_id": form_id, "unsupported_kind": "triangulation_failed" }
                    }));
                    continue;
                };
                let sub_id = if multi {
                    format!("{}_{}", form_id, s_idx)
                } else {
                    form_id.clone()
                };
                let mut cuts_ids: Vec<String> = Vec::new();
                if let Some(m_bb) = raw_mesh_bounds(&raw_mesh) {
                    if is_void {
                        for (sid, sb) in &prior_solids {
                            if boxes_overlap(&m_bb, sb) {
                                cuts_ids.push(sid.clone());
                            }
                        }
                    } else {
                        prior_solids.push((sub_id.clone(), m_bb));
                    }
                }

                let profile_json: Vec<Value> = solid
                    .outer
                    .exprs
                    .iter()
                    .map(|p| json!([p[0], p[1]]))
                    .collect();

                let mut fo = Map::new();
                fo.insert("id".to_string(), json!(sub_id));
                fo.insert("kind".to_string(), json!("polygon_extrusion"));
                fo.insert("is_void".to_string(), json!(is_void));
                if let Some(vc) = void_cuts {
                    fo.insert("cuts".to_string(), json!(vc));
                }
                if !cuts_ids.is_empty() {
                    fo.insert("cuts_form_ids".to_string(), json!(cuts_ids));
                }
                fo.insert("plane".to_string(), json!(axis.as_str()));
                if let Some(ref cpg) = custom_plane_guid {
                    fo.insert("host_plane".to_string(), json!(cpg));
                }
                fo.insert("profile".to_string(), Value::Array(profile_json));
                if !solid.holes.is_empty() {
                    let holes_json: Vec<Value> = solid
                        .holes
                        .iter()
                        .map(|h| {
                            Value::Array(
                                h.exprs.iter().map(|p| json!([p[0], p[1]])).collect(),
                            )
                        })
                        .collect();
                    fo.insert("holes".to_string(), Value::Array(holes_json));
                }
                if let (Some(ref cl), Some(c_idx)) = (&exact_curve_loops, matched_curve_solids[s_idx]) {
                    let cs = &cl.solids[c_idx];
                    if extracted.used_arc_or_circle || multi || custom_plane_guid.is_some() {
                        fo.insert("curves".to_string(), Value::Array(cs.outer_curves.clone()));
                        if !cs.void_loops.is_empty() {
                            let vl_json: Vec<Value> = cs
                                .void_loops
                                .iter()
                                .map(|vl| Value::Array(vl.clone()))
                                .collect();
                            fo.insert("void_loops".to_string(), Value::Array(vl_json));
                        }
                    }
                } else if !extracted.used_arc_or_circle {
                    // Only attach fallback `exact_curves` for straight-line multi-solid / custom-plane
                    // sketches; never attach raw un-chained or non-circular curves when
                    // `BIMCRAFT_FORM_CURVE_TESSELLATED` was emitted.
                    if let Some(ref curves_arr) = exact_curves {
                        if s_idx == 0 {
                            if multi || custom_plane_guid.is_some() {
                                fo.insert("curves".to_string(), Value::Array(curves_arr.clone()));
                            }
                        } else {
                            fo.insert(
                                "curves_merged_into".to_string(),
                                json!(format!("{}_0", form_id)),
                            );
                        }
                    }
                }
                fo.insert("from".to_string(), json!(f_expr));
                fo.insert("to".to_string(), json!(t_expr));
                if let Some(vis) = visible_expr {
                    fo.insert("visible".to_string(), json!(vis));
                }
                if let Some(mp) = &mat_param {
                    fo.insert("material_param".to_string(), json!(mp));
                }
                if let Some(mn) = &mat_name {
                    fo.insert("material".to_string(), json!(mn));
                }
                if let Some(sc) = subcat {
                    fo.insert("subcategory".to_string(), json!(sc));
                }
                fo.insert("fallback_mesh".to_string(), raw_mesh_to_json(&raw_mesh));
                forms_out.push(Value::Object(fo));
            }
        } else {
            dropped_reasons.push(format!("{}: missing valid sketch or from/to bounds", form_id));
            diagnostics_out.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": "BIMCRAFT_UNSUPPORTED_FAMILY_FORM",
                "message": format!(
                    "Family '{}' form '{}' is missing a valid sketch or from/to extrusion bounds; skipped instead of substituting a bounding box.",
                    fam_name, form_id
                ),
                "metrics": { "family": fam_name, "form_id": form_id, "unsupported_kind": "missing_sketch_or_bounds" }
            }));
        }
    }

    if had_non_mesh_forms && !dropped_reasons.is_empty() {
        let reason = dropped_reasons.join("; ");
        let dropped_entire = forms_out.is_empty();
        diagnostics_out.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_FAMILY_PARAMETRIC_DROPPED",
            "message": if dropped_entire {
                format!(
                    "Family '{}' ({}) parametric geometry could not be converted ({}); dropped parametric block.",
                    fam_name, fam_key, reason
                )
            } else {
                format!(
                    "Family '{}' ({}) had parametric form(s) that could not be converted ({}).",
                    fam_name, fam_key, reason
                )
            },
            "metrics": {
                "family_name": fam_name,
                "family_key": fam_key,
                "reason": reason,
                "dropped_entire_parametric": dropped_entire
            }
        }));
    }

    if forms_out.is_empty() {
        return None;
    }

    // Preserve parametric 2D symbolic curves (exact formulas for flexing Door swings, arcs, dots, circles)
    let param_syms = crate::symbols_2d::extract_parametric_symbols_2d(fam_val);

    let mut spec = Map::new();
    spec.insert("forms".to_string(), Value::Array(forms_out));
    if !used_custom_planes.is_empty() {
        spec.insert(
            "planes".to_string(),
            Value::Array(used_custom_planes.into_values().collect()),
        );
    }
    if !param_syms.is_empty() {
        spec.insert("symbols_2d".to_string(), Value::Array(param_syms));
    }
    spec.insert("flex_tolerance_mm".to_string(), json!(5.0));
    Some(Value::Object(spec))
}

pub(super) fn eval_simple_expr(val: &Value, vars: &HashMap<String, f64>) -> Option<f64> {
    if let Some(n) = val.as_f64() {
        return Some(n);
    }
    let expr = val.as_str()?.trim();
    if let Ok(n) = expr.parse::<f64>() {
        return Some(n);
    }
    // Lightweight recursive-descent evaluator for BIMCraft starter formulas like
    // "-Width / 2 + Frame Width" or "Width - 2 * Frame Width".
    let mut replaced = expr.to_string();
    // Sort variable names longest-first to avoid partial matches ("Width" inside "Frame Width").
    let mut names: Vec<(&String, &f64)> = vars.iter().collect();
    names.sort_by_key(|a| std::cmp::Reverse(a.0.len()));
    for (k, v) in names {
        if replaced.contains(k.as_str()) {
            replaced = replaced.replace(k.as_str(), &format!("({:.6})", v));
        }
    }
    eval_arith(&replaced)
}
