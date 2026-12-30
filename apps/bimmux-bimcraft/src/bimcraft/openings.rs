use super::helpers::{
    build_box_mesh_bounds, map_bimcraft_category_to_revit, sanitize_key_token, strip_family_prefix,
};
use super::write_types::{ir_value_as_mm, parse_dim_token, ParsedLengthUnit};
use serde_json::{json, Map, Value};
use std::collections::HashMap;

#[derive(Debug, Clone)]
pub(super) struct ProjectOpeningType {
    pub(super) width_mm: f64,
    pub(super) height_mm: f64,
    pub(super) sill_mm: Option<f64>,
    pub(super) operation: Option<String>,
}

pub(super) fn pick_project_opening_family_name(
    cat: &str,
    families_in: Option<&Map<String, Value>>,
) -> String {
    let base = if cat == "door" {
        "Project Door"
    } else {
        "Project Window"
    };
    let mut candidate = base.to_string();
    let mut idx = 2usize;
    while families_in.is_some_and(|f| {
        let cand_tok = sanitize_key_token(&candidate);
        f.keys()
            .any(|k| k == &candidate || sanitize_key_token(k) == cand_tok)
    }) {
        candidate = format!("{} {}", base, idx);
        idx += 1;
    }
    candidate
}

pub(super) fn build_project_opening_family_definition(
    cat: &str,
    fam_name: &str,
    def_key: &str,
    selected_types: &[(&String, &ProjectOpeningType)],
) -> Value {
    let (revit_cat, hosting) = map_bimcraft_category_to_revit(cat);
    let is_window = cat == "window";
    let first = selected_types[0].1;
    let default_w = first.width_mm;
    let default_h = first.height_mm;
    let default_sill = first.sill_mm.unwrap_or(if is_window { 900.0 } else { 0.0 });
    // BIMCraft renders project-type doors/windows (no separate family) as a 50 mm panel on wall center.
    const PANEL_DEPTH_MM: f64 = 50.0;
    let half_d = PANEL_DEPTH_MM * 0.5;

    let mut params_out = vec![
        json!({
            "key": "Width",
            "name": "Width",
            "spec": "length",
            "scope": "type",
            "default": { "value": default_w, "unit": "mm" }
        }),
        json!({
            "key": "Height",
            "name": "Height",
            "spec": "length",
            "scope": "type",
            "default": { "value": default_h, "unit": "mm" }
        }),
    ];
    if is_window {
        params_out.push(json!({
            "key": "Sill_Height",
            "name": "Sill Height",
            "spec": "length",
            "scope": "type",
            "default": { "value": default_sill, "unit": "mm" }
        }));
    }

    let mut types_out = Vec::with_capacity(selected_types.len());
    let mut baked_map = Map::new();
    for (t_name, spec) in selected_types {
        let mut vals = Map::new();
        vals.insert(
            "Width".to_string(),
            json!({ "value": spec.width_mm, "unit": "mm" }),
        );
        vals.insert(
            "Height".to_string(),
            json!({ "value": spec.height_mm, "unit": "mm" }),
        );
        if is_window {
            if let Some(s) = spec.sill_mm {
                vals.insert("Sill Height".to_string(), json!({ "value": s, "unit": "mm" }));
            }
        }
        types_out.push(json!({
            "key": t_name,
            "name": t_name,
            "values": Value::Object(vals),
        }));
        let mesh = build_box_mesh_bounds(
            -spec.width_mm * 0.5,
            spec.width_mm * 0.5,
            -half_d,
            half_d,
            0.0,
            spec.height_mm,
        );
        baked_map.insert((*t_name).clone(), json!({ "mesh": mesh }));
    }

    let fallback_mesh = build_box_mesh_bounds(
        -default_w * 0.5,
        default_w * 0.5,
        -half_d,
        half_d,
        0.0,
        default_h,
    );
    let subcat = if is_window { "Glass" } else { "Panel" };
    let parametric = json!({
        "forms": [
            {
                "id": "panel",
                "kind": "box_extrusion",
                "is_void": false,
                "subcategory": subcat,
                "x0": "-Width / 2",
                "x1": "Width / 2",
                "y0": format!("-{}", half_d),
                "y1": format!("{}", half_d),
                "z0": "0",
                "z1": "Height",
                "fallback_mesh": fallback_mesh,
            }
        ]
    });

    json!({
        "key": def_key,
        "name": fam_name,
        "category": revit_cat,
        "hosting": hosting,
        "provenance": {
            "source_format": "bimcraft",
            "has_mesh_only": false,
        },
        "resolve": {
            "policy": ["library", "parametric", "baked"]
        },
        "parameters": params_out,
        "types": types_out,
        "parametric": parametric,
        "baked": Value::Object(baked_map),
    })
}

