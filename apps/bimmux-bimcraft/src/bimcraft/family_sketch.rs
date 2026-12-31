use super::family_parametric::{eval_simple_expr, negate_expr, value_to_expr_string};
use super::rooms_stairs::{point_in_poly_2d, polygon_area_xy_mm2, signed_area_xy};
use super::wall_profile::{cross_2d, loop_self_intersects_2d};
use serde_json::{json, Map, Value};
use std::collections::HashMap;

pub(super) const BIMC_PLANE_REF_LEVEL: &str = "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1";
pub(super) const BIMC_PLANE_FRONT_BACK: &str = "9e3c0a10-1f0b-4d8c-8a5e-0000000000a2";
pub(super) const BIMC_PLANE_LEFT_RIGHT: &str = "9e3c0a10-1f0b-4d8c-8a5e-0000000000a3";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PlaneAxis {
    Xy,
    Xz,
    Yz,
}

impl PlaneAxis {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            PlaneAxis::Xy => "xy",
            PlaneAxis::Xz => "xz",
            PlaneAxis::Yz => "yz",
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct RefPlaneFrame {
    pub(super) origin: [f64; 3],
    pub(super) x: [f64; 3],
    pub(super) y: [f64; 3],
    pub(super) z: [f64; 3],
    pub(super) axis: PlaneAxis,
    pub(super) is_datum: bool,
    pub(super) raw_plane: Option<Value>,
}

impl RefPlaneFrame {
    pub(super) fn from_datum(axis: PlaneAxis) -> Self {
        match axis {
            PlaneAxis::Xy => Self {
                origin: [0.0, 0.0, 0.0],
                x: [1.0, 0.0, 0.0],
                y: [0.0, 1.0, 0.0],
                z: [0.0, 0.0, 1.0],
                axis,
                is_datum: true,
                raw_plane: None,
            },
            PlaneAxis::Xz => Self {
                origin: [0.0, 0.0, 0.0],
                x: [1.0, 0.0, 0.0],
                y: [0.0, 0.0, 1.0],
                z: [0.0, -1.0, 0.0],
                axis,
                is_datum: true,
                raw_plane: None,
            },
            PlaneAxis::Yz => Self {
                origin: [0.0, 0.0, 0.0],
                x: [0.0, 1.0, 0.0],
                y: [0.0, 0.0, 1.0],
                z: [1.0, 0.0, 0.0],
                axis,
                is_datum: true,
                raw_plane: None,
            },
        }
    }

    pub(super) fn point(&self, u: f64, v: f64, w: f64) -> [f64; 3] {
        [
            self.origin[0] + self.x[0] * u + self.y[0] * v + self.z[0] * w,
            self.origin[1] + self.x[1] * u + self.y[1] * v + self.z[1] * w,
            self.origin[2] + self.x[2] * u + self.y[2] * v + self.z[2] * w,
        ]
    }
}

pub(super) fn is_bimc_datum_guid(guid: &str) -> bool {
    let low = guid.to_ascii_lowercase();
    low == BIMC_PLANE_REF_LEVEL || low == BIMC_PLANE_FRONT_BACK || low == BIMC_PLANE_LEFT_RIGHT
}

pub(super) fn extract_plane_frames(fam_val: &Value) -> HashMap<String, RefPlaneFrame> {
    let mut map = HashMap::new();
    map.insert(
        BIMC_PLANE_REF_LEVEL.to_string(),
        RefPlaneFrame::from_datum(PlaneAxis::Xy),
    );
    map.insert(
        BIMC_PLANE_FRONT_BACK.to_string(),
        RefPlaneFrame::from_datum(PlaneAxis::Xz),
    );
    map.insert(
        BIMC_PLANE_LEFT_RIGHT.to_string(),
        RefPlaneFrame::from_datum(PlaneAxis::Yz),
    );
    let Some(planes) = fam_val.get("planes").and_then(Value::as_array) else {
        return map;
    };
    let dot3 = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let cross3 = |a: [f64; 3], b: [f64; 3]| {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    };
    let unit3 = |a: [f64; 3]| {
        let l = dot3(a, a).sqrt();
        if l > 1e-12 {
            [a[0] / l, a[1] / l, a[2] / l]
        } else {
            [0.0; 3]
        }
    };
    let read_p3 = |v: Option<&Value>| -> Option<[f64; 3]> {
        let a = v?.as_array()?;
        if a.len() < 3 {
            return None;
        }
        Some([a[0].as_f64()?, a[1].as_f64()?, a[2].as_f64()?])
    };
    for p in planes {
        let Some(guid) = p.get("guid").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
            continue;
        };
        let low = guid.to_ascii_lowercase();
        if low == BIMC_PLANE_REF_LEVEL {
            map.insert(guid.to_string(), RefPlaneFrame::from_datum(PlaneAxis::Xy));
            continue;
        }
        if low == BIMC_PLANE_FRONT_BACK {
            map.insert(guid.to_string(), RefPlaneFrame::from_datum(PlaneAxis::Xz));
            continue;
        }
        if low == BIMC_PLANE_LEFT_RIGHT {
            map.insert(guid.to_string(), RefPlaneFrame::from_datum(PlaneAxis::Yz));
            continue;
        }
        if let (Some(s), Some(e), Some(u)) = (
            read_p3(p.get("start")),
            read_p3(p.get("end")),
            read_p3(p.get("up")),
        ) {
            let x = unit3([e[0] - s[0], e[1] - s[1], e[2] - s[2]]);
            let ux = dot3(u, x);
            let y = unit3([u[0] - x[0] * ux, u[1] - x[1] * ux, u[2] - x[2] * ux]);
            let z = cross3(x, y);
            if dot3(z, z) > 0.5 {
                let d = dot3(s, z);
                let origin = [z[0] * d, z[1] * d, z[2] * d];
                let axis = if z[2].abs() >= z[0].abs() && z[2].abs() >= z[1].abs() {
                    PlaneAxis::Xy
                } else if z[1].abs() >= z[0].abs() {
                    PlaneAxis::Xz
                } else {
                    PlaneAxis::Yz
                };
                // Check if this custom plane is geometrically identical to one of the 3 datums.
                let matches_datum = |df: &RefPlaneFrame| {
                    (origin[0] - df.origin[0]).abs() < 1e-4
                        && (origin[1] - df.origin[1]).abs() < 1e-4
                        && (origin[2] - df.origin[2]).abs() < 1e-4
                        && dot3(x, df.x) > 1.0 - 1e-6
                        && dot3(y, df.y) > 1.0 - 1e-6
                        && dot3(z, df.z) > 1.0 - 1e-6
                };
                let d_xy = RefPlaneFrame::from_datum(PlaneAxis::Xy);
                let d_xz = RefPlaneFrame::from_datum(PlaneAxis::Xz);
                let d_yz = RefPlaneFrame::from_datum(PlaneAxis::Yz);
                let is_datum = matches_datum(&d_xy) || matches_datum(&d_xz) || matches_datum(&d_yz);
                let mut raw = Map::new();
                raw.insert("guid".to_string(), json!(guid));
                if let Some(n) = p.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    raw.insert("name".to_string(), json!(n));
                }
                raw.insert("start".to_string(), json!(s));
                raw.insert("end".to_string(), json!(e));
                raw.insert("up".to_string(), json!(u));
                if let Some(r) = p.get("reference").and_then(Value::as_str) {
                    raw.insert("reference".to_string(), json!(r));
                }
                if p.get("defines_origin").and_then(Value::as_bool) == Some(true) {
                    raw.insert("defines_origin".to_string(), json!(true));
                }
                map.insert(
                    guid.to_string(),
                    RefPlaneFrame {
                        origin,
                        x,
                        y,
                        z,
                        axis,
                        is_datum,
                        raw_plane: if is_datum { None } else { Some(Value::Object(raw)) },
                    },
                );
                continue;
            }
        }
        // Fallback for minimal test planes that omit start/end/up and only set `reference`/`level`.
        let ax = match p.get("reference").and_then(Value::as_str).unwrap_or("") {
            "bottom" | "top" => PlaneAxis::Xy,
            "center_front_back" | "front" | "back" => PlaneAxis::Xz,
            "center_left_right" | "left" | "right" => PlaneAxis::Yz,
            _ => PlaneAxis::Xy,
        };
        map.insert(guid.to_string(), RefPlaneFrame::from_datum(ax));
    }
    map
}

