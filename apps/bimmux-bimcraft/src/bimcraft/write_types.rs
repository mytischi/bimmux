use super::helpers::deterministic_guid;
use super::wall_profile::WallTypeGeom;
use super::write_params::ensure_library_entry;
use crate::json_mut::object_mut;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};

pub(super) fn ensure_required_types_buckets(project: &mut Map<String, Value>) {
    let types = object_mut(project, "types");
    for req in [
        "wall",
        "floor",
        "door",
        "window",
        "column",
        "roof",
        "ceiling",
        "railing",
        "toposolid",
    ] {
        types
            .entry(req.to_string())
            .or_insert_with(|| Value::Object(Map::new()));
    }
}

pub(super) fn normalize_bimc_color_rgb(val: Option<&Value>) -> [u8; 3] {
    let Some(arr) = val.and_then(Value::as_array) else {
        return [180, 180, 180];
    };
    if arr.len() < 3 {
        return [180, 180, 180];
    }
    let raw: Vec<f64> = arr.iter().take(3).filter_map(Value::as_f64).collect();
    if raw.len() < 3 {
        return [180, 180, 180];
    }
    let normalized = raw.iter().all(|v| (0.0..=1.0).contains(v))
        && raw.iter().any(|v| *v > 0.0 && *v < 1.0);
    let to_u8 = |v: f64| -> u8 {
        let scaled = if normalized { v * 255.0 } else { v };
        scaled.round().clamp(0.0, 255.0) as u8
    };
    [to_u8(raw[0]), to_u8(raw[1]), to_u8(raw[2])]
}

pub(super) fn normalize_bimc_transparency(val: Option<&Value>) -> Option<u8> {
    let tr = val.and_then(Value::as_f64)?;
    if !tr.is_finite() || tr < 0.0 {
        return None;
    }
    let pct = if tr > 0.0 && tr <= 1.0 { tr * 100.0 } else { tr };
    Some(pct.round().clamp(0.0, 100.0) as u8)
}

pub(super) fn ensure_bimc_material(
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    mat_name: &str,
) -> String {
    let lib = object_mut(project, "library");
    let mat_guid = ensure_library_entry(lib, next_id, "material", mat_name);
    let mats = object_mut(project, "materials");
    mats.entry(mat_name.to_string())
        .or_insert_with(|| json!({ "color": [180, 180, 180] }));
    mat_guid
}

pub(super) fn normalize_bimc_layer_function(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "structure" => "structure",
        "substrate" => "substrate",
        "thermal" | "insulation" => "thermal",
        "membrane" => "membrane",
        "finish" | "finish1" | "finish2" => "finish",
        _ => "structure",
    }
}

pub(super) fn build_guid_to_name_from_project(project: &Map<String, Value>) -> HashMap<String, String> {
    let mut out = HashMap::new();
    if let Some(lib) = project.get("library").and_then(Value::as_object) {
        for entry in lib.values() {
            if let (Some(g), Some(n)) = (
                entry.get("guid").and_then(Value::as_str),
                entry.get("name").and_then(Value::as_str),
            ) {
                out.insert(g.to_string(), n.to_string());
            }
        }
    }
    out
}

