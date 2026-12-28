//! BIMCraft `Family.symbols` <-> Scene/BIM IR v0.3 `symbols_2d` / `parametric.symbols_2d` helpers (ARC-213).
//!
//! Handles:
//! - Reading BIMCraft `Family.symbols` (`line`, `arc`, `dot`, `circle`, plus `visible` and `subcategory`/`style`)
//!   into both `parametric.symbols_2d` (exact formulas) and evaluated static `symbols_2d`.
//! - Reconstructing valid BIMCraft `Family.symbols` on `bimmux bimcraft write` from `parametric.symbols_2d`
//!   (preferred) or static `symbols_2d` fallback, respecting BIMCraft's `MAX_SYMBOLS = 64`, `Expr` encoding
//!   for `visible`, and category-checked `subcategory`.

use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::f64::consts::TAU;

/// Matches BIMCraft `family::MAX_SYMBOLS`.
pub(crate) const MAX_BIMC_SYMBOLS: usize = 64;
const MAX_CHAINED_POLYLINE_POINTS: usize = 128;

fn value_to_expr_string(val: &Value) -> Option<String> {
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
        val.as_str()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }
}

fn expr_json_from_ir(v: &Value) -> Option<Value> {
    if let Some(n) = v.as_f64() {
        return n.is_finite().then(|| json!(n));
    }
    if let Some(s) = v.as_str() {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Ok(n) = trimmed.parse::<f64>() {
            if n.is_finite() {
                return Some(json!(n));
            }
        }
        return Some(json!(trimmed));
    }
    None
}

fn angle_value_to_ir(val: Option<&Value>, default_deg: f64) -> Value {
    let Some(v) = val else {
        return json!(default_deg);
    };
    if let Some(n) = v.as_f64().filter(|x| x.is_finite()) {
        return json!(n);
    }
    if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
        if let Ok(n) = s.parse::<f64>() {
            if n.is_finite() {
                return json!(n);
            }
        }
        return json!(s);
    }
    json!(default_deg)
}

fn extract_visible_ir(val: Option<&Value>) -> Option<Value> {
    let v = val?;
    if let Some(b) = v.as_bool() {
        return Some(json!(b));
    }
    if let Some(n) = v.as_f64().filter(|x| x.is_finite()) {
        return Some(json!(n != 0.0));
    }
    let s = v.as_str()?.trim();
    if s.is_empty() {
        return None;
    }
    if s.eq_ignore_ascii_case("true") {
        return Some(json!(true));
    }
    if s.eq_ignore_ascii_case("false") {
        return Some(json!(false));
    }
    Some(json!(s))
}

/// Convert an IR `visible` value (`bool` or formula string or number) into BIMCraft's `Expr`
/// (`f64` or formula string). Returns `None` when unconditionally visible (default in BIMCraft).
fn visible_to_bimc_expr(val: Option<&Value>) -> Option<Value> {
    let v = val?;
    if let Some(b) = v.as_bool() {
        return if b { None } else { Some(json!(0.0)) };
    }
    if let Some(n) = v.as_f64().filter(|x| x.is_finite()) {
        return Some(json!(n));
    }
    let s = v.as_str()?.trim();
    if s.is_empty() || s.eq_ignore_ascii_case("true") {
        return None;
    }
    if s.eq_ignore_ascii_case("false") {
        return Some(json!(0.0));
    }
    if let Ok(n) = s.parse::<f64>() {
        if n.is_finite() {
            return Some(json!(n));
        }
    }
    Some(json!(s))
}

/// BIMCraft validates `Symbol.subcategory` strictly against `graphics::SUBCATEGORIES` for the family's
/// category. Currently only `"door"` and `"window"` families have the `"Opening"` subcategory.
fn valid_bimc_symbol_subcategory(subcat: Option<&str>, cat_s: &str) -> Option<&'static str> {
    let raw = subcat?.trim();
    if matches!(cat_s, "door" | "window") && raw.eq_ignore_ascii_case("opening") {
        Some("Opening")
    } else {
        None
    }
}

fn read_centre_array(obj: &Map<String, Value>) -> Option<&Vec<Value>> {
    obj.get("centre")
        .or_else(|| obj.get("center"))
        .and_then(Value::as_array)
        .filter(|a| a.len() >= 2)
}