/// Returns true when a BIMCraft door/window family has no 3D forms, nested instances,
/// adaptive geometry, or 2D plan symbols, meaning it represents a plain wall opening (ARC-135).
pub(super) fn is_plain_opening_family(fam_val: &Value) -> bool {
    let has_forms = fam_val
        .get("forms")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty());
    let has_nested = fam_val
        .get("nested_instances")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty())
        || fam_val
            .get("nested")
            .and_then(Value::as_array)
            .is_some_and(|a| !a.is_empty());
    let has_adaptive = fam_val.get("adaptive").is_some_and(|v| !v.is_null());
    let has_symbols = fam_val
        .get("symbols")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty());
    !has_forms && !has_nested && !has_adaptive && !has_symbols
}

/// Resolve positive `(Width, Height)` in mm for a door/window insert from family parameter
/// defaults -> family type values -> element instance overrides (matching BIMCraft `opening_dims`).
pub(super) fn resolve_opening_width_height(
    fam_val: &Value,
    fam_name: &str,
    raw_type: &str,
    type_name: &str,
    el: &Value,
    guid_to_name: &HashMap<String, String>,
) -> Option<(f64, f64)> {
    let mut vars: HashMap<String, f64> = HashMap::new();
    if let Some(p_arr) = fam_val.get("parameters").and_then(Value::as_array) {
        for p in p_arr {
            if let (Some(name), Some(val)) = (
                p.get("name").and_then(Value::as_str),
                p.get("value").and_then(Value::as_f64),
            ) {
                if val.is_finite() {
                    vars.insert(name.to_string(), val);
                }
            }
        }
    } else if let Some(p_obj) = fam_val.get("parameters").and_then(Value::as_object) {
        for (name, p) in p_obj {
            if let Some(val) = p
                .get("value")
                .or_else(|| p.get("default"))
                .and_then(Value::as_f64)
            {
                if val.is_finite() {
                    vars.insert(name.clone(), val);
                }
            }
        }
    }

    if let Some(types_map) = fam_val.get("types").and_then(Value::as_object) {
        let type_vals = types_map
            .get(type_name)
            .or_else(|| types_map.get(raw_type))
            .or_else(|| {
                types_map
                    .iter()
                    .find(|(k, _)| strip_family_prefix(fam_name, k) == type_name)
                    .map(|(_, v)| v)
            });
        if let Some(tv_obj) = type_vals.and_then(Value::as_object) {
            for (k, v) in tv_obj {
                if let Some(n) = v.as_f64() {
                    if n.is_finite() {
                        vars.insert(k.clone(), n);
                    }
                }
            }
        }
    }

    if let Some(p_obj) = el.get("params").and_then(Value::as_object) {
        for (k, v) in p_obj {
            if let Some(n) = v.as_f64() {
                if n.is_finite() {
                    let pname = guid_to_name.get(k).map(String::as_str).unwrap_or(k.as_str());
                    vars.insert(pname.to_string(), n);
                }
            }
        }
    }

    let lookup = |target: &str| -> Option<f64> {
        vars.get(target).copied().or_else(|| {
            vars.iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(target))
                .map(|(_, &v)| v)
        })
    };
    let width = lookup("Width")?;
    let height = lookup("Height")?;
    if width.is_finite() && height.is_finite() && width > 1.0 && height > 1.0 {
        Some((width, height))
    } else {
        None
    }
}