pub(super) fn resolve_curtain_wall_envelope(
    project: &Map<String, Value>,
    type_name: &str,
) -> Option<(f64, f64)> {
    let types = project.get("types").and_then(Value::as_object)?;
    let wall_t = types
        .get("wall")
        .and_then(Value::as_object)
        .and_then(|m| m.get(type_name))?;
    let layout = wall_t.get("curtain").filter(|v| v.is_object())?;
    let guid_to_name = build_guid_to_name_from_project(project);
    let resolve = |raw: &str| -> String {
        guid_to_name
            .get(raw)
            .cloned()
            .unwrap_or_else(|| raw.to_string())
    };
    let panels_map = types.get("curtain_panel").and_then(Value::as_object);
    let mullions_map = types.get("mullion").and_then(Value::as_object);

    let mut reach: Option<(f64, f64)> = None;
    let mut add = |offset: f64, size: f64| {
        let (front, back) = (offset + size * 0.5, size * 0.5 - offset);
        reach = Some(reach.map_or((front, back), |(f, b)| (f.max(front), b.max(back))));
    };

    if let Some(rows) = layout.get("panels").and_then(Value::as_array) {
        for row in rows {
            if let Some(cols) = row.as_array() {
                for p in cols {
                    if let Some(pr) = p.as_str() {
                        let pn = resolve(pr);
                        if let Some(pt) = panels_map.and_then(|m| m.get(&pn)) {
                            add(
                                pt.get("offset").and_then(Value::as_f64).unwrap_or(0.0),
                                pt.get("thickness").and_then(Value::as_f64).unwrap_or(0.0),
                            );
                        }
                    }
                }
            }
        }
    }
    if let Some(dp) = layout.get("default_panel").and_then(Value::as_str) {
        let pn = resolve(dp);
        if let Some(pt) = panels_map.and_then(|m| m.get(&pn)) {
            add(
                pt.get("offset").and_then(Value::as_f64).unwrap_or(0.0),
                pt.get("thickness").and_then(Value::as_f64).unwrap_or(0.0),
            );
        }
    }
    let mut visit_pick = |pick: &Value| {
        if let Some(mr) = pick.get("type").and_then(Value::as_str) {
            let mn = resolve(mr);
            if let Some(mt) = mullions_map.and_then(|m| m.get(&mn)) {
                let depth = mt
                    .get("profile")
                    .and_then(|p| p.get("depth"))
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                let off_y = mt.get("offset_y").and_then(Value::as_f64).unwrap_or(0.0);
                add(off_y, depth);
            }
        }
    };
    for grid_key in ["vertical", "horizontal"] {
        if let Some(rows) = layout.get(grid_key).and_then(Value::as_array) {
            for row in rows {
                if let Some(cols) = row.as_array() {
                    for pick in cols {
                        if pick.is_object() {
                            visit_pick(pick);
                        }
                    }
                }
            }
        }
    }
    if let Some(borders) = layout.get("borders").and_then(Value::as_object) {
        for side in ["left", "right", "bottom", "top"] {
            if let Some(pick) = borders.get(side).filter(|v| v.is_object()) {
                visit_pick(pick);
            }
        }
    }

    let (front, back) = reach.unwrap_or((0.0, 0.0));
    let thickness = wall_t
        .get("thickness")
        .and_then(Value::as_f64)
        .filter(|t| *t > 0.0)
        .unwrap_or(front + back);
    Some((thickness, front))
}

pub(super) fn resolve_plain_wall_type_geom(project: &Map<String, Value>, type_name: &str) -> Option<WallTypeGeom> {
    let wall_t = project
        .get("types")
        .and_then(|t| t.get("wall"))
        .and_then(Value::as_object)
        .and_then(|m| m.get(type_name))?;
    if wall_t.get("curtain").is_some_and(Value::is_object) {
        return None;
    }
    let mut sum_th = wall_t.get("thickness").and_then(Value::as_f64).unwrap_or(0.0);
    let mut core_span_opt: Option<(f64, f64)> = None;
    if let Some(layers) = wall_t.get("layers").and_then(Value::as_array) {
        let mut acc = 0.0f64;
        for l in layers {
            let th = l.get("thickness").and_then(Value::as_f64).unwrap_or(0.0).max(0.0);
            let fn_s = l
                .get("function")
                .and_then(Value::as_str)
                .unwrap_or("structure");
            if fn_s.eq_ignore_ascii_case("structure") {
                core_span_opt = Some((core_span_opt.map_or(acc, |c| c.0), acc + th));
            }
            acc += th;
        }
        if sum_th <= 0.0 && acc > 0.0 {
            sum_th = acc;
        }
    }
    if sum_th > 0.0 {
        Some(WallTypeGeom {
            thickness_mm: sum_th,
            core_span: core_span_opt.unwrap_or((0.0, sum_th)),
        })
    } else {
        None
    }
}