/// Extract parametric 2D symbolic curves (`parametric.symbols_2d`) from a BIMCraft family JSON value,
/// preserving exact parameter expressions for `line`, `arc`, `dot`, `circle`, and `visible`.
pub(crate) fn extract_parametric_symbols_2d(fam_val: &Value) -> Vec<Value> {
    let mut param_syms: Vec<Value> = Vec::new();
    let Some(syms) = fam_val.get("symbols").and_then(Value::as_array) else {
        return param_syms;
    };

    for sym in syms {
        let subcat = sym
            .get("subcategory")
            .or_else(|| sym.get("style"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let vis = extract_visible_ir(sym.get("visible"));

        if let Some(line_arr) = sym.get("line").and_then(Value::as_array) {
            if line_arr.len() >= 2 {
                for win in line_arr.windows(2) {
                    if let (Some(a), Some(b)) = (win[0].as_array(), win[1].as_array()) {
                        if a.len() >= 2 && b.len() >= 2 {
                            if let (Some(x0), Some(y0), Some(x1), Some(y1)) = (
                                value_to_expr_string(&a[0]),
                                value_to_expr_string(&a[1]),
                                value_to_expr_string(&b[0]),
                                value_to_expr_string(&b[1]),
                            ) {
                                if x0 == x1 && y0 == y1 {
                                    continue;
                                }
                                let mut so = Map::new();
                                so.insert("type".to_string(), json!("line"));
                                so.insert("x0".to_string(), json!(x0));
                                so.insert("y0".to_string(), json!(y0));
                                so.insert("x1".to_string(), json!(x1));
                                so.insert("y1".to_string(), json!(y1));
                                if let Some(sc) = subcat {
                                    so.insert("subcategory".to_string(), json!(sc));
                                }
                                if let Some(ref v) = vis {
                                    so.insert("visible".to_string(), v.clone());
                                }
                                param_syms.push(Value::Object(so));
                            }
                        }
                    }
                }
            }
        } else if let Some(arc_obj) = sym.get("arc").and_then(Value::as_object) {
            if let Some(c_arr) = read_centre_array(arc_obj) {
                if let (Some(cx), Some(cy), Some(rad)) = (
                    value_to_expr_string(&c_arr[0]),
                    value_to_expr_string(&c_arr[1]),
                    arc_obj.get("radius").and_then(value_to_expr_string),
                ) {
                    let mut so = Map::new();
                    so.insert("type".to_string(), json!("arc"));
                    so.insert("cx".to_string(), json!(cx));
                    so.insert("cy".to_string(), json!(cy));
                    so.insert("radius".to_string(), json!(rad));
                    so.insert(
                        "start_deg".to_string(),
                        angle_value_to_ir(arc_obj.get("from"), 0.0),
                    );
                    so.insert(
                        "end_deg".to_string(),
                        angle_value_to_ir(arc_obj.get("to"), 90.0),
                    );
                    if let Some(sc) = subcat {
                        so.insert("subcategory".to_string(), json!(sc));
                    }
                    if let Some(ref v) = vis {
                        so.insert("visible".to_string(), v.clone());
                    }
                    param_syms.push(Value::Object(so));
                }
            }
        } else if let Some((kind_str, circ_obj)) = sym
            .get("dot")
            .and_then(Value::as_object)
            .map(|o| ("dot", o))
            .or_else(|| {
                sym.get("circle")
                    .and_then(Value::as_object)
                    .map(|o| ("circle", o))
            })
        {
            if let Some(c_arr) = read_centre_array(circ_obj) {
                if let (Some(cx), Some(cy), Some(rad)) = (
                    value_to_expr_string(&c_arr[0]),
                    value_to_expr_string(&c_arr[1]),
                    circ_obj.get("radius").and_then(value_to_expr_string),
                ) {
                    let mut so = Map::new();
                    so.insert("type".to_string(), json!(kind_str));
                    so.insert("cx".to_string(), json!(cx));
                    so.insert("cy".to_string(), json!(cy));
                    so.insert("radius".to_string(), json!(rad));
                    if let Some(sc) = subcat {
                        so.insert("subcategory".to_string(), json!(sc));
                    }
                    if let Some(ref v) = vis {
                        so.insert("visible".to_string(), v.clone());
                    }
                    param_syms.push(Value::Object(so));
                }
            }
        }
    }

    param_syms
}

/// Extract static evaluated 2D symbolic curves (`symbols_2d`) from a BIMCraft family JSON value
/// at `default_vars`, emitting diagnostics only for unsupported symbol kinds (`text`, `fill`, etc.).
pub(crate) fn extract_static_symbols_2d<F>(
    fam_name: &str,
    fam_val: &Value,
    default_vars: &HashMap<String, f64>,
    eval_expr: F,
    diagnostics_out: &mut Vec<Value>,
) -> Vec<Value>
where
    F: Fn(&Value, &HashMap<String, f64>) -> Option<f64>,
{
    let mut symbols_2d_out: Vec<Value> = Vec::new();
    let Some(syms) = fam_val.get("symbols").and_then(Value::as_array) else {
        return symbols_2d_out;
    };

    for (sym_idx, sym) in syms.iter().enumerate() {
        let subcat = sym
            .get("subcategory")
            .or_else(|| sym.get("style"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let vis = extract_visible_ir(sym.get("visible"));

        if let Some(line_arr) = sym.get("line").and_then(Value::as_array) {
            if line_arr.len() >= 2 {
                for win in line_arr.windows(2) {
                    if let (Some(a), Some(b)) = (win[0].as_array(), win[1].as_array()) {
                        if a.len() >= 2 && b.len() >= 2 {
                            if let (Some(x0), Some(y0), Some(x1), Some(y1)) = (
                                eval_expr(&a[0], default_vars),
                                eval_expr(&a[1], default_vars),
                                eval_expr(&b[0], default_vars),
                                eval_expr(&b[1], default_vars),
                            ) {
                                if (x1 - x0).hypot(y1 - y0) < 1e-4 {
                                    continue;
                                }
                                let mut so = Map::new();
                                so.insert("type".to_string(), json!("line"));
                                so.insert("start".to_string(), json!([x0, y0]));
                                so.insert("end".to_string(), json!([x1, y1]));
                                if let Some(sc) = subcat {
                                    so.insert("subcategory".to_string(), json!(sc));
                                }
                                if let Some(ref v) = vis {
                                    so.insert("visible".to_string(), v.clone());
                                }
                                symbols_2d_out.push(Value::Object(so));
                            }
                        }
                    }
                }
            } else {
                diagnostics_out.push(json!({
                    "filter": "bimmux-bimcraft",
                    "level": "warn",
                    "code": "BIMCRAFT_UNSUPPORTED_PLAN_SYMBOL",
                    "message": format!(
                        "Family '{}' plan symbol #{} has a 'line' with fewer than 2 points; skipped.",
                        fam_name, sym_idx
                    ),
                    "metrics": { "family": fam_name, "symbol_index": sym_idx, "symbol_kind": "line" }
                }));
            }
        } else if let Some(arc_obj) = sym.get("arc").and_then(Value::as_object) {
            if let Some(c_arr) = read_centre_array(arc_obj) {
                if let (Some(cx), Some(cy), Some(r)) = (
                    eval_expr(&c_arr[0], default_vars),
                    eval_expr(&c_arr[1], default_vars),
                    arc_obj.get("radius").and_then(|rv| eval_expr(rv, default_vars)),
                ) {
                    if r > 1.0 {
                        let a0 = arc_obj
                            .get("from")
                            .and_then(|v| eval_expr(v, default_vars))
                            .unwrap_or(0.0);
                        let a1 = arc_obj
                            .get("to")
                            .and_then(|v| eval_expr(v, default_vars))
                            .unwrap_or(90.0);
                        let mut so = Map::new();
                        so.insert("type".to_string(), json!("arc"));
                        so.insert("center".to_string(), json!([cx, cy]));
                        so.insert("radius".to_string(), json!(r));
                        so.insert("start_deg".to_string(), json!(a0));
                        so.insert("end_deg".to_string(), json!(a1));
                        if let Some(sc) = subcat {
                            so.insert("subcategory".to_string(), json!(sc));
                        }
                        if let Some(ref v) = vis {
                            so.insert("visible".to_string(), v.clone());
                        }
                        symbols_2d_out.push(Value::Object(so));
                    }
                }
            }
        } else if let Some((kind_str, circ_obj)) = sym
            .get("dot")
            .and_then(Value::as_object)
            .map(|o| ("dot", o))
            .or_else(|| {
                sym.get("circle")
                    .and_then(Value::as_object)
                    .map(|o| ("circle", o))
            })
        {
            if let Some(c_arr) = read_centre_array(circ_obj) {
                if let (Some(cx), Some(cy), Some(r)) = (
                    eval_expr(&c_arr[0], default_vars),
                    eval_expr(&c_arr[1], default_vars),
                    circ_obj
                        .get("radius")
                        .and_then(|rv| eval_expr(rv, default_vars)),
                ) {
                    if r > 0.0 && r.is_finite() {
                        let mut so = Map::new();
                        so.insert("type".to_string(), json!(kind_str));
                        so.insert("center".to_string(), json!([cx, cy]));
                        so.insert("radius".to_string(), json!(r));
                        if let Some(sc) = subcat {
                            so.insert("subcategory".to_string(), json!(sc));
                        }
                        if let Some(ref v) = vis {
                            so.insert("visible".to_string(), v.clone());
                        }
                        symbols_2d_out.push(Value::Object(so));
                    }
                }
            }
        } else {
            let sym_kind = if sym.get("text").is_some() {
                "text"
            } else if sym.get("fill").is_some() {
                "fill"
            } else {
                "unknown"
            };
            diagnostics_out.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": "BIMCRAFT_UNSUPPORTED_PLAN_SYMBOL",
                "message": format!(
                    "Family '{}' plan symbol #{} of kind '{}' is not supported in IR symbols_2d and was skipped.",
                    fam_name, sym_idx, sym_kind
                ),
                "metrics": { "family": fam_name, "symbol_index": sym_idx, "symbol_kind": sym_kind }
            }));
        }
    }

    symbols_2d_out
}

fn read_ir_point2_exprs(
    obj: &Map<String, Value>,
    x_key: &str,
    y_key: &str,
    arr_key: &str,
) -> Option<[Value; 2]> {
    if let (Some(x), Some(y)) = (
        obj.get(x_key).and_then(expr_json_from_ir),
        obj.get(y_key).and_then(expr_json_from_ir),
    ) {
        return Some([x, y]);
    }
    let arr = obj.get(arr_key).and_then(Value::as_array)?;
    if arr.len() < 2 {
        return None;
    }
    Some([expr_json_from_ir(&arr[0])?, expr_json_from_ir(&arr[1])?])
}

fn read_ir_center_exprs(obj: &Map<String, Value>) -> Option<[Value; 2]> {
    read_ir_point2_exprs(obj, "cx", "cy", "center")
        .or_else(|| read_ir_point2_exprs(obj, "x", "y", "at"))
        .or_else(|| read_ir_point2_exprs(obj, "cx", "cy", "centre"))
}

fn read_static_point2(val: Option<&Value>) -> Option<[f64; 2]> {
    let arr = val?.as_array()?;
    if arr.len() < 2 {
        return None;
    }
    let x = arr[0].as_f64()?;
    let y = arr[1].as_f64()?;
    if !x.is_finite() || !y.is_finite() {
        return None;
    }
    Some([x, y])
}

/// Compute `(cx, cy, radius, start_deg, end_deg)` from a 3-point static arc (`start`, `mid`, `end`).
fn arc_from_three_points(start: [f64; 2], mid: [f64; 2], end: [f64; 2]) -> Option<(f64, f64, f64, f64, f64)> {
    let (ax, ay) = (start[0], start[1]);
    let (bx, by) = (mid[0], mid[1]);
    let (cx, cy) = (end[0], end[1]);
    let d = 2.0 * (ax * (by - cy) + bx * (cy - ay) + cx * (ay - by));
    if !d.is_finite() || d.abs() < 1e-6 {
        return None;
    }
    let a2 = ax * ax + ay * ay;
    let b2 = bx * bx + by * by;
    let c2 = cx * cx + cy * cy;
    let ux = (a2 * (by - cy) + b2 * (cy - ay) + c2 * (ay - by)) / d;
    let uy = (a2 * (cx - bx) + b2 * (ax - cx) + c2 * (bx - ax)) / d;
    let r = (ax - ux).hypot(ay - uy);
    if !r.is_finite() || r <= 1e-4 {
        return None;
    }
    let a_start = (ay - uy).atan2(ax - ux);
    let a_mid = (by - uy).atan2(bx - ux);
    let a_end = (cy - uy).atan2(cx - ux);
    let ccw_mid = (a_mid - a_start).rem_euclid(TAU);
    let ccw_end = (a_end - a_start).rem_euclid(TAU);
    let sweep = if ccw_mid <= ccw_end {
        ccw_end
    } else {
        ccw_end - TAU
    };
    let start_deg = a_start.to_degrees();
    let end_deg = start_deg + sweep.to_degrees();
    Some((ux, uy, r, start_deg, end_deg))
}

fn attach_symbol_meta(
    sym_out: &mut Map<String, Value>,
    subcat: Option<&'static str>,
    vis_expr: Option<&Value>,
) {
    if let Some(sc) = subcat {
        sym_out.insert("subcategory".to_string(), json!(sc));
    }
    if let Some(v) = vis_expr {
        sym_out.insert("visible".to_string(), v.clone());
    }
}

/// Reconstruct BIMCraft `Family.symbols` entries from an IR `family_definition`.
///
/// Prefers `parametric.symbols_2d` (preserving exact formulas) and falls back to static `symbols_2d`.
/// Consecutive line segments sharing exact endpoints, subcategory, and visibility are chained into
/// polylines so multi-segment plan symbols round-trip compactly and stay within BIMCraft's 64-symbol limit.
pub(crate) fn reconstruct_bimc_symbols_from_ir_def(fdef: &Value, cat_s: &str) -> Vec<Value> {
    let source_arr = fdef
        .get("parametric")
        .and_then(|p| p.get("symbols_2d"))
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .or_else(|| {
            fdef.get("symbols_2d")
                .and_then(Value::as_array)
                .filter(|a| !a.is_empty())
        });

    let Some(syms) = source_arr else {
        return Vec::new();
    };

    let mut out: Vec<Value> = Vec::new();
    for item in syms {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let stype = obj
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let subcat = valid_bimc_symbol_subcategory(
            obj.get("subcategory").and_then(Value::as_str),
            cat_s,
        );
        let vis_expr = visible_to_bimc_expr(obj.get("visible"));

        match stype.as_str() {
            "line" => {
                let (Some(p0), Some(p1)) = (
                    read_ir_point2_exprs(obj, "x0", "y0", "start"),
                    read_ir_point2_exprs(obj, "x1", "y1", "end"),
                ) else {
                    continue;
                };
                if p0 == p1 {
                    continue;
                }
                let p0_val = Value::Array(vec![p0[0].clone(), p0[1].clone()]);
                let p1_val = Value::Array(vec![p1[0].clone(), p1[1].clone()]);

                // Try to chain onto previous `line` symbol if endpoints & metadata match.
                let mut chained = false;
                if let Some(prev_obj) = out.last_mut().and_then(Value::as_object_mut) {
                    let prev_subcat = prev_obj.get("subcategory").and_then(Value::as_str);
                    let prev_vis = prev_obj.get("visible");
                    if prev_subcat == subcat && prev_vis == vis_expr.as_ref() {
                        if let Some(prev_line) =
                            prev_obj.get_mut("line").and_then(Value::as_array_mut)
                        {
                            if prev_line.len() < MAX_CHAINED_POLYLINE_POINTS
                                && prev_line.last() == Some(&p0_val)
                            {
                                prev_line.push(p1_val.clone());
                                chained = true;
                            }
                        }
                    }
                }
                if chained {
                    continue;
                }
                if out.len() >= MAX_BIMC_SYMBOLS {
                    break;
                }
                let mut so = Map::new();
                so.insert("line".to_string(), Value::Array(vec![p0_val, p1_val]));
                attach_symbol_meta(&mut so, subcat, vis_expr.as_ref());
                out.push(Value::Object(so));
            }
            "arc" => {
                if out.len() >= MAX_BIMC_SYMBOLS {
                    break;
                }
                let arc_val = if let (Some(centre), Some(rad)) = (
                    read_ir_center_exprs(obj),
                    obj.get("radius").and_then(expr_json_from_ir),
                ) {
                    if rad.as_f64().is_some_and(|r| r <= 0.0) {
                        continue;
                    }
                    let from_v = obj
                        .get("start_deg")
                        .and_then(expr_json_from_ir)
                        .unwrap_or_else(|| json!(0.0));
                    let to_v = obj
                        .get("end_deg")
                        .and_then(expr_json_from_ir)
                        .unwrap_or_else(|| json!(90.0));
                    if let (Some(f), Some(t)) = (from_v.as_f64(), to_v.as_f64()) {
                        if (t - f).abs() < 1e-6 || (t - f).abs() > 360.0 + 1e-6 {
                            continue;
                        }
                    }
                    json!({
                        "centre": [centre[0], centre[1]],
                        "radius": rad,
                        "from": from_v,
                        "to": to_v
                    })
                } else if let (Some(s), Some(m), Some(e)) = (
                    read_static_point2(obj.get("start")),
                    read_static_point2(obj.get("mid")),
                    read_static_point2(obj.get("end")),
                ) {
                    let Some((ux, uy, r, a0, a1)) = arc_from_three_points(s, m, e) else {
                        continue;
                    };
                    json!({
                        "centre": [ux, uy],
                        "radius": r,
                        "from": a0,
                        "to": a1
                    })
                } else {
                    continue;
                };

                let mut so = Map::new();
                so.insert("arc".to_string(), arc_val);
                attach_symbol_meta(&mut so, subcat, vis_expr.as_ref());
                out.push(Value::Object(so));
            }
            "circle" => {
                if out.len() >= MAX_BIMC_SYMBOLS {
                    break;
                }
                let (Some(centre), Some(rad)) = (
                    read_ir_center_exprs(obj),
                    obj.get("radius").and_then(expr_json_from_ir),
                ) else {
                    continue;
                };
                if rad.as_f64().is_some_and(|r| r <= 0.0) {
                    continue;
                }
                let mut so = Map::new();
                so.insert(
                    "arc".to_string(),
                    json!({
                        "centre": [centre[0], centre[1]],
                        "radius": rad,
                        "from": 0.0,
                        "to": 360.0
                    }),
                );
                attach_symbol_meta(&mut so, subcat, vis_expr.as_ref());
                out.push(Value::Object(so));
            }
            "dot" => {
                if out.len() >= MAX_BIMC_SYMBOLS {
                    break;
                }
                let Some(centre) = read_ir_center_exprs(obj) else {
                    continue;
                };
                let rad = obj
                    .get("radius")
                    .and_then(expr_json_from_ir)
                    .unwrap_or_else(|| json!(25.0));
                if rad.as_f64().is_some_and(|r| r <= 0.0) {
                    continue;
                }
                let mut so = Map::new();
                so.insert(
                    "dot".to_string(),
                    json!({
                        "centre": [centre[0], centre[1]],
                        "radius": rad
                    }),
                );
                attach_symbol_meta(&mut so, subcat, vis_expr.as_ref());
                out.push(Value::Object(so));
            }
            _ => {}
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconstructs_parametric_symbols_with_visible_and_chains_polylines() {
        let fdef = json!({
            "parametric": {
                "symbols_2d": [
                    { "type": "line", "x0": "0", "y0": "0", "x1": "Width", "y1": "0", "subcategory": "Opening", "visible": "Show Swing" },
                    { "type": "line", "x0": "Width", "y0": "0", "x1": "Width", "y1": "50", "subcategory": "Opening", "visible": "Show Swing" },
                    { "type": "arc", "cx": "-Width / 2", "cy": "0", "radius": "Width", "start_deg": 0.0, "end_deg": 90.0, "subcategory": "Opening" },
                    { "type": "circle", "cx": "0", "cy": "0", "radius": "100" },
                    { "type": "dot", "cx": "50", "cy": "50", "radius": "10", "visible": false }
                ]
            }
        });
        let syms = reconstruct_bimc_symbols_from_ir_def(&fdef, "door");
        assert_eq!(syms.len(), 4);
        assert_eq!(syms[0]["line"].as_array().map(Vec::len), Some(3));
        assert_eq!(syms[0]["subcategory"], "Opening");
        assert_eq!(syms[0]["visible"], "Show Swing");
        assert_eq!(syms[1]["arc"]["radius"], "Width");
        assert_eq!(syms[1]["subcategory"], "Opening");
        assert_eq!(syms[2]["arc"]["from"], 0.0);
        assert_eq!(syms[2]["arc"]["to"], 360.0);
        assert_eq!(syms[3]["dot"]["radius"], 10.0);
        assert_eq!(syms[3]["visible"], 0.0);
    }

    #[test]
    fn filters_invalid_bimcraft_subcategory_for_non_hosted_categories() {
        let fdef = json!({
            "symbols_2d": [
                { "type": "line", "start": [0.0, 0.0], "end": [500.0, 0.0], "subcategory": "Opening" },
                { "type": "arc", "start": [0.0, 0.0], "mid": [500.0, 500.0], "end": [1000.0, 0.0], "subcategory": "Thin Lines" }
            ]
        });
        let syms = reconstruct_bimc_symbols_from_ir_def(&fdef, "furniture");
        assert_eq!(syms.len(), 2);
        assert!(syms[0].get("subcategory").is_none());
        assert!(syms[1].get("subcategory").is_none());
        assert!((syms[1]["arc"]["radius"].as_f64().unwrap_or(0.0) - 500.0).abs() < 1e-4);
    }
}