/// Resolve BIMCraft `flip_hand` from IR `hand` (and optional `extensions.hinge_side`).
///
/// Sign convention:
/// - BIMCraft (`render.rs`, `family.rs`): wall tangent `u = (ux, uy)` runs `start -> end`.
///   `flip_hand = false` places the hinge at the start jamb (`-u`), while `flip_hand = true`
///   places the hinge at the end jamb (`+u`).
/// - Revit / IR (`M_Single-Flush`, `HandOrientation`): `hand` points TOWARD the physical
///   hinge jamb. Thus `dot(hand, u) > 0` means hinge at `+u` (end jamb) -> `flip_hand = true`,
///   and `dot(hand, u) < 0` means hinge at `-u` (start jamb) -> `flip_hand = false`.
/// - Optional `extensions.hinge_side` overrides `hand` when explicitly set:
///   `"start"` / `"left"` / `"minus_u"` -> `false`; `"end"` / `"right"` / `"plus_u"` -> `true`;
///   or a `[hx, hy, ...]` direction vector pointing toward the hinge jamb.
pub(super) fn resolve_opening_flip_hand(el: &Value, ux: f64, uy: f64) -> bool {
    if let Some(hs) = el.get("extensions").and_then(|x| x.get("hinge_side")) {
        if let Some(s) = hs.as_str() {
            match s.trim().to_ascii_lowercase().as_str() {
                "start" | "left" | "minus_u" | "-u" => return false,
                "end" | "right" | "plus_u" | "+u" => return true,
                _ => {}
            }
        } else if let Some(arr) = hs.as_array() {
            if let (Some(hx), Some(hy)) = (
                arr.first().and_then(Value::as_f64).filter(|v| v.is_finite()),
                arr.get(1).and_then(Value::as_f64).filter(|v| v.is_finite()),
            ) {
                let dot = hx * ux + hy * uy;
                if dot.abs() > 1e-9 {
                    return dot > 0.0;
                }
            }
        }
    }
    if let Some((hx, hy)) = el.get("hand").and_then(Value::as_array).and_then(|a| {
        Some((
            a.first()?.as_f64().filter(|v| v.is_finite())?,
            a.get(1)?.as_f64().filter(|v| v.is_finite())?,
        ))
    }) {
        let dot = hx * ux + hy * uy;
        if dot.abs() > 1e-9 {
            return dot > 0.0;
        }
    }
    el.get("extensions")
        .and_then(|x| x.get("bimcraft_flip_hand"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// Parse structured `(width_mm, height_mm)` dimensions from an opening type name such as
/// `"0610 x 0610mm"`, `"0915 x 2134mm"`, `"900x2100"`, `"1200×1500 mm"`, `"36\" x 84\""`,
/// `"0.9 x 2.1m"`, or `"900 х 2100 мм"`.
pub(super) fn parse_opening_dims_from_type_name(type_name: &str) -> Option<(f64, f64)> {
    const MIN_OPENING_MM: f64 = 100.0;
    const MAX_OPENING_MM: f64 = 20_000.0;

    let mut pos = 0;
    while pos < type_name.len() {
        let ch = type_name[pos..].chars().next()?;
        if ch.is_ascii_digit() {
            // Avoid starting in the middle of an identifier token like "W200x300" is OK,
            // but skip mid-number positions (preceded by digit or decimal point).
            let prev = type_name[..pos].chars().next_back();
            let mid_num = prev.is_some_and(|p| p.is_ascii_digit() || p == '.');
            if !mid_num {
                if let Some((v1, u1, len1)) = parse_dim_token(&type_name[pos..]) {
                    let after1 = type_name[pos + len1..].trim_start();
                    if let Some(sep_ch) = after1.chars().next() {
                        if matches!(sep_ch, 'x' | 'X' | '×' | 'х' | 'Х' | '*') {
                            let after_sep = after1[sep_ch.len_utf8()..].trim_start();
                            if let Some((v2, u2, _len2)) = parse_dim_token(after_sep) {
                                // Inherit unit when only one side carries it (e.g. "0610 x 0610mm", "0.9 x 2.1m")
                                let eff_u1 = if u1 == ParsedLengthUnit::None { u2 } else { u1 };
                                let eff_u2 = if u2 == ParsedLengthUnit::None { u1 } else { u2 };
                                let w_mm = v1 * eff_u1.to_mm_factor();
                                let h_mm = v2 * eff_u2.to_mm_factor();
                                if w_mm.is_finite()
                                    && h_mm.is_finite()
                                    && (MIN_OPENING_MM..=MAX_OPENING_MM).contains(&w_mm)
                                    && (MIN_OPENING_MM..=MAX_OPENING_MM).contains(&h_mm)
                                {
                                    return Some((w_mm, h_mm));
                                }
                            }
                        }
                    }
                }
            }
        }
        pos += ch.len_utf8();
    }
    None
}

pub(super) fn match_opening_param_kind(key: &str) -> Option<(u8, u8)> {
    // Returns (dim_slot: 0=width, 1=height, 2=sill; priority: 0=exact, 1=rough)
    match key.trim().to_lowercase().as_str() {
        "width" | "ширина" => Some((0, 0)),
        "rough width" | "rough_width" | "примерная ширина" => Some((0, 1)),
        "height" | "высота" => Some((1, 0)),
        "rough height" | "rough_height" | "примерная высота" => Some((1, 1)),
        "sill height" | "sill_height" | "sill" | "высота нижнего бруса" | "высота подоконника" => {
            Some((2, 0))
        }
        _ => None,
    }
}

pub(super) fn scan_opening_param_map(
    map: &Map<String, Value>,
    unit_scale: f64,
    width: &mut Option<(f64, u8)>,
    height: &mut Option<(f64, u8)>,
    sill: &mut Option<f64>,
) {
    for (k, v) in map {
        let Some((slot, prio)) = match_opening_param_kind(k) else {
            continue;
        };
        match slot {
            0 => {
                if let Some(mm) = ir_value_as_mm(v, unit_scale).filter(|x| *x > 0.0) {
                    if width.is_none_or(|(_, cur_p)| prio < cur_p) {
                        *width = Some((mm, prio));
                    }
                }
            }
            1 => {
                if let Some(mm) = ir_value_as_mm(v, unit_scale).filter(|x| *x > 0.0) {
                    if height.is_none_or(|(_, cur_p)| prio < cur_p) {
                        *height = Some((mm, prio));
                    }
                }
            }
            2 if sill.is_none() => {
                *sill = ir_value_as_mm(v, unit_scale);
            }
            _ => {}
        }
    }
}

pub(super) fn parse_explicit_dims_value(v: &Value, ux: f64, uy: f64) -> (Option<f64>, Option<f64>) {
    if let Some(arr) = v.as_array() {
        if arr.len() == 2 {
            // Either [w_mm, h_mm] OR [[min_x, min_y, min_z], [max_x, max_y, max_z]]
            if let (Some(w), Some(h)) = (
                arr[0].as_f64().filter(|x| x.is_finite() && *x > 0.0),
                arr[1].as_f64().filter(|x| x.is_finite() && *x > 0.0),
            ) {
                return (Some(w), Some(h));
            }
            if let (Some(mn), Some(mx)) = (arr[0].as_array(), arr[1].as_array()) {
                if mn.len() >= 3 && mx.len() >= 3 {
                    if let (Some(x0), Some(y0), Some(z0), Some(x1), Some(y1), Some(z1)) = (
                        mn[0].as_f64(),
                        mn[1].as_f64(),
                        mn[2].as_f64(),
                        mx[0].as_f64(),
                        mx[1].as_f64(),
                        mx[2].as_f64(),
                    ) {
                        let dx = (x1 - x0).abs();
                        let dy = (y1 - y0).abs();
                        let dz = (z1 - z0).abs();
                        let w = if ux.abs() >= uy.abs() { dx } else { dy };
                        return (
                            (w.is_finite() && w > 0.0).then_some(w),
                            (dz.is_finite() && dz > 0.0).then_some(dz),
                        );
                    }
                }
            }
        }
    } else if let Some(obj) = v.as_object() {
        let w = obj
            .get("width_mm")
            .or_else(|| obj.get("width"))
            .and_then(|x| ir_value_as_mm(x, 1.0))
            .filter(|x| *x > 0.0);
        let h = obj
            .get("height_mm")
            .or_else(|| obj.get("height"))
            .and_then(|x| ir_value_as_mm(x, 1.0))
            .filter(|x| *x > 0.0);
        if w.is_some() || h.is_some() {
            return (w, h);
        }
        if let (Some(mn), Some(mx)) = (
            obj.get("min").and_then(Value::as_array),
            obj.get("max").and_then(Value::as_array),
        ) {
            if mn.len() >= 3 && mx.len() >= 3 {
                if let (Some(x0), Some(y0), Some(z0), Some(x1), Some(y1), Some(z1)) = (
                    mn[0].as_f64(),
                    mn[1].as_f64(),
                    mn[2].as_f64(),
                    mx[0].as_f64(),
                    mx[1].as_f64(),
                    mx[2].as_f64(),
                ) {
                    let dx = (x1 - x0).abs();
                    let dy = (y1 - y0).abs();
                    let dz = (z1 - z0).abs();
                    let w = if ux.abs() >= uy.abs() { dx } else { dy };
                    return (
                        (w.is_finite() && w > 0.0).then_some(w),
                        (dz.is_finite() && dz > 0.0).then_some(dz),
                    );
                }
            }
        }
    }
    (None, None)
}

pub(super) fn extract_opening_dims_from_ir_fields(el: &Value, ux: f64, uy: f64) -> (Option<f64>, Option<f64>) {
    let mut width = el
        .get("width_mm")
        .and_then(|v| ir_value_as_mm(v, 1.0))
        .filter(|x| *x > 0.0);
    let mut height = el
        .get("height_mm")
        .and_then(|v| ir_value_as_mm(v, 1.0))
        .filter(|x| *x > 0.0);

    for container in [Some(el), el.get("extensions")] {
        let Some(c) = container else { continue };
        for field in ["opening_dims_mm", "size_mm", "bbox_mm"] {
            if let Some(val) = c.get(field) {
                let (w, h) = parse_explicit_dims_value(val, ux, uy);
                if width.is_none() {
                    width = w;
                }
                if height.is_none() {
                    height = h;
                }
            }
        }
    }
    (width, height)
}

pub(super) fn lookup_bimc_family_opening_dims(
    project: &Map<String, Value>,
    fam_name: &str,
    type_name: &str,
) -> (Option<f64>, Option<f64>, Option<f64>) {
    let Some(fam) = project
        .get("families")
        .and_then(Value::as_object)
        .and_then(|m| m.get(fam_name))
    else {
        return (None, None, None);
    };
    let mut width: Option<(f64, u8)> = None;
    let mut height: Option<(f64, u8)> = None;
    let mut sill: Option<f64> = None;

    if let Some(tvals) = fam
        .get("types")
        .and_then(Value::as_object)
        .and_then(|t| t.get(type_name))
        .and_then(Value::as_object)
    {
        scan_opening_param_map(tvals, 1.0, &mut width, &mut height, &mut sill);
    }
    if let Some(params) = fam.get("parameters").and_then(Value::as_array) {
        for p in params {
            let pname = p.get("name").and_then(Value::as_str).unwrap_or("");
            let Some((slot, prio)) = match_opening_param_kind(pname) else {
                continue;
            };
            let Some(val) = p.get("value") else { continue };
            match slot {
                0 => {
                    if let Some(mm) = ir_value_as_mm(val, 1.0).filter(|x| *x > 0.0) {
                        if width.is_none_or(|(_, cur_p)| prio < cur_p) {
                            width = Some((mm, prio));
                        }
                    }
                }
                1 => {
                    if let Some(mm) = ir_value_as_mm(val, 1.0).filter(|x| *x > 0.0) {
                        if height.is_none_or(|(_, cur_p)| prio < cur_p) {
                            height = Some((mm, prio));
                        }
                    }
                }
                2 if sill.is_none() => {
                    sill = ir_value_as_mm(val, 1.0);
                }
                _ => {}
            }
        }
    }
    (width.map(|(w, _)| w), height.map(|(h, _)| h), sill)
}

pub(super) fn lookup_bimc_project_opening_type_dims(
    project: &Map<String, Value>,
    cat_s: &str,
    type_name: &str,
) -> (Option<f64>, Option<f64>, Option<f64>) {
    let Some(to) = project
        .get("types")
        .and_then(|t| t.get(cat_s))
        .and_then(Value::as_object)
        .and_then(|m| m.get(type_name))
        .and_then(Value::as_object)
    else {
        return (None, None, None);
    };
    let w = to
        .get("width")
        .and_then(Value::as_f64)
        .filter(|x| x.is_finite() && *x > 0.0);
    let h = to
        .get("height")
        .and_then(Value::as_f64)
        .filter(|x| x.is_finite() && *x > 0.0);
    let s = to.get("sill").and_then(Value::as_f64).filter(|x| x.is_finite());
    (w, h, s)
}

pub(super) fn extract_opening_dims_from_base(
    project: &Map<String, Value>,
    base_guid_to_name: &HashMap<String, String>,
    existing_rec: Option<&Map<String, Value>>,
    cat_s: &str,
    fam_name: &str,
    type_name: &str,
) -> (Option<f64>, Option<f64>, Option<f64>) {
    let mut width: Option<f64> = None;
    let mut height: Option<f64> = None;
    let mut sill: Option<f64> = None;

    // 1. Incoming target family/type or project opening type already present in `--base`
    //    MUST be consulted first so changing an existing opening's `type_name` never copies
    //    the old type's dimensions into the new type.
    if !type_name.is_empty() {
        let (bw, bh, bs) = lookup_bimc_family_opening_dims(project, fam_name, type_name);
        width = width.or(bw);
        height = height.or(bh);
        sill = sill.or(bs);
        if width.is_none() || height.is_none() {
            let (bw, bh, bs) = lookup_bimc_project_opening_type_dims(project, cat_s, type_name);
            width = width.or(bw);
            height = height.or(bh);
            sill = sill.or(bs);
        }
    }

    // 2. Existing `--base` opening record's currently bound family/type or project opening type,
    //    ONLY when its type matches the incoming target `type_name` (or incoming `type_name` is empty).
    if (width.is_none() || height.is_none()) && existing_rec.is_some() {
        if let Some(rec) = existing_rec {
            let resolve = |raw: &str| -> String {
                base_guid_to_name
                    .get(raw)
                    .cloned()
                    .unwrap_or_else(|| raw.to_string())
            };
            let rec_fam = rec
                .get("family")
                .and_then(Value::as_str)
                .map(resolve)
                .filter(|s| !s.is_empty());
            let rec_ty = rec
                .get("type")
                .and_then(Value::as_str)
                .map(resolve)
                .filter(|s| !s.is_empty());

            if let (Some(rf), Some(rt)) = (rec_fam.as_deref(), rec_ty.as_deref()) {
                let short_ty = rt.strip_prefix(&format!("{rf}: ")).unwrap_or(rt);
                let type_matches = type_name.is_empty() || short_ty == type_name;
                let fam_matches = fam_name.is_empty() || rf == fam_name;
                if type_matches && fam_matches {
                    let (bw, bh, bs) = lookup_bimc_family_opening_dims(project, rf, short_ty);
                    width = width.or(bw);
                    height = height.or(bh);
                    sill = sill.or(bs);
                }
            } else if let Some(rt) = rec_ty.as_deref() {
                if type_name.is_empty() || rt == type_name {
                    let (bw, bh, bs) = lookup_bimc_project_opening_type_dims(project, cat_s, rt);
                    width = width.or(bw);
                    height = height.or(bh);
                    sill = sill.or(bs);
                }
            }
        }
    }

    (width, height, sill)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn extract_opening_dims_from_ir_def(
    fdef: Option<&Value>,
    fam_name: &str,
    type_name: &str,
    el: &Value,
    is_window: bool,
    unit_scale: f64,
    project: &Map<String, Value>,
    base_guid_to_name: &HashMap<String, String>,
    existing_rec: Option<&Map<String, Value>>,
    ux: f64,
    uy: f64,
    sync_key: &str,
    diagnostics: &mut Vec<Value>,
) -> (f64, f64, f64) {
    let def_w = if is_window { 1200.0 } else { 900.0 };
    let def_h = if is_window { 1500.0 } else { 2100.0 };
    let def_sill = if is_window { 900.0 } else { 0.0 };
    let cat_s = if is_window { "window" } else { "door" };

    // Priority 1: Explicit width/height parameters on IR element `parameters`/`params`
    // or `family_definitions` type values / parameter defaults (exact beats Rough *).
    let mut p1_width: Option<(f64, u8)> = None;
    let mut p1_height: Option<(f64, u8)> = None;
    let mut sill: Option<f64> = None;

    for key in ["parameters", "params"] {
        if let Some(ep) = el.get(key).and_then(Value::as_object) {
            scan_opening_param_map(ep, unit_scale, &mut p1_width, &mut p1_height, &mut sill);
        }
    }
    if let Some(fd) = fdef {
        if let Some(types) = fd.get("types").and_then(Value::as_array) {
            if let Some(t_obj) = types.iter().find(|t| {
                t.get("name").and_then(Value::as_str) == Some(type_name)
                    || t.get("key").and_then(Value::as_str) == Some(type_name)
            }) {
                if let Some(vals) = t_obj.get("values").and_then(Value::as_object) {
                    scan_opening_param_map(vals, 1.0, &mut p1_width, &mut p1_height, &mut sill);
                }
            }
        }
        if let Some(params) = fd.get("parameters").and_then(Value::as_array) {
            for p in params {
                let pname = p
                    .get("name")
                    .or_else(|| p.get("key"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let Some((slot, prio)) = match_opening_param_kind(pname) else {
                    continue;
                };
                let Some(dv) = p.get("default") else { continue };
                match slot {
                    0 => {
                        if let Some(mm) = ir_value_as_mm(dv, 1.0).filter(|x| *x > 0.0) {
                            if p1_width.is_none_or(|(_, cur_p)| prio < cur_p) {
                                p1_width = Some((mm, prio));
                            }
                        }
                    }
                    1 => {
                        if let Some(mm) = ir_value_as_mm(dv, 1.0).filter(|x| *x > 0.0) {
                            if p1_height.is_none_or(|(_, cur_p)| prio < cur_p) {
                                p1_height = Some((mm, prio));
                            }
                        }
                    }
                    2 if sill.is_none() => {
                        sill = ir_value_as_mm(dv, 1.0);
                    }
                    _ => {}
                }
            }
        }
    }

    let mut width: Option<f64> = p1_width.map(|(w, _)| w);
    let mut height: Option<f64> = p1_height.map(|(h, _)| h);

    // Priority 2: Explicit `bbox_mm` / `opening_dims_mm` / `size_mm` / `width_mm` / `height_mm`
    if width.is_none() || height.is_none() {
        let (fw, fh) = extract_opening_dims_from_ir_fields(el, ux, uy);
        width = width.or(fw);
        height = height.or(fh);
    }

    // Priority 3: Existing `--base` opening family/type `Width`/`Height` parameters
    if width.is_none() || height.is_none() || sill.is_none() {
        let (bw, bh, bs) = extract_opening_dims_from_base(
            project,
            base_guid_to_name,
            existing_rec,
            cat_s,
            fam_name,
            type_name,
        );
        width = width.or(bw);
        height = height.or(bh);
        sill = sill.or(bs);
    }

    // Priority 4: Structured type-name dimension parsing (e.g. "0610 x 0610mm", "36\" x 84\"")
    if width.is_none() || height.is_none() {
        if let Some((tw, th)) = parse_opening_dims_from_type_name(type_name) {
            width = width.or(Some(tw));
            height = height.or(Some(th));
        }
    }

    // Priority 5: Fallback to defaults WITH explicit warning diagnostic
    let used_fallback_w = width.is_none();
    let used_fallback_h = height.is_none();
    let final_w = width.unwrap_or(def_w);
    let final_h = height.unwrap_or(def_h);
    let final_sill = sill.unwrap_or(def_sill);

    if used_fallback_w || used_fallback_h {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_OPENING_DIMS_FALLBACK",
            "message": format!(
                "Opening '{sync_key}' ({cat_s}, family '{fam_name}', type '{type_name}') lacked explicit dimensions, --base type dims, and parseable type-name size; fell back to {}x{} mm.",
                final_w.round() as i64,
                final_h.round() as i64
            ),
            "metrics": {
                "sync_key": sync_key,
                "category": cat_s,
                "family_name": fam_name,
                "type_name": type_name,
                "fallback_width_mm": final_w,
                "fallback_height_mm": final_h,
                "width_fallback": used_fallback_w,
                "height_fallback": used_fallback_h
            }
        }));
    }

    (final_w, final_h, final_sill)
}