pub(super) fn sync_ir_system_types_to_bimc(
    ir_obj: &Map<String, Value>,
    ir_elements: &[Value],
    ir_elem_thickness_by_type: &HashMap<(String, String), f64>,
    fallback_warned_types: &mut HashSet<(String, String)>,
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    diagnostics: &mut Vec<Value>,
) {
    let Some(stypes) = ir_obj.get("system_types").and_then(Value::as_array) else {
        return;
    };

    // Pass A: mullions and curtain panels first so curtain walls can resolve their thickness/envelope.
    for st in stypes {
        let kind = st.get("kind").and_then(Value::as_str).unwrap_or("");
        let Some(name) = st.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
            continue;
        };
        match kind {
            "mullion" => {
                let already = project
                    .get("types")
                    .and_then(|t| t.get("mullion"))
                    .and_then(Value::as_object)
                    .is_some_and(|m| m.contains_key(name));
                if already {
                    continue;
                }
                let mat_ref = st
                    .get("material")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(|m| ensure_bimc_material(project, next_id, m))
                    .unwrap_or_default();
                let lib = object_mut(project, "library");
                let _ = ensure_library_entry(lib, next_id, "type:mullion", name);
                let m_map = object_mut(object_mut(project, "types"), "mullion");
                m_map.insert(
                    name.to_string(),
                    crate::curtain_source::mullion_type_to_bimcraft(st, &mat_ref),
                );
            }
            "curtain_panel" => {
                let already = project
                    .get("types")
                    .and_then(|t| t.get("curtain_panel"))
                    .and_then(Value::as_object)
                    .is_some_and(|m| m.contains_key(name));
                if already {
                    continue;
                }
                let thickness = st
                    .get("thickness_mm")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .unwrap_or(24.0);
                let offset = st
                    .get("offset_mm")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite())
                    .unwrap_or(0.0);
                let mat_ref = st
                    .get("material")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(|m| ensure_bimc_material(project, next_id, m))
                    .unwrap_or_default();
                let lib = object_mut(project, "library");
                let _ = ensure_library_entry(lib, next_id, "type:curtainpanel", name);
                let p_map = object_mut(object_mut(project, "types"), "curtain_panel");
                p_map.insert(
                    name.to_string(),
                    json!({
                        "thickness": thickness,
                        "offset": offset,
                        "material": mat_ref
                    }),
                );
            }
            _ => {}
        }
    }

    // Pass B: compound wall, floor, roof, ceiling, and curtain wall types.
    for st in stypes {
        let kind = st.get("kind").and_then(Value::as_str).unwrap_or("");
        if !matches!(kind, "wall" | "floor" | "roof" | "ceiling") {
            continue;
        }
        let Some(name) = st.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
            continue;
        };
        let already = project
            .get("types")
            .and_then(|t| t.get(kind))
            .and_then(Value::as_object)
            .is_some_and(|m| m.contains_key(name));
        if already {
            continue;
        }

        if kind == "wall" {
            if let Some(restored) = crate::curtain_source::restore_type(
                project,
                next_id,
                st,
                ensure_bimc_material,
                ensure_library_entry,
            ) {
                if let Some(lib) = project.get_mut("library").and_then(Value::as_object_mut) {
                    let _ = ensure_library_entry(lib, next_id, "type:wall", name);
                }
                object_mut(object_mut(project, "types"), "wall")
                    .insert(name.to_string(), restored);
                continue;
            }
            if let Some(curtain) = st.get("curtain").and_then(Value::as_object) {
                // Find column/row segments from the first IR wall element using this curtain wall type.
                let mut col_segs: Vec<f64> = Vec::new();
                let mut row_segs: Vec<f64> = Vec::new();
                for el in ir_elements {
                    if el.get("kind").and_then(Value::as_str) == Some("wall")
                        && el.get("type_name").and_then(Value::as_str) == Some(name)
                    {
                        if let Some(c) = el.get("curtain").and_then(Value::as_object) {
                            col_segs = c
                                .get("columns")
                                .and_then(Value::as_array)
                                .map(|a| {
                                    a.iter()
                                        .filter_map(Value::as_f64)
                                        .filter(|v| v.is_finite() && *v >= 10.0)
                                        .collect()
                                })
                                .unwrap_or_default();
                            row_segs = c
                                .get("rows")
                                .and_then(Value::as_array)
                                .map(|a| {
                                    a.iter()
                                        .filter_map(Value::as_f64)
                                        .filter(|v| v.is_finite() && *v >= 10.0)
                                        .collect()
                                })
                                .unwrap_or_default();
                            if !col_segs.is_empty() && !row_segs.is_empty() {
                                break;
                            }
                        }
                    }
                }
                if col_segs.is_empty() {
                    col_segs.push(1500.0);
                }
                if row_segs.is_empty() {
                    row_segs.push(2400.0);
                }
                col_segs.truncate(64);
                row_segs.truncate(64);
                let nc = col_segs.len();
                let nr = row_segs.len();

                let ensure_panel_ref =
                    |proj: &mut Map<String, Value>, nid: &mut u64, pname: &str| -> String {
                        let exists = proj
                            .get("types")
                            .and_then(|t| t.get("curtain_panel"))
                            .and_then(Value::as_object)
                            .is_some_and(|m| m.contains_key(pname));
                        if !exists {
                            object_mut(object_mut(proj, "types"), "curtain_panel")
                                .insert(
                                    pname.to_string(),
                                    json!({ "thickness": 24.0, "offset": 0.0, "material": "" }),
                                );
                        }
                        let lib = object_mut(proj, "library");
                        ensure_library_entry(lib, nid, "type:curtainpanel", pname)
                    };
                let ensure_mullion_ref =
                    |proj: &mut Map<String, Value>, nid: &mut u64, mname: &str| -> String {
                        let exists = proj
                            .get("types")
                            .and_then(|t| t.get("mullion"))
                            .and_then(Value::as_object)
                            .is_some_and(|m| m.contains_key(mname));
                        if !exists {
                            object_mut(object_mut(proj, "types"), "mullion")
                                .insert(
                                    mname.to_string(),
                                    json!({
                                        "profile": { "kind": "rectangular", "width": 50.0, "depth": 150.0 },
                                        "offset_x": 0.0,
                                        "offset_y": 50.0,
                                        "material": ""
                                    }),
                                );
                        }
                        let lib = object_mut(proj, "library");
                        ensure_library_entry(lib, nid, "type:mullion", mname)
                    };

                let panel_name_opt = curtain
                    .get("panel")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty());
                let panel_guid = panel_name_opt.map(|p| ensure_panel_ref(project, next_id, p));
                let mullions_obj = curtain.get("mullions").and_then(Value::as_object);
                let pick_m = |proj: &mut Map<String, Value>, nid: &mut u64, key: &str| -> Value {
                    match mullions_obj
                        .and_then(|m| m.get(key))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        Some(mn) => json!({ "type": ensure_mullion_ref(proj, nid, mn) }),
                        None => Value::Null,
                    }
                };
                let v_pick = pick_m(project, next_id, "vertical");
                let h_pick = pick_m(project, next_id, "horizontal");
                let b_left = pick_m(project, next_id, "left");
                let b_right = pick_m(project, next_id, "right");
                let b_bottom = pick_m(project, next_id, "bottom");
                let b_top = pick_m(project, next_id, "top");

                let panel_cell = panel_guid.as_ref().map_or(Value::Null, |g| json!(g));
                let panels_grid = vec![vec![panel_cell; nc]; nr];
                let vert_grid = vec![vec![v_pick; nc]; nr];
                let horiz_grid = vec![vec![h_pick; nc]; nr];
                let continuous = curtain
                    .get("continuous")
                    .and_then(Value::as_str)
                    .filter(|s| *s == "horizontal")
                    .unwrap_or("vertical");

                let mut layout_obj = json!({
                    "columns": { "segments": col_segs, "fit": "flexible", "justify": "start" },
                    "rows": { "segments": row_segs, "fit": "flexible", "justify": "start" },
                    "panels": panels_grid,
                    "vertical": vert_grid,
                    "horizontal": horiz_grid,
                    "borders": {
                        "left": b_left,
                        "right": b_right,
                        "bottom": b_bottom,
                        "top": b_top
                    },
                    "continuous": continuous,
                    "min_panel": 50.0
                });
                if let Some(pn) = panel_name_opt {
                    layout_obj["default_panel"] = json!(pn);
                }

                let lib = object_mut(project, "library");
                let _ = ensure_library_entry(lib, next_id, "type:wall", name);
                object_mut(object_mut(project, "types"), "wall")
                    .insert(
                        name.to_string(),
                        json!({ "thickness": 0.0, "curtain": layout_obj }),
                    );
                if let Some((th, _)) = resolve_curtain_wall_envelope(project, name) {
                    if let Some(wt) = project
                        .get_mut("types")
                        .and_then(|t| t.get_mut("wall"))
                        .and_then(Value::as_object_mut)
                        .and_then(|m| m.get_mut(name))
                        .and_then(Value::as_object_mut)
                    {
                        wt.insert("thickness".to_string(), json!(th));
                    }
                }
                continue;
            }
        }

        // Plain layered wall / floor / roof / ceiling type
        let mut out_layers = Vec::new();
        let mut layer_sum = 0.0f64;
        let mut has_variable = false;
        if let Some(layers) = st.get("layers").and_then(Value::as_array) {
            for l in layers.iter().take(32) {
                let raw_fn = l
                    .get("function")
                    .and_then(Value::as_str)
                    .unwrap_or("structure");
                let mut func = normalize_bimc_layer_function(raw_fn);
                let lt = l
                    .get("thickness_mm")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite() && *v >= 0.0)
                    .unwrap_or(0.0);
                if lt <= 0.0 && func != "membrane" {
                    func = "membrane";
                }
                layer_sum += lt;
                let mut lo = Map::new();
                lo.insert("function".to_string(), json!(func));
                lo.insert("thickness".to_string(), json!(lt));
                if let Some(mname) = l
                    .get("material")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    let mat_guid = ensure_bimc_material(project, next_id, mname);
                    lo.insert("material".to_string(), json!(mat_guid));
                }
                if matches!(kind, "floor" | "roof")
                    && !has_variable
                    && l.get("variable").and_then(Value::as_bool).unwrap_or(false)
                {
                    lo.insert("variable".to_string(), json!(true));
                    has_variable = true;
                }
                out_layers.push(Value::Object(lo));
            }
        }

        let thick = if !out_layers.is_empty() && layer_sum > 0.0 {
            layer_sum
        } else {
            out_layers.clear();
            let elem_th = ir_elem_thickness_by_type
                .get(&(kind.to_string(), name.to_string()))
                .copied();
            let st_th = st
                .get("thickness_mm")
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite() && *v > 0.0);
            if let Some(th) = elem_th
                .or(st_th)
                .or_else(|| parse_thickness_from_type_name(name))
            {
                th
            } else {
                let fallback_mm = default_surface_thickness_mm(kind);
                emit_type_thickness_fallback_warn(
                    kind,
                    name,
                    fallback_mm,
                    fallback_warned_types,
                    diagnostics,
                );
                fallback_mm
            }
        };

        let lib = object_mut(project, "library");
        let _ = ensure_library_entry(lib, next_id, &format!("type:{}", kind), name);
        let mut to = Map::new();
        to.insert("thickness".to_string(), json!(thick));
        if !out_layers.is_empty() {
            to.insert("layers".to_string(), Value::Array(out_layers));
        }
        object_mut(object_mut(project, "types"), kind)
            .insert(name.to_string(), Value::Object(to));
    }
}