pub(super) fn resolve_form_plane_frame(
    form: &Value,
    plane_frames: &HashMap<String, RefPlaneFrame>,
) -> Option<(RefPlaneFrame, Option<String>)> {
    if let Some(host) = form.get("host").and_then(Value::as_object) {
        if host.get("line").is_some() {
            return None;
        }
        if let Some(guid) = host.get("plane").and_then(Value::as_str) {
            if let Some(frame) = plane_frames.get(guid) {
                let custom_guid = (!frame.is_datum).then(|| guid.to_string());
                return Some((frame.clone(), custom_guid));
            }
            let low = guid.to_ascii_lowercase();
            if low.ends_with("0000000000a2") {
                return Some((RefPlaneFrame::from_datum(PlaneAxis::Xz), None));
            }
            if low.ends_with("0000000000a3") {
                return Some((RefPlaneFrame::from_datum(PlaneAxis::Yz), None));
            }
            return Some((RefPlaneFrame::from_datum(PlaneAxis::Xy), None));
        }
    }
    if let Some(plane_s) = form.get("plane").and_then(Value::as_str) {
        let ax = match plane_s.to_ascii_lowercase().as_str() {
            "xz" => PlaneAxis::Xz,
            "yz" => PlaneAxis::Yz,
            _ => PlaneAxis::Xy,
        };
        return Some((RefPlaneFrame::from_datum(ax), None));
    }
    Some((RefPlaneFrame::from_datum(PlaneAxis::Xy), None))
}

/// Normalize BIMCraft `Form` sketch + `from`/`to` (supporting `sketch`, legacy `profile`/`circle`
/// shorthands, `#[serde(default)]` `from`/`to`, and legacy `plane: "xz"` negation).
pub(super) fn normalize_bimc_form_sketch_and_bounds(form: &Value) -> (Option<Vec<Value>>, Value, Value) {
    let sketch = if let Some(arr) = form.get("sketch").and_then(Value::as_array) {
        if !arr.is_empty() {
            Some(arr.clone())
        } else {
            None
        }
    } else if let Some(prof) = form.get("profile").and_then(Value::as_array) {
        if prof.len() >= 3 {
            let mut lines = Vec::with_capacity(prof.len());
            for i in 0..prof.len() {
                lines.push(json!({
                    "start": prof[i],
                    "end": prof[(i + 1) % prof.len()]
                }));
            }
            Some(lines)
        } else {
            None
        }
    } else if let Some(circ) = form.get("circle").and_then(Value::as_object) {
        if let (Some(c), Some(r)) = (circ.get("centre"), circ.get("radius")) {
            Some(vec![json!({ "centre": c, "radius": r })])
        } else {
            None
        }
    } else {
        None
    };

    let raw_from = form.get("from").cloned().unwrap_or_else(|| json!(0.0));
    let raw_to = form.get("to").cloned().unwrap_or_else(|| json!(0.0));
    let uses_legacy_xz = form.get("host").is_none()
        && form
            .get("plane")
            .and_then(Value::as_str)
            .is_some_and(|p| p.eq_ignore_ascii_case("xz"));
    if uses_legacy_xz {
        let neg_val = |v: &Value| -> Value {
            if let Some(n) = v.as_f64() {
                json!(if n == 0.0 { 0.0 } else { -n })
            } else if let Some(s) = v.as_str() {
                json!(negate_expr(s))
            } else {
                v.clone()
            }
        };
        (sketch, neg_val(&raw_to), neg_val(&raw_from))
    } else {
        (sketch, raw_from, raw_to)
    }
}