pub(super) fn ir_value_as_mm(val: &Value, unit_scale: f64) -> Option<f64> {
    if let Some(n) = val.as_f64() {
        return n.is_finite().then_some(n * unit_scale);
    }
    if let Some(obj) = val.as_object() {
        let v = obj.get("value").and_then(Value::as_f64)?;
        if !v.is_finite() {
            return None;
        }
        let u = obj.get("unit").and_then(Value::as_str).unwrap_or("mm");
        return Some(match u {
            "m" => v * 1000.0,
            "cm" => v * 10.0,
            "ft" => v * 304.8,
            "in" => v * 25.4,
            _ => v,
        });
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ParsedLengthUnit {
    None,
    Mm,
    Cm,
    M,
    Inch,
    Foot,
}

impl ParsedLengthUnit {
    pub(super) fn to_mm_factor(self) -> f64 {
        match self {
            ParsedLengthUnit::None | ParsedLengthUnit::Mm => 1.0,
            ParsedLengthUnit::Cm => 10.0,
            ParsedLengthUnit::M => 1000.0,
            ParsedLengthUnit::Inch => 25.4,
            ParsedLengthUnit::Foot => 304.8,
        }
    }
}

/// Parse a leading number + optional unit (including imperial feet-inches like `3'-0"` or `36"`).
/// Returns `(raw_value_in_unit_or_mm, unit, consumed_bytes)`.
pub(super) fn parse_dim_token(s: &str) -> Option<(f64, ParsedLengthUnit, usize)> {
    parse_dim_token_inner(s, false)
}

pub(super) fn parse_dim_token_inner(s: &str, allow_zero: bool) -> Option<(f64, ParsedLengthUnit, usize)> {
    let bytes = s.as_bytes();
    let mut i = 0;
    let mut saw_digit = false;
    let mut saw_dot = false;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_digit() {
            saw_digit = true;
            i += 1;
        } else if (b == b'.' || b == b',') && !saw_dot && saw_digit {
            // Only treat comma as decimal separator when followed by a digit
            if b == b',' && !bytes.get(i + 1).is_some_and(u8::is_ascii_digit) {
                break;
            }
            saw_dot = true;
            i += 1;
        } else {
            break;
        }
    }
    if !saw_digit {
        return None;
    }
    let num_str = s[..i].replace(',', ".");
    let val: f64 = num_str.parse().ok()?;
    if !val.is_finite() || (allow_zero && val < 0.0) || (!allow_zero && val <= 0.0) {
        return None;
    }

    // Optional spaces before unit
    let rest_after_num = &s[i..];
    let ws_len = rest_after_num.len() - rest_after_num.trim_start().len();
    let after_ws = &rest_after_num[ws_len..];

    // Check imperial feet + optional `-inches"` (e.g. `3'-0"`, `3' 6"`, `3'`)
    if !allow_zero {
        if let Some(after_ft) = after_ws
            .strip_prefix('\'')
            .or_else(|| after_ws.strip_prefix('′'))
        {
            let mut consumed = i + ws_len + (after_ws.len() - after_ft.len());
            let trimmed = after_ft.trim_start();
            let skipped = after_ft.len() - trimmed.len();
            let maybe_in = trimmed.strip_prefix('-').map(|t| (t.trim_start(), true));
            let (in_src, extra_skip) = if let Some((t, _)) = maybe_in {
                (t, after_ft.len() - t.len())
            } else {
                (trimmed, skipped)
            };
            if let Some((in_val, in_unit, in_len)) = parse_dim_token_inner(in_src, true) {
                if matches!(in_unit, ParsedLengthUnit::Inch | ParsedLengthUnit::None)
                    && (in_unit == ParsedLengthUnit::Inch || maybe_in.is_some())
                {
                    let total_mm = val * 304.8 + in_val * 25.4;
                    consumed = i + ws_len + (after_ws.len() - after_ft.len()) + extra_skip + in_len;
                    return Some((total_mm, ParsedLengthUnit::Mm, consumed));
                }
            }
            return Some((val, ParsedLengthUnit::Foot, consumed));
        }
    }

    // Double-quote / prime inch symbol
    if let Some(after_in) = after_ws
        .strip_prefix('"')
        .or_else(|| after_ws.strip_prefix('″'))
    {
        let consumed = i + ws_len + (after_ws.len() - after_in.len());
        return Some((val, ParsedLengthUnit::Inch, consumed));
    }

    // Alphabetic unit suffix (Latin or Cyrillic); ensure it is not followed by another letter
    let unit_candidates: &[(&str, ParsedLengthUnit)] = &[
        ("mm", ParsedLengthUnit::Mm),
        ("мм", ParsedLengthUnit::Mm),
        ("cm", ParsedLengthUnit::Cm),
        ("см", ParsedLengthUnit::Cm),
        ("in", ParsedLengthUnit::Inch),
        ("ft", ParsedLengthUnit::Foot),
        ("m", ParsedLengthUnit::M),
        ("м", ParsedLengthUnit::M),
    ];
    let after_ws_lower = after_ws.to_lowercase();
    for &(u_str, u_kind) in unit_candidates {
        if after_ws_lower.starts_with(u_str) {
            // Map byte length on original string by counting chars of u_str
            let char_count = u_str.chars().count();
            let orig_unit_bytes: usize = after_ws
                .chars()
                .take(char_count)
                .map(char::len_utf8)
                .sum();
            let next_char = after_ws[orig_unit_bytes..].chars().next();
            if next_char.is_none_or(|c| !c.is_alphabetic()) {
                return Some((val, u_kind, i + ws_len + orig_unit_bytes));
            }
        }
    }

    Some((val, ParsedLengthUnit::None, i))
}

pub(super) fn default_surface_thickness_mm(kind: &str) -> f64 {
    match kind {
        "ceiling" => 20.0,
        "roof" => 300.0,
        _ => 200.0,
    }
}

/// Parse a single explicit-unit thickness in mm from a wall/floor/roof/ceiling type name such as
/// `"Generic Floor - 400mm"`, `"Generic - 150mm"`, `"Slab 250 mm"`, `"Стена 200мм"`, `"Wall 12\""`,
/// `"Box 200mm"`, or `"Floor 0.4m"`. Requires an explicit length unit so bare numbers like
/// `"Type 2"` or `"C25"` are never mistaken for thicknesses, and rejects either half of a 2D
/// `W x H` dimension pair (e.g. `"600 x 600mm Grid"`, `"2' x 4' ACT System"`, `"Tile 300mm x 600mm"`).
pub(super) fn parse_thickness_from_type_name(type_name: &str) -> Option<f64> {
    const MIN_THICK_MM: f64 = 1.0;
    const MAX_THICK_MM: f64 = 5000.0;

    let mut pos = 0;
    while pos < type_name.len() {
        let ch = type_name[pos..].chars().next()?;
        if ch.is_ascii_digit() {
            let prev = type_name[..pos].chars().next_back();
            let mid_token = prev.is_some_and(|p| p.is_alphanumeric() || p == '.');
            if !mid_token {
                if let Some((val, unit, len)) = parse_dim_token(&type_name[pos..]) {
                    if unit != ParsedLengthUnit::None {
                        let before = type_name[..pos].trim_end();
                        let preceded_by_pair_sep = before.chars().next_back().is_some_and(|c| {
                            if matches!(c, '×' | '*') {
                                true
                            } else if matches!(c, 'x' | 'X' | 'х' | 'Х') {
                                before[..before.len() - c.len_utf8()]
                                    .chars()
                                    .next_back()
                                    .is_none_or(|pc| !pc.is_alphabetic())
                            } else {
                                false
                            }
                        });
                        let after = type_name[pos + len..].trim_start();
                        let followed_by_pair_sep = after.chars().next().is_some_and(|c| {
                            if matches!(c, '×' | '*') {
                                true
                            } else if matches!(c, 'x' | 'X' | 'х' | 'Х') {
                                after[c.len_utf8()..]
                                    .chars()
                                    .next()
                                    .is_none_or(|nc| !nc.is_alphabetic())
                            } else {
                                false
                            }
                        });
                        if !preceded_by_pair_sep && !followed_by_pair_sep {
                            let mm = val * unit.to_mm_factor();
                            if mm.is_finite() && (MIN_THICK_MM..=MAX_THICK_MM).contains(&mm) {
                                return Some(mm);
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

pub(super) fn read_ir_element_thickness_mm(el: &Value, unit_scale: f64) -> Option<f64> {
    el.get("thickness_mm")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0)
        .or_else(|| {
            el.get("thickness")
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite() && *v > 0.0)
                .map(|v| v * unit_scale)
        })
}

pub(super) fn emit_type_thickness_fallback_warn(
    kind: &str,
    type_name: &str,
    fallback_mm: f64,
    warned: &mut HashSet<(String, String)>,
    diagnostics: &mut Vec<Value>,
) {
    if warned.insert((kind.to_string(), type_name.to_string())) {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_TYPE_THICKNESS_FALLBACK",
            "message": format!(
                "Could not determine thickness for {kind} type '{type_name}' from element, system_types, --base, or type name; falling back to {fallback_mm:.1} mm."
            ),
            "metrics": {
                "kind": kind,
                "type_name": type_name,
                "fallback_mm": fallback_mm
            }
        }));
    }
}

/// Ensure `project.types[kind][type_name]` exists with its resolved thickness in strict priority:
/// 1. Explicit IR element `thickness_mm` (or `thickness * unit_scale`)
/// 2. Matching `system_types[]` entry (`layers` sum or `thickness_mm`)
/// 3. Existing `--base` `types.<kind>.<type_name>.thickness`
/// 4. Structured single-dimension parsing from `type_name` (e.g. `"400mm"`, `"150 mm"`, `"200мм"`, `"12\""`)
/// 5. Kind-specific fallback (`ceiling => 20.0`, `roof => 300.0`, `wall | floor => 200.0` mm)
///    WITH explicit `"BIMCRAFT_TYPE_THICKNESS_FALLBACK"` warning.
///
/// Never clobbers compound layered or curtain wall types (where BIMCraft enforces `thickness == sum(layers)`).
#[allow(clippy::too_many_arguments)]
pub(super) fn ensure_bimc_surface_type(
    project: &mut Map<String, Value>,
    kind: &str,
    type_name: &str,
    el: &Value,
    unit_scale: f64,
    ir_elem_thickness_by_type: &HashMap<(String, String), f64>,
    ir_sys_type_thickness: &HashMap<(String, String), f64>,
    base_type_thickness: &HashMap<(String, String), f64>,
    fallback_warned_types: &mut HashSet<(String, String)>,
    diagnostics: &mut Vec<Value>,
) {
    let key = (kind.to_string(), type_name.to_string());
    let elem_th = read_ir_element_thickness_mm(el, unit_scale)
        .or_else(|| ir_elem_thickness_by_type.get(&key).copied());
    let sys_th = ir_sys_type_thickness.get(&key).copied();
    let base_th = base_type_thickness.get(&key).copied();

    let types_kind = object_mut(object_mut(project, "types"), kind);
    if let Some(existing) = types_kind.get_mut(type_name) {
        // Preserve existing compound layered or curtain wall types verbatim.
        if let Some(obj) = existing.as_object_mut() {
            let has_layers = obj
                .get("layers")
                .and_then(Value::as_array)
                .is_some_and(|a| !a.is_empty());
            let has_curtain = obj.get("curtain").is_some_and(|v| !v.is_null());
            if !has_layers && !has_curtain {
                if let Some(explicit_th) = elem_th.or(sys_th) {
                    let cur_th = obj.get("thickness").and_then(Value::as_f64).unwrap_or(0.0);
                    if (cur_th - explicit_th).abs() > 1e-6 {
                        obj.insert("thickness".to_string(), json!(explicit_th));
                    }
                }
            }
        }
        return;
    }

    let resolved = if let Some(th) = elem_th
        .or(sys_th)
        .or(base_th)
        .or_else(|| parse_thickness_from_type_name(type_name))
    {
        th
    } else {
        let fallback_mm = default_surface_thickness_mm(kind);
        emit_type_thickness_fallback_warn(
            kind,
            type_name,
            fallback_mm,
            fallback_warned_types,
            diagnostics,
        );
        fallback_mm
    };
    types_kind.insert(type_name.to_string(), json!({ "thickness": resolved }));
}

#[derive(Default)]
pub(super) struct IrProjectInfo {
    pub(super) name: Option<String>,
    pub(super) number: Option<String>,
    pub(super) client: Option<String>,
    pub(super) address: Option<String>,
    pub(super) status: Option<String>,
    pub(super) issue_date: Option<String>,
    pub(super) author: Option<String>,
    pub(super) organization: Option<String>,
    pub(super) organization_description: Option<String>,
    pub(super) building: Option<String>,
}

impl IrProjectInfo {
    pub(super) fn has_info_fields(&self) -> bool {
        self.number.is_some()
            || self.client.is_some()
            || self.address.is_some()
            || self.status.is_some()
            || self.issue_date.is_some()
            || self.author.is_some()
            || self.organization.is_some()
            || self.organization_description.is_some()
            || self.building.is_some()
    }
}

pub(super) fn sanitize_project_info_text(v: &Value, allow_multiline: bool) -> Option<String> {
    let scalar = v
        .as_object()
        .and_then(|o| o.get("value"))
        .unwrap_or(v);
    let raw = if let Some(s) = scalar.as_str() {
        s.to_string()
    } else if let Some(n) = scalar.as_i64() {
        n.to_string()
    } else {
        let n = scalar.as_f64().filter(|x| x.is_finite())?;
        n.to_string()
    };

    let cleaned = if allow_multiline {
        raw.replace("\r\n", "\n")
            .replace('\r', "\n")
            .trim()
            .chars()
            .take(4096)
            .collect::<String>()
    } else {
        raw.replace(['\r', '\n'], " ")
            .trim()
            .chars()
            .take(1024)
            .collect::<String>()
    };
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

pub(super) fn apply_project_info_kv(out: &mut IrProjectInfo, key: &str, val: &Value) {
    let (slot, allow_multiline) = match key.trim().to_lowercase().as_str() {
        "project name" | "name" | "project_name" | "наименование проекта" | "имя проекта" => {
            (&mut out.name, false)
        }
        "project number" | "number" | "project_number" | "номер проекта" => {
            (&mut out.number, false)
        }
        "client name" | "client" | "client_name" | "имя клиента" | "заказчик" => {
            (&mut out.client, false)
        }
        "project address" | "address" | "project_address" | "адрес проекта" => {
            (&mut out.address, true)
        }
        "project status" | "status" | "project_status" | "статус проекта" => {
            (&mut out.status, false)
        }
        "project issue date"
        | "issue_date"
        | "project_issue_date"
        | "дата утверждения проекта"
        | "дата выпуска проекта" => (&mut out.issue_date, false),
        "author" | "project_author" | "автор" => (&mut out.author, false),
        "organization name"
        | "organization"
        | "organization_name"
        | "наименование организации"
        | "название организации" => (&mut out.organization, false),
        "organization description" | "organization_description" | "описание организации" => {
            (&mut out.organization_description, false)
        }
        "building name" | "building" | "building_name" | "имя здания" | "наименование здания" => {
            (&mut out.building, false)
        }
        _ => return,
    };
    if slot.is_none() {
        *slot = sanitize_project_info_text(val, allow_multiline);
    }
}

pub(super) fn extract_ir_project_info(ir_obj: &Map<String, Value>) -> Option<IrProjectInfo> {
    let pi = ir_obj.get("project_info").and_then(Value::as_object)?;
    let mut out = IrProjectInfo::default();
    if let Some(params) = pi.get("parameters").and_then(Value::as_object) {
        for (k, v) in params {
            apply_project_info_kv(&mut out, k, v);
        }
    }
    for (k, v) in pi {
        if k == "parameters" {
            continue;
        }
        apply_project_info_kv(&mut out, k, v);
    }
    if out.name.is_some() || out.has_info_fields() {
        Some(out)
    } else {
        None
    }
}

pub(super) fn apply_ir_project_info_to_bimc(
    info: &IrProjectInfo,
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    source_id: &str,
) {
    if !info.has_info_fields() {
        return;
    }

    let existing_id = project
        .get("elements")
        .and_then(Value::as_object)
        .and_then(|elems| {
            elems.iter().find_map(|(id, el)| {
                (el.get("category").and_then(Value::as_str) == Some("project"))
                    .then(|| id.clone())
            })
        });

    let (id_str, mut rec) = if let Some(id) = existing_id {
        let cur = project
            .get("elements")
            .and_then(Value::as_object)
            .and_then(|m| m.get(&id))
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        (id, cur)
    } else {
        while project
            .get("elements")
            .and_then(Value::as_object)
            .is_some_and(|m| m.contains_key(&next_id.to_string()))
        {
            *next_id += 1;
        }
        let id = next_id.to_string();
        *next_id += 1;
        let guid = deterministic_guid(
            "project-info",
            &format!("{source_id}:project_info"),
        );
        let mut rec = Map::new();
        rec.insert("guid".to_string(), json!(guid));
        rec.insert("category".to_string(), json!("project"));
        (id, rec)
    };

    for (field, val) in [
        ("number", &info.number),
        ("client", &info.client),
        ("address", &info.address),
        ("status", &info.status),
        ("issue_date", &info.issue_date),
        ("author", &info.author),
        ("organization", &info.organization),
        ("organization_description", &info.organization_description),
        ("building", &info.building),
    ] {
        if let Some(s) = val {
            rec.insert(field.to_string(), json!(s));
        }
    }

    object_mut(project, "elements").insert(id_str, Value::Object(rec));
}