pub(super) fn eval_formula_params_into_vars(fam_val: &Value, vars: &mut HashMap<String, f64>) {
    let Some(p_arr) = fam_val.get("parameters").and_then(Value::as_array) else {
        return;
    };
    let formula_params: Vec<(&str, &str)> = p_arr
        .iter()
        .filter_map(|p| {
            let name = p.get("name").and_then(Value::as_str)?;
            let formula = p.get("formula").and_then(Value::as_str)?.trim();
            (!formula.is_empty()).then_some((name, formula))
        })
        .collect();
    if formula_params.is_empty() {
        return;
    }
    for _ in 0..8 {
        let mut changed = false;
        for &(name, formula) in &formula_params {
            if let Some(v) = eval_simple_expr(&Value::String(formula.to_string()), vars) {
                if v.is_finite() {
                    let prev = vars.get(name).copied();
                    if prev.is_none_or(|p| (p - v).abs() > 1e-9) {
                        vars.insert(name.to_string(), v);
                        changed = true;
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }
}

pub(super) fn resolve_form_plane_axis(form: &Value, plane_axes: &HashMap<String, PlaneAxis>) -> Option<PlaneAxis> {
    if let Some(host) = form.get("host").and_then(Value::as_object) {
        if host.get("line").is_some() {
            return None;
        }
        if let Some(guid) = host.get("plane").and_then(Value::as_str) {
            if let Some(&ax) = plane_axes.get(guid) {
                return Some(ax);
            }
            let low = guid.to_ascii_lowercase();
            if low.ends_with("0000000000a2") {
                return Some(PlaneAxis::Xz);
            }
            if low.ends_with("0000000000a3") {
                return Some(PlaneAxis::Yz);
            }
            return Some(PlaneAxis::Xy);
        }
    }
    if let Some(plane_s) = form.get("plane").and_then(Value::as_str) {
        return Some(match plane_s.to_ascii_lowercase().as_str() {
            "xz" => PlaneAxis::Xz,
            "yz" => PlaneAxis::Yz,
            _ => PlaneAxis::Xy,
        });
    }
    Some(PlaneAxis::Xy)
}

pub(super) fn detect_unsupported_form_reason(form: &Value) -> Option<&'static str> {
    if let Some(sweep) = form.get("sweep") {
        if !sweep.is_null() {
            if sweep.get("end").is_some_and(|v| !v.is_null()) {
                return Some("swept_blend");
            }
            return Some("sweep");
        }
    }
    if form.get("host").and_then(|h| h.get("line")).is_some() {
        return Some("ref_line_host");
    }
    if form.get("axis").is_some_and(|v| !v.is_null()) {
        return Some("revolve");
    }
    if let Some(sketch) = form.get("sketch").and_then(Value::as_array) {
        if sketch
            .iter()
            .any(|seg| seg.get("axis").and_then(Value::as_bool).unwrap_or(false))
        {
            return Some("revolve");
        }
    }
    if form
        .get("twist")
        .and_then(Value::as_f64)
        .is_some_and(|t| t.is_finite() && t.abs() > 1e-6)
    {
        return Some("twist");
    }
    None
}

pub(super) fn compute_arc_midpoint_2d(start: [f64; 2], end: [f64; 2], turn_deg: f64) -> Option<[f64; 2]> {
    let dx = end[0] - start[0];
    let dy = end[1] - start[1];
    let chord = dx.hypot(dy);
    if !chord.is_finite()
        || chord < 1e-6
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
    if !r.is_finite() || r < 1e-6 {
        return None;
    }
    let a0 = (start[1] - cy).atan2(start[0] - cx);
    let amid = a0 + half;
    let mu = cx + r * amid.cos();
    let mv = cy + r * amid.sin();
    if mu.is_finite() && mv.is_finite() {
        Some([mu, mv])
    } else {
        None
    }
}

pub(super) fn combine_sum_expr(base_expr: &str, base_val: f64, delta_expr: &str, delta_val: f64, add: bool) -> String {
    let b = base_expr.trim();
    let d = delta_expr.trim();
    if b.parse::<f64>().is_ok() && d.parse::<f64>().is_ok() {
        return fmt_num_expr(if add { base_val + delta_val } else { base_val - delta_val });
    }
    if b == "0" || b == "0.0" || b == "-0" || b == "-0.0" {
        return if add { d.to_string() } else { negate_expr(d) };
    }
    if add {
        format!("({b}) + ({d})")
    } else {
        format!("({b}) - ({d})")
    }
}

/// Split a full 360-degree circle into two 180-degree CCW circular arcs so Revit
/// `Arc.Create(start, end, mid)` never receives coincident endpoints.
pub(super) fn split_circle_to_two_arcs(
    cx_expr: &str,
    cy_expr: &str,
    r_expr: &str,
    cx: f64,
    cy: f64,
    r: f64,
) -> ([Value; 2], [bimmux_geom::SketchCurve2dEval; 2]) {
    let x_pos = combine_sum_expr(cx_expr, cx, r_expr, r, true);
    let x_neg = combine_sum_expr(cx_expr, cx, r_expr, r, false);
    let y_pos = combine_sum_expr(cy_expr, cy, r_expr, r, true);
    let y_neg = combine_sum_expr(cy_expr, cy, r_expr, r, false);
    let arc1_json = json!({
        "type": "arc",
        "start": [x_pos, cy_expr],
        "mid": [cx_expr, y_pos],
        "end": [x_neg, cy_expr],
        "turn_deg": "180",
    });
    let arc2_json = json!({
        "type": "arc",
        "start": [x_neg, cy_expr],
        "mid": [cx_expr, y_neg],
        "end": [x_pos, cy_expr],
        "turn_deg": "180",
    });
    let arc1_eval = bimmux_geom::SketchCurve2dEval::Arc {
        start: [cx + r, cy],
        end: [cx - r, cy],
        turn_deg: 180.0,
    };
    let arc2_eval = bimmux_geom::SketchCurve2dEval::Arc {
        start: [cx - r, cy],
        end: [cx + r, cy],
        turn_deg: 180.0,
    };
    ([arc1_json, arc2_json], [arc1_eval, arc2_eval])
}

pub(super) fn extract_bimc_sketch_curves(
    sketch: &[Value],
    vars: &HashMap<String, f64>,
) -> Option<(Vec<Value>, Vec<bimmux_geom::SketchCurve2dEval>)> {
    let mut json_curves: Vec<Value> = Vec::with_capacity(sketch.len());
    let mut eval_curves: Vec<bimmux_geom::SketchCurve2dEval> = Vec::with_capacity(sketch.len());

    for seg in sketch {
        // Elliptical arc: { centre/center, rx, ry, start_deg/from, end_deg/to, rotation_deg/angle }
        if seg.get("rx").is_some() && seg.get("ry").is_some() {
            let c_arr = seg
                .get("centre")
                .or_else(|| seg.get("center"))
                .and_then(Value::as_array)?;
            if c_arr.len() < 2 {
                return None;
            }
            let cx = eval_simple_expr(&c_arr[0], vars)?;
            let cy = eval_simple_expr(&c_arr[1], vars)?;
            let rx = eval_simple_expr(seg.get("rx")?, vars)?;
            let ry = eval_simple_expr(seg.get("ry")?, vars)?;
            if !cx.is_finite() || !cy.is_finite() || !rx.is_finite() || !ry.is_finite() || rx <= 0.1 || ry <= 0.1 {
                return None;
            }
            let rot_val = seg.get("rotation_deg").or_else(|| seg.get("angle"));
            let rot_deg = rot_val.and_then(|v| eval_simple_expr(v, vars)).unwrap_or(0.0);
            let s_val = seg.get("start_deg").or_else(|| seg.get("from"));
            let e_val = seg.get("end_deg").or_else(|| seg.get("to"));
            let start_deg = s_val.and_then(|v| eval_simple_expr(v, vars)).unwrap_or(0.0);
            let end_deg = e_val.and_then(|v| eval_simple_expr(v, vars)).unwrap_or(360.0);
            if (end_deg - start_deg).abs() < 1e-4 {
                return None;
            }
            let mut co = Map::new();
            co.insert("type".to_string(), json!("elliptical_arc"));
            co.insert(
                "center".to_string(),
                json!([
                    value_to_expr_string(&c_arr[0]).unwrap_or_else(|| fmt_num_expr(cx)),
                    value_to_expr_string(&c_arr[1]).unwrap_or_else(|| fmt_num_expr(cy)),
                ]),
            );
            co.insert(
                "rx".to_string(),
                json!(value_to_expr_string(seg.get("rx")?).unwrap_or_else(|| fmt_num_expr(rx))),
            );
            co.insert(
                "ry".to_string(),
                json!(value_to_expr_string(seg.get("ry")?).unwrap_or_else(|| fmt_num_expr(ry))),
            );
            if let Some(rv) = rot_val.and_then(value_to_expr_string) {
                co.insert("rotation_deg".to_string(), json!(rv));
            } else if rot_deg.abs() > 1e-6 {
                co.insert("rotation_deg".to_string(), json!(rot_deg));
            }
            co.insert(
                "start_deg".to_string(),
                json!(s_val.and_then(value_to_expr_string).unwrap_or_else(|| fmt_num_expr(start_deg))),
            );
            co.insert(
                "end_deg".to_string(),
                json!(e_val.and_then(value_to_expr_string).unwrap_or_else(|| fmt_num_expr(end_deg))),
            );
            json_curves.push(Value::Object(co));
            eval_curves.push(bimmux_geom::SketchCurve2dEval::EllipticalArc {
                center: [cx, cy],
                rx,
                ry,
                rotation_deg: rot_deg,
                start_deg,
                end_deg,
            });
            continue;
        }

        // Whole circle: { centre/center: [cx, cy], radius: r }
        // Split into two 180-degree circular arcs so Revit `Arc.Create(start, end, mid)`
        // receives two well-conditioned bound arcs with distinct endpoints.
        if let (Some(c_arr), Some(r_val)) = (
            seg.get("centre")
                .or_else(|| seg.get("center"))
                .and_then(Value::as_array),
            seg.get("radius"),
        ) {
            if c_arr.len() < 2 {
                return None;
            }
            let cx = eval_simple_expr(&c_arr[0], vars)?;
            let cy = eval_simple_expr(&c_arr[1], vars)?;
            let r = eval_simple_expr(r_val, vars)?;
            if !cx.is_finite() || !cy.is_finite() || !r.is_finite() || r <= 0.1 {
                return None;
            }
            let cx_expr = value_to_expr_string(&c_arr[0]).unwrap_or_else(|| fmt_num_expr(cx));
            let cy_expr = value_to_expr_string(&c_arr[1]).unwrap_or_else(|| fmt_num_expr(cy));
            let r_expr = value_to_expr_string(r_val).unwrap_or_else(|| fmt_num_expr(r));
            let ([a1_j, a2_j], [a1_e, a2_e]) =
                split_circle_to_two_arcs(&cx_expr, &cy_expr, &r_expr, cx, cy, r);
            json_curves.push(a1_j);
            json_curves.push(a2_j);
            eval_curves.push(a1_e);
            eval_curves.push(a2_e);
            continue;
        }

        // Line or Arc segment: { start, end, turn? | mid? }
        let s_arr = seg.get("start").and_then(Value::as_array)?;
        let e_arr = seg.get("end").and_then(Value::as_array)?;
        if s_arr.len() < 2 || e_arr.len() < 2 {
            return None;
        }
        let su = eval_simple_expr(&s_arr[0], vars)?;
        let sv = eval_simple_expr(&s_arr[1], vars)?;
        let eu = eval_simple_expr(&e_arr[0], vars)?;
        let ev = eval_simple_expr(&e_arr[1], vars)?;
        if !su.is_finite() || !sv.is_finite() || !eu.is_finite() || !ev.is_finite() {
            return None;
        }
        if (eu - su).hypot(ev - sv) < 1e-4 {
            continue;
        }
        let s_expr = json!([
            value_to_expr_string(&s_arr[0]).unwrap_or_else(|| fmt_num_expr(su)),
            value_to_expr_string(&s_arr[1]).unwrap_or_else(|| fmt_num_expr(sv)),
        ]);
        let e_expr = json!([
            value_to_expr_string(&e_arr[0]).unwrap_or_else(|| fmt_num_expr(eu)),
            value_to_expr_string(&e_arr[1]).unwrap_or_else(|| fmt_num_expr(ev)),
        ]);

        if let Some(turn_val) = seg.get("turn").or_else(|| seg.get("turn_deg")) {
            if let Some(turn_deg) = eval_simple_expr(turn_val, vars) {
                if turn_deg.is_finite() && turn_deg.abs() > 1e-4 && turn_deg.abs() < 359.999 {
                    if let Some([mu, mv]) = compute_arc_midpoint_2d([su, sv], [eu, ev], turn_deg) {
                        json_curves.push(json!({
                            "type": "arc",
                            "start": s_expr,
                            "mid": [fmt_num_expr(mu), fmt_num_expr(mv)],
                            "end": e_expr,
                            "turn_deg": value_to_expr_string(turn_val).unwrap_or_else(|| fmt_num_expr(turn_deg)),
                        }));
                        eval_curves.push(bimmux_geom::SketchCurve2dEval::Arc {
                            start: [su, sv],
                            end: [eu, ev],
                            turn_deg,
                        });
                        continue;
                    }
                }
            }
        }
        if let Some(m_arr) = seg.get("mid").and_then(Value::as_array) {
            if m_arr.len() >= 2 {
                if let (Some(mu), Some(mv)) = (
                    eval_simple_expr(&m_arr[0], vars),
                    eval_simple_expr(&m_arr[1], vars),
                ) {
                    if let Some(arc_p) = bimmux_geom::fit_arc_2d([su, sv], [mu, mv], [eu, ev]) {
                        let sweep_deg = arc_p.sweep.to_degrees();
                        if sweep_deg.is_finite() && sweep_deg.abs() > 1e-4 && sweep_deg.abs() < 359.999 {
                            json_curves.push(json!({
                                "type": "arc",
                                "start": s_expr,
                                "mid": [
                                    value_to_expr_string(&m_arr[0]).unwrap_or_else(|| fmt_num_expr(mu)),
                                    value_to_expr_string(&m_arr[1]).unwrap_or_else(|| fmt_num_expr(mv)),
                                ],
                                "end": e_expr,
                                "turn_deg": fmt_num_expr(sweep_deg),
                            }));
                            eval_curves.push(bimmux_geom::SketchCurve2dEval::Arc {
                                start: [su, sv],
                                end: [eu, ev],
                                turn_deg: sweep_deg,
                            });
                            continue;
                        }
                    }
                }
            }
        }

        json_curves.push(json!({
            "type": "line",
            "start": s_expr,
            "end": e_expr,
        }));
        eval_curves.push(bimmux_geom::SketchCurve2dEval::Line {
            start: [su, sv],
            end: [eu, ev],
        });
    }

    clean_short_line_curves(&mut json_curves, &mut eval_curves, FAMILY_SKETCH_MIN_EDGE_MM);

    if json_curves.is_empty() {
        None
    } else {
        Some((json_curves, eval_curves))
    }
}

pub(super) struct CurveSolid2d {
    pub(super) outer_curves: Vec<Value>,
    pub(super) void_loops: Vec<Vec<Value>>,
    pub(super) outer_sampled: Vec<[f64; 2]>,
}

pub(super) struct ExtractedCurveLoops {
    pub(super) solids: Vec<CurveSolid2d>,
    pub(super) all_lines_and_arcs: bool,
    pub(super) all_segments_chained: bool,
}

pub(super) fn reverse_sketch_curve_json(seg: &Value) -> Value {
    let Some(obj) = seg.as_object() else {
        return seg.clone();
    };
    let mut out = obj.clone();
    let s = obj.get("start").cloned();
    let e = obj.get("end").cloned();
    if let (Some(sv), Some(ev)) = (s, e) {
        out.insert("start".to_string(), ev);
        out.insert("end".to_string(), sv);
    }
    if let Some(tv) = obj.get("turn_deg") {
        if let Some(n) = tv.as_f64() {
            out.insert("turn_deg".to_string(), json!(-n));
        } else if let Some(ts) = tv.as_str() {
            out.insert("turn_deg".to_string(), json!(negate_expr(ts)));
        }
    }
    Value::Object(out)
}

pub(super) fn reverse_sketch_curve_eval(seg: &bimmux_geom::SketchCurve2dEval) -> bimmux_geom::SketchCurve2dEval {
    match *seg {
        bimmux_geom::SketchCurve2dEval::Line { start, end } => {
            bimmux_geom::SketchCurve2dEval::Line { start: end, end: start }
        }
        bimmux_geom::SketchCurve2dEval::Arc { start, end, turn_deg } => {
            bimmux_geom::SketchCurve2dEval::Arc {
                start: end,
                end: start,
                turn_deg: -turn_deg,
            }
        }
        bimmux_geom::SketchCurve2dEval::Circle { center, radius } => {
            bimmux_geom::SketchCurve2dEval::Circle { center, radius }
        }
        bimmux_geom::SketchCurve2dEval::EllipticalArc {
            center,
            rx,
            ry,
            rotation_deg,
            start_deg,
            end_deg,
        } => bimmux_geom::SketchCurve2dEval::EllipticalArc {
            center,
            rx,
            ry,
            rotation_deg,
            start_deg: end_deg,
            end_deg: start_deg,
        },
    }
}

pub(super) fn sketch_curve_endpoints(seg: &bimmux_geom::SketchCurve2dEval) -> Option<([f64; 2], [f64; 2])> {
    match *seg {
        bimmux_geom::SketchCurve2dEval::Line { start, end }
        | bimmux_geom::SketchCurve2dEval::Arc { start, end, .. } => Some((start, end)),
        _ => None,
    }
}

pub(super) fn sample_curve_loop_for_nesting(loop_evals: &[bimmux_geom::SketchCurve2dEval]) -> Vec<[f64; 2]> {
    let mut pts = Vec::new();
    for seg in loop_evals {
        match *seg {
            bimmux_geom::SketchCurve2dEval::Line { start, .. } => {
                pts.push(start);
            }
            bimmux_geom::SketchCurve2dEval::Arc {
                start,
                end,
                turn_deg,
            } => {
                pts.push(start);
                let dx = end[0] - start[0];
                let dy = end[1] - start[1];
                let chord = dx.hypot(dy);
                if chord > 1e-6 && turn_deg.abs() > 1e-4 && turn_deg.abs() < 359.999 {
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
                    let a0 = (start[1] - cy).atan2(start[0] - cx);
                    let steps = ((turn_deg.abs() / 15.0).ceil() as usize).clamp(4, 24);
                    for k in 1..steps {
                        let a = a0 + theta * (k as f64 / steps as f64);
                        pts.push([cx + r * a.cos(), cy + r * a.sin()]);
                    }
                }
            }
            _ => {}
        }
    }
    pts
}

/// Chain extracted exact 2D sketch curves (`line` + `arc`, with full circles pre-split into
/// two 180-deg arcs) into closed CCW outer loops and CW inner `void_loops` per solid.
pub(super) fn extract_bimc_sketch_curve_loops(
    sketch: &[Value],
    vars: &HashMap<String, f64>,
) -> Option<ExtractedCurveLoops> {
    let (json_curves, eval_curves) = extract_bimc_sketch_curves(sketch, vars)?;
    if json_curves.len() != eval_curves.len() || json_curves.is_empty() {
        return None;
    }

    let all_lines_and_arcs = eval_curves.iter().all(|c| {
        matches!(
            c,
            bimmux_geom::SketchCurve2dEval::Line { .. }
                | bimmux_geom::SketchCurve2dEval::Arc { .. }
        )
    });
    if !all_lines_and_arcs {
        return Some(ExtractedCurveLoops {
            solids: Vec::new(),
            all_lines_and_arcs: false,
            all_segments_chained: false,
        });
    }

    struct ChainedCurveLoop {
        curves_json: Vec<Value>,
        sampled: Vec<[f64; 2]>,
    }

    const EXACT_SNAP_TOL: f64 = 1e-3;
    const SNAP_TOL: f64 = 0.5;
    let n = eval_curves.len();
    let mut used = vec![false; n];
    let mut closed_loops: Vec<ChainedCurveLoop> = Vec::new();
    let mut all_segments_chained = true;

    for start_idx in 0..n {
        if used[start_idx] {
            continue;
        }
        let Some((head, mut tail)) = sketch_curve_endpoints(&eval_curves[start_idx]) else {
            all_segments_chained = false;
            continue;
        };
        used[start_idx] = true;
        let mut loop_j = vec![json_curves[start_idx].clone()];
        let mut loop_e = vec![eval_curves[start_idx].clone()];
        let mut closed = false;

        loop {
            let close_dist = (tail[0] - head[0]).hypot(tail[1] - head[1]);
            if loop_e.len() >= 2 && close_dist <= EXACT_SNAP_TOL {
                closed = true;
                break;
            }

            let mut exact_match: Option<(usize, bool, f64)> = None;
            let mut fuzzy_match: Option<(usize, bool, f64)> = None;
            for j in 0..n {
                if used[j] {
                    continue;
                }
                let Some((s, e)) = sketch_curve_endpoints(&eval_curves[j]) else {
                    continue;
                };
                let d_fwd = (s[0] - tail[0]).hypot(s[1] - tail[1]);
                if d_fwd <= EXACT_SNAP_TOL && exact_match.is_none_or(|(_, _, bd)| d_fwd < bd) {
                    exact_match = Some((j, false, d_fwd));
                }
                if d_fwd <= SNAP_TOL && fuzzy_match.is_none_or(|(_, _, bd)| d_fwd < bd) {
                    fuzzy_match = Some((j, false, d_fwd));
                }
                let d_rev = (e[0] - tail[0]).hypot(e[1] - tail[1]);
                if d_rev <= EXACT_SNAP_TOL && exact_match.is_none_or(|(_, _, bd)| d_rev < bd) {
                    exact_match = Some((j, true, d_rev));
                }
                if d_rev <= SNAP_TOL && fuzzy_match.is_none_or(|(_, _, bd)| d_rev < bd) {
                    fuzzy_match = Some((j, true, d_rev));
                }
            }

            if let Some((j, rev, _)) = exact_match {
                used[j] = true;
                let (cj, ce) = if rev {
                    (
                        reverse_sketch_curve_json(&json_curves[j]),
                        reverse_sketch_curve_eval(&eval_curves[j]),
                    )
                } else {
                    (json_curves[j].clone(), eval_curves[j].clone())
                };
                if let Some((_, new_tail)) = sketch_curve_endpoints(&ce) {
                    tail = new_tail;
                }
                loop_j.push(cj);
                loop_e.push(ce);
                continue;
            }

            if loop_e.len() >= 2 && close_dist <= SNAP_TOL {
                closed = true;
                break;
            }

            if let Some((j, rev, _)) = fuzzy_match {
                used[j] = true;
                let (cj, ce) = if rev {
                    (
                        reverse_sketch_curve_json(&json_curves[j]),
                        reverse_sketch_curve_eval(&eval_curves[j]),
                    )
                } else {
                    (json_curves[j].clone(), eval_curves[j].clone())
                };
                if let Some((_, new_tail)) = sketch_curve_endpoints(&ce) {
                    tail = new_tail;
                }
                loop_j.push(cj);
                loop_e.push(ce);
            } else {
                break;
            }
        }

        if closed {
            let sampled = sample_curve_loop_for_nesting(&loop_e);
            if sampled.len() >= 3 && polygon_area_xy_mm2(&sampled) > 1e-2 {
                closed_loops.push(ChainedCurveLoop {
                    curves_json: loop_j,
                    sampled,
                });
            } else {
                all_segments_chained = false;
            }
        } else {
            all_segments_chained = false;
        }
    }

    if closed_loops.is_empty() {
        return Some(ExtractedCurveLoops {
            solids: Vec::new(),
            all_lines_and_arcs,
            all_segments_chained: false,
        });
    }

    let areas: Vec<f64> = closed_loops
        .iter()
        .map(|lp| polygon_area_xy_mm2(&lp.sampled))
        .collect();
    let mut depths: Vec<usize> = vec![0; closed_loops.len()];
    let mut immediate_parent: Vec<Option<usize>> = vec![None; closed_loops.len()];

    for i in 0..closed_loops.len() {
        let probe = closed_loops[i].sampled[0];
        let mut best_parent: Option<(usize, f64)> = None;
        for j in 0..closed_loops.len() {
            if i == j || areas[j] <= areas[i] + 1e-3 {
                continue;
            }
            if point_in_poly_2d(probe, &closed_loops[j].sampled) {
                depths[i] += 1;
                if best_parent.is_none_or(|(_, ba)| areas[j] < ba) {
                    best_parent = Some((j, areas[j]));
                }
            }
        }
        immediate_parent[i] = best_parent.map(|(p, _)| p);
    }

    let orient_loop = |mut lj: Vec<Value>, sampled: &[[f64; 2]], want_ccw: bool| -> Vec<Value> {
        let sa = signed_area_xy(sampled);
        if (want_ccw && sa < 0.0) || (!want_ccw && sa > 0.0) {
            lj.reverse();
            lj.into_iter().map(|c| reverse_sketch_curve_json(&c)).collect()
        } else {
            lj
        }
    };

    let mut outer_to_solid_idx: HashMap<usize, usize> = HashMap::new();
    let mut solids: Vec<CurveSolid2d> = Vec::new();

    for (i, lp) in closed_loops.iter().enumerate() {
        if depths[i].is_multiple_of(2) {
            let mut s_ccw = lp.sampled.clone();
            if signed_area_xy(&s_ccw) < 0.0 {
                s_ccw.reverse();
            }
            outer_to_solid_idx.insert(i, solids.len());
            solids.push(CurveSolid2d {
                outer_curves: orient_loop(lp.curves_json.clone(), &lp.sampled, true),
                void_loops: Vec::new(),
                outer_sampled: s_ccw,
            });
        }
    }
    for (i, lp) in closed_loops.iter().enumerate() {
        if depths[i] % 2 == 1 {
            if let Some(p_idx) = immediate_parent[i] {
                if let Some(&s_idx) = outer_to_solid_idx.get(&p_idx) {
                    solids[s_idx]
                        .void_loops
                        .push(orient_loop(lp.curves_json.clone(), &lp.sampled, false));
                }
            }
        }
    }

    Some(ExtractedCurveLoops {
        solids,
        all_lines_and_arcs,
        all_segments_chained,
    })
}

/// Convert between BIMCraft's unhosted component `angle` (which applies `Rot(angle) * MirrorY`
/// when `mirrored: true`) and Scene/BIM IR's `rotation_deg` (which applies `Rot(rot) * MirrorX`
/// when `mirrored: true`). Since `Rot(a) * MirrorY == Rot(a + 180 deg) * MirrorX`, this mapping
/// is an involution on `[0, 360)`.
pub(super) fn mirror_axis_adjusted_angle_deg(angle_deg: f64, mirrored: bool) -> f64 {
    if !mirrored || !angle_deg.is_finite() {
        return angle_deg;
    }
    let norm = (angle_deg + 180.0).rem_euclid(360.0);
    if norm.abs() < 1e-9 || (norm - 360.0).abs() < 1e-9 {
        0.0
    } else {
        norm
    }
}

/// Minimum edge length (mm) enforced on family sketch polygon loops.
/// Safely above Revit's `Application.ShortCurveTolerance` (1/384 ft ≈ 0.794 mm)
/// and aligned with the 1.0 mm short-edge threshold.
pub(super) const FAMILY_SKETCH_MIN_EDGE_MM: f64 = 1.0;

pub(super) fn clean_short_line_curves(
    json_curves: &mut Vec<Value>,
    eval_curves: &mut Vec<bimmux_geom::SketchCurve2dEval>,
    min_edge_mm: f64,
) {
    const ENDPOINT_TOL: f64 = 1e-3;
    loop {
        if eval_curves.len() <= 3 {
            break;
        }
        let mut shortest: Option<(usize, f64, [f64; 2], [f64; 2])> = None;
        for (i, c) in eval_curves.iter().enumerate() {
            if let bimmux_geom::SketchCurve2dEval::Line { start, end } = *c {
                let len = (end[0] - start[0]).hypot(end[1] - start[1]);
                if len < min_edge_mm && shortest.is_none_or(|(_, bl, _, _)| len < bl) {
                    shortest = Some((i, len, start, end));
                }
            }
        }
        let Some((idx, _, s_pt, e_pt)) = shortest else {
            break;
        };
        let Some(s_expr) = json_curves
            .get(idx)
            .and_then(|v| v.get("start"))
            .cloned()
        else {
            break;
        };

        // Reconnect any neighbor segment whose endpoint meets `e_pt` onto `s_pt`.
        let mut stitched = false;
        let mut neighbor_idx: Option<(usize, bool)> = None;
        for (j, c) in eval_curves.iter().enumerate() {
            if j == idx {
                continue;
            }
            match *c {
                bimmux_geom::SketchCurve2dEval::Line { start, end } => {
                    if (start[0] - e_pt[0]).hypot(start[1] - e_pt[1]) <= ENDPOINT_TOL {
                        neighbor_idx = Some((j, true));
                        break;
                    }
                    if (end[0] - e_pt[0]).hypot(end[1] - e_pt[1]) <= ENDPOINT_TOL {
                        neighbor_idx = Some((j, false));
                        break;
                    }
                }
                bimmux_geom::SketchCurve2dEval::Arc { start, end, .. } => {
                    if (start[0] - e_pt[0]).hypot(start[1] - e_pt[1]) <= ENDPOINT_TOL
                        && (end[0] - s_pt[0]).hypot(end[1] - s_pt[1]) >= min_edge_mm
                    {
                        neighbor_idx = Some((j, true));
                        break;
                    }
                    if (end[0] - e_pt[0]).hypot(end[1] - e_pt[1]) <= ENDPOINT_TOL
                        && (start[0] - s_pt[0]).hypot(start[1] - s_pt[1]) >= min_edge_mm
                    {
                        neighbor_idx = Some((j, false));
                        break;
                    }
                }
                _ => {}
            }
        }
        if let Some((j, replace_start)) = neighbor_idx {
            let key = if replace_start { "start" } else { "end" };
            match &mut eval_curves[j] {
                bimmux_geom::SketchCurve2dEval::Line { start, end }
                | bimmux_geom::SketchCurve2dEval::Arc { start, end, .. } => {
                    if replace_start {
                        *start = s_pt;
                    } else {
                        *end = s_pt;
                    }
                }
                _ => {}
            }
            if let Some(obj) = json_curves.get_mut(j).and_then(Value::as_object_mut) {
                obj.insert(key.to_string(), s_expr);
            }
            eval_curves.remove(idx);
            json_curves.remove(idx);
            stitched = true;
        }
        if !stitched {
            break;
        }
    }
}

pub(super) fn fmt_num_expr(n: f64) -> String {
    if (n - n.round()).abs() < 1e-6 {
        format!("{}", n.round() as i64)
    } else {
        let s = format!("{:.4}", n);
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

pub(super) struct PolygonLoop2d {
    pub(super) pts: Vec<[f64; 2]>,
    pub(super) exprs: Vec<[String; 2]>,
}

pub(super) struct PolygonSolid2d {
    pub(super) outer: PolygonLoop2d,
    pub(super) holes: Vec<PolygonLoop2d>,
}

pub(super) struct ExtractedSketchLoops {
    pub(super) solids: Vec<PolygonSolid2d>,
    pub(super) used_arc_or_circle: bool,
    pub(super) open_or_invalid: bool,
    pub(super) invalid_reasons: Vec<String>,
}

pub(super) fn expr_pair_has_formula(pair: &[String; 2]) -> bool {
    pair[0].trim().parse::<f64>().is_err() || pair[1].trim().parse::<f64>().is_err()
}

pub(super) fn drop_vertex_copy(pts: &[[f64; 2]], drop_idx: usize) -> Vec<[f64; 2]> {
    let mut out = Vec::with_capacity(pts.len().saturating_sub(1));
    for (k, &p) in pts.iter().enumerate() {
        if k != drop_idx {
            out.push(p);
        }
    }
    out
}

/// Clean consecutive vertices closer than `min_edge_mm` (including the wrap-around closing edge)
/// while minimizing shape/area distortion and avoiding self-intersections, then re-validate
/// vertex count, edge lengths, positive area, and non-self-intersection.
pub(super) fn simplify_and_validate_family_loop(
    mut lp: PolygonLoop2d,
    min_edge_mm: f64,
) -> Result<PolygonLoop2d, String> {
    if lp.pts.len() != lp.exprs.len() {
        return Err("mismatched vertex and expression counts in sketch loop".to_string());
    }
    if lp
        .pts
        .iter()
        .any(|p| !p[0].is_finite() || !p[1].is_finite())
    {
        return Err("non-finite coordinate in sketch loop".to_string());
    }

    loop {
        let n = lp.pts.len();
        if n < 3 {
            return Err("sketch loop collapsed below 3 vertices after short-edge cleanup".to_string());
        }
        let mut shortest: Option<(usize, f64)> = None;
        for i in 0..n {
            let a = lp.pts[i];
            let b = lp.pts[(i + 1) % n];
            let len = (b[0] - a[0]).hypot(b[1] - a[1]);
            if len < min_edge_mm && shortest.is_none_or(|(_, bl)| len < bl) {
                shortest = Some((i, len));
            }
        }
        let Some((i, min_len)) = shortest else {
            break;
        };
        if n == 3 {
            return Err(format!(
                "sketch loop has edge shorter than {:.2} mm ({:.3} mm) and collapses below 3 vertices",
                min_edge_mm, min_len
            ));
        }

        let j = (i + 1) % n;
        let prev_i = (i + n - 1) % n;
        let next_j = (j + 1) % n;

        let cand_i = drop_vertex_copy(&lp.pts, i);
        let cand_j = drop_vertex_copy(&lp.pts, j);
        let i_valid = !loop_self_intersects_2d(&cand_i) && polygon_area_xy_mm2(&cand_i) > 1e-3;
        let j_valid = !loop_self_intersects_2d(&cand_j) && polygon_area_xy_mm2(&cand_j) > 1e-3;

        // Area deviation caused by removing vertex `i` vs vertex `j` (0 for collinear extra vertices).
        let dev_i = cross_2d(lp.pts[prev_i], lp.pts[i], lp.pts[j]).abs();
        let dev_j = cross_2d(lp.pts[i], lp.pts[j], lp.pts[next_j]).abs();

        let drop_idx = if i_valid && !j_valid {
            i
        } else if j_valid && !i_valid {
            j
        } else if (dev_i - dev_j).abs() > 1e-6 {
            if dev_i < dev_j { i } else { j }
        } else {
            let i_formula = expr_pair_has_formula(&lp.exprs[i]);
            let j_formula = expr_pair_has_formula(&lp.exprs[j]);
            if i_formula && !j_formula {
                j
            } else if j_formula && !i_formula {
                i
            } else {
                j
            }
        };

        lp.pts.remove(drop_idx);
        lp.exprs.remove(drop_idx);
    }

    if lp.pts.len() < 3 {
        return Err("sketch loop has fewer than 3 vertices".to_string());
    }
    if polygon_area_xy_mm2(&lp.pts) <= 1e-2 {
        return Err("sketch loop encloses degenerate zero area".to_string());
    }
    if loop_self_intersects_2d(&lp.pts) {
        return Err("sketch loop self-intersects".to_string());
    }
    Ok(lp)
}
