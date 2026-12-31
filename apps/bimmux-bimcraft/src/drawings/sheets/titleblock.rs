//! BIMCraft title block family discovery, starter ISO title block synthesis,
//! and sheet/title-block parameter metadata helpers.

use super::{format_mm_compact, is_internal_param_key, MAX_PAPER_MM, MIN_PAPER_MM};
use crate::drawings::identity::{normalize_guid_hex, same_guid};
use crate::drawings::types::{ensure_drawing_library_entry, resolve_lib_name};
use crate::json_mut::object_mut;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};

/// Strip `"<family>: "` prefix from a BIMCraft `family-type` or `family-parameter` library name.
pub fn strip_family_prefix<'a>(family_name: &str, resolved_name: &'a str) -> &'a str {
    let prefix = format!("{family_name}: ");
    resolved_name.strip_prefix(&prefix).unwrap_or(resolved_name)
}

/// Returns `true` if `raw_family` (GUID or literal name) refers to a `category: "title_block"`
/// family inside `root.families`.
pub fn is_title_block_family(
    root: &Map<String, Value>,
    raw_family: &str,
    guid_to_name: &HashMap<String, String>,
) -> bool {
    let fam_name = resolve_lib_name(raw_family, guid_to_name);
    root.get("families")
        .and_then(|f| f.get(fam_name))
        .and_then(|fv| fv.get("category"))
        .and_then(Value::as_str)
        == Some("title_block")
}

/// Scan `sorted_entries` for FORMAT 22 title-block `Element::Annotation` records placed on sheets.
/// Returns `(by_sheet_hex -> (id_str, el), consumed_element_ids)`.
pub fn collect_title_block_annotations<'a>(
    root: &Map<String, Value>,
    sorted_entries: &[(&'a String, &'a Value)],
    guid_to_name: &HashMap<String, String>,
) -> (HashMap<String, (&'a String, &'a Value)>, HashSet<String>) {
    let mut by_sheet_hex: HashMap<String, (&'a String, &'a Value)> = HashMap::new();
    let mut consumed_ids: HashSet<String> = HashSet::new();
    for (id_str, el) in sorted_entries {
        if el.get("category").and_then(Value::as_str) != Some("annotation") {
            continue;
        }
        let raw_fam = el.get("family").and_then(Value::as_str).unwrap_or("");
        if !is_title_block_family(root, raw_fam, guid_to_name) {
            continue;
        }
        let raw_view = el.get("view").and_then(Value::as_str).unwrap_or("");
        if let Some(sheet_hex) = normalize_guid_hex(raw_view) {
            by_sheet_hex.entry(sheet_hex).or_insert((*id_str, *el));
            consumed_ids.insert((*id_str).clone());
        }
    }
    (by_sheet_hex, consumed_ids)
}

/// Extract `[Sheet Width, Sheet Height]` from a BIMCraft `title_block` family type, if valid.
pub(super) fn title_block_family_paper(
    root: &Map<String, Value>,
    fam_name: &str,
    type_name: &str,
) -> Option<[f64; 2]> {
    let fam = root.get("families")?.get(fam_name)?;
    let mut default_w: Option<f64> = None;
    let mut default_h: Option<f64> = None;
    if let Some(params) = fam.get("parameters").and_then(Value::as_array) {
        for p in params {
            let pname = p.get("name").and_then(Value::as_str).unwrap_or("");
            if let Some(v) = p.get("value").and_then(Value::as_f64).filter(|x| x.is_finite()) {
                if pname == "Sheet Width" {
                    default_w = Some(v);
                } else if pname == "Sheet Height" {
                    default_h = Some(v);
                }
            }
        }
    }
    let t_vals = fam.get("types").and_then(|t| t.get(type_name));
    let w = t_vals
        .and_then(|tv| tv.get("Sheet Width"))
        .and_then(Value::as_f64)
        .filter(|x| x.is_finite())
        .or(default_w)?;
    let h = t_vals
        .and_then(|tv| tv.get("Sheet Height"))
        .and_then(Value::as_f64)
        .filter(|x| x.is_finite())
        .or(default_h)?;
    if w > 0.0 && h > 0.0 {
        Some([w, h])
    } else {
        None
    }
}

/// Find an existing FORMAT 22 title block `Element::Annotation` on `sheet_guid`, if any.
pub(super) fn find_title_block_annotation_on_sheet(
    project: &Map<String, Value>,
    sheet_guid: &str,
    guid_to_name: &HashMap<String, String>,
) -> Option<(String, Map<String, Value>)> {
    let elems = project.get("elements").and_then(Value::as_object)?;
    for (id_s, el) in elems {
        if el.get("category").and_then(Value::as_str) != Some("annotation") {
            continue;
        }
        let view_g = el.get("view").and_then(Value::as_str).unwrap_or("");
        if !same_guid(view_g, sheet_guid) {
            continue;
        }
        let raw_fam = el.get("family").and_then(Value::as_str).unwrap_or("");
        if is_title_block_family(project, raw_fam, guid_to_name) {
            if let Some(obj) = el.as_object() {
                return Some((id_s.clone(), obj.clone()));
            }
        }
    }
    None
}

/// Ensure a valid BIMCraft FORMAT 22 `title_block` family and type exist in `project.families`
/// and `project.library`, returning `(resolved_family_name, family_guid, family_type_guid)`.
pub(super) fn ensure_title_block_family_and_type(
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    desired_family: &str,
    desired_type: &str,
    paper_mm: [f64; 2],
    diagnostics: &mut Vec<Value>,
) -> (String, String, String) {
    let fam_base = desired_family.trim();
    let fam_base = if fam_base.is_empty() {
        "Title Block"
    } else {
        fam_base
    };
    let type_name = desired_type.trim();
    let type_name = if type_name.is_empty() {
        "Default"
    } else {
        type_name
    };

    // Avoid colliding with an existing non-title_block family
    let resolved_fam = {
        let existing_cat = project
            .get("families")
            .and_then(|f| f.get(fam_base))
            .and_then(|fv| fv.get("category"))
            .and_then(Value::as_str);
        match existing_cat {
            None | Some("title_block") => fam_base.to_string(),
            Some(other) => {
                let mut cand = format!("{fam_base} (Title Block)");
                let mut n = 2usize;
                while project
                    .get("families")
                    .and_then(|f| f.get(&cand))
                    .and_then(|fv| fv.get("category"))
                    .and_then(Value::as_str)
                    .is_some_and(|c| c != "title_block")
                {
                    cand = format!("{fam_base} (Title Block {n})");
                    n += 1;
                }
                diagnostics.push(json!({
                    "filter": "bimmux-bimcraft",
                    "level": "warn",
                    "code": "BIMCRAFT_DRAWING_VIEW_RENAMED",
                    "message": format!(
                        "Title block family '{fam_base}' collided with existing '{other}' family; created '{cand}'."
                    ),
                    "metrics": { "original_family": fam_base, "resolved_family": cand }
                }));
                cand
            }
        }
    };

    let w = paper_mm[0].clamp(MIN_PAPER_MM, MAX_PAPER_MM);
    let h = paper_mm[1].clamp(MIN_PAPER_MM, MAX_PAPER_MM);

    let fam_exists = project
        .get("families")
        .and_then(Value::as_object)
        .is_some_and(|m| m.contains_key(&resolved_fam));

    if !fam_exists {
        // Synthesize a valid BIMCraft FORMAT 22 starter ISO-style title block family:
        // - Outer paper boundary [0, 0]..[Sheet Width, Sheet Height]
        // - Inner architectural margin border (20 mm left binding margin, 10 mm top/right/bottom,
        //   clamped gracefully for small paper sizes)
        // - Bottom-right ISO title block box (185 x 55 mm, scaled/clamped to fit small sheets)
        //   with dividers and BIMCraft labels referencing Sheet Number, Sheet Name, Scale,
        //   Drawn By, Checked By, Sheet Issue Date, Project Name, and Project Number.
        let left_m = if w >= 200.0 {
            20.0
        } else {
            (w * 0.08).clamp(5.0, 20.0)
        };
        let edge_m = if w.min(h) >= 200.0 {
            10.0
        } else {
            (w.min(h) * 0.05).clamp(5.0, 10.0)
        };
        let avail_w = (w - left_m - edge_m).max(20.0);
        let avail_h = (h - 2.0 * edge_m).max(20.0);
        let box_w = 185.0_f64.min(avail_w * 0.85).max(40.0_f64.min(avail_w));
        let box_h = 55.0_f64.min(avail_h * 0.45).max(24.0_f64.min(avail_h));
        let scale_f = (box_w / 185.0).min(box_h / 55.0).clamp(0.45, 1.0);

        let x_from_right = |offset: f64| -> Value {
            let d = edge_m + offset;
            json!(format!("Sheet Width - {}", format_mm_compact(d)))
        };
        let top_expr = format!("Sheet Height - {}", format_mm_compact(edge_m));
        let right_expr = format!("Sheet Width - {}", format_mm_compact(edge_m));
        let box_left = x_from_right(box_w);
        let box_top = edge_m + box_h;

        // Horizontal rows inside title block:
        //   [edge_m .. row1_y]:           bottom metadata strip (Scale | Drawn By | Checked By | Date)
        //   [row1_y .. row2_y]:           Sheet Name (left) + Sheet Number (right, spanning bottom+mid)
        //   [row2_y .. box_top]:          Project Name (left) + Project Number (right)
        let row1_y = edge_m + box_h * (17.0 / 55.0);
        let row2_y = edge_m + box_h * (38.0 / 55.0);
        let num_col_w = box_w * (50.0 / 185.0);
        let left_zone_w = box_w - num_col_w;
        let col1_from_right = num_col_w + left_zone_w * (100.0 / 135.0);
        let col2_from_right = num_col_w + left_zone_w * (65.0 / 135.0);
        let col3_from_right = num_col_w + left_zone_w * (30.0 / 135.0);
        let pad_x = 3.0 * scale_f;

        let caption_h = (1.6 * scale_f).max(1.2);
        let meta_h = (2.2 * scale_f).max(1.5);
        let title_h = (3.5 * scale_f).max(2.0);
        let proj_h = (4.0 * scale_f).max(2.2);
        let sheet_num_h = (6.5 * scale_f).max(3.2);

        let static_label = |at: [Value; 2], height: f64, align: &str, text: &str| -> Value {
            json!({
                "text": {
                    "at": at,
                    "height": height,
                    "value": text,
                    "align": align,
                    "valign": "top"
                }
            })
        };
        let param_label =
            |at: [Value; 2], height: f64, align: &str, valign: &str, param: &str, sample: &str| -> Value {
                json!({
                    "text": {
                        "at": at,
                        "height": height,
                        "value": "",
                        "align": align,
                        "valign": valign,
                        "parts": [{ "parameter": param, "sample": sample }]
                    }
                })
            };

        let symbols = vec![
            // Outer paper boundary
            json!({
                "line": [
                    [0.0, 0.0],
                    ["Sheet Width", 0.0],
                    ["Sheet Width", "Sheet Height"],
                    [0.0, "Sheet Height"],
                    [0.0, 0.0]
                ],
                "style": "Thin Lines"
            }),
            // Inner architectural margin border
            json!({
                "line": [
                    [left_m, edge_m],
                    [&right_expr, edge_m],
                    [&right_expr, &top_expr],
                    [left_m, &top_expr],
                    [left_m, edge_m]
                ],
                "style": "Wide Lines"
            }),
            // Title block outer box (bottom-right corner inside border)
            json!({
                "line": [
                    [&box_left, edge_m],
                    [&box_left, box_top],
                    [&right_expr, box_top]
                ],
                "style": "Wide Lines"
            }),
            // Horizontal dividers
            json!({
                "line": [[&box_left, row2_y], [x_from_right(0.0), row2_y]],
                "style": "Medium Lines"
            }),
            json!({
                "line": [[&box_left, row1_y], [x_from_right(num_col_w), row1_y]],
                "style": "Thin Lines"
            }),
            // Vertical dividers
            json!({
                "line": [[x_from_right(num_col_w), edge_m], [x_from_right(num_col_w), box_top]],
                "style": "Medium Lines"
            }),
            json!({
                "line": [[x_from_right(col1_from_right), edge_m], [x_from_right(col1_from_right), row1_y]],
                "style": "Thin Lines"
            }),
            json!({
                "line": [[x_from_right(col2_from_right), edge_m], [x_from_right(col2_from_right), row1_y]],
                "style": "Thin Lines"
            }),
            json!({
                "line": [[x_from_right(col3_from_right), edge_m], [x_from_right(col3_from_right), row1_y]],
                "style": "Thin Lines"
            }),
            // Project band (top row)
            static_label([x_from_right(box_w - pad_x), json!(box_top - 2.0 * scale_f)], caption_h, "left", "PROJECT"),
            param_label([x_from_right(box_w - pad_x), json!(row2_y + 3.0 * scale_f)], proj_h, "left", "bottom", "Project Name", "PROJECT"),
            static_label([x_from_right(num_col_w - pad_x), json!(box_top - 2.0 * scale_f)], caption_h, "left", "PROJECT NO."),
            param_label([x_from_right(num_col_w - pad_x), json!(row2_y + 3.0 * scale_f)], meta_h, "left", "bottom", "Project Number", "0001"),
            // Sheet Name (middle-left) & Sheet Number (right large cell)
            static_label([x_from_right(box_w - pad_x), json!(row2_y - 2.0 * scale_f)], caption_h, "left", "SHEET NAME"),
            param_label([x_from_right(box_w - pad_x), json!(row1_y + 4.0 * scale_f)], title_h, "left", "bottom", "Sheet Name", "SHEET NAME"),
            static_label([x_from_right(num_col_w - pad_x), json!(row2_y - 2.0 * scale_f)], caption_h, "left", "SHEET NO."),
            param_label([x_from_right(num_col_w * 0.5), json!(edge_m + (row2_y - edge_m) * 0.42)], sheet_num_h, "center", "middle", "Sheet Number", "A-101"),
            // Bottom metadata cells: Scale | Drawn By | Checked By | Date
            static_label([x_from_right(box_w - pad_x), json!(row1_y - 2.0 * scale_f)], caption_h, "left", "SCALE"),
            param_label([x_from_right(box_w - pad_x), json!(edge_m + 3.0 * scale_f)], meta_h, "left", "bottom", "Scale", "1 : 100"),
            static_label([x_from_right(col1_from_right - pad_x), json!(row1_y - 2.0 * scale_f)], caption_h, "left", "DRAWN BY"),
            param_label([x_from_right(col1_from_right - pad_x), json!(edge_m + 3.0 * scale_f)], meta_h, "left", "bottom", "Drawn By", "AUTHOR"),
            static_label([x_from_right(col2_from_right - pad_x), json!(row1_y - 2.0 * scale_f)], caption_h, "left", "CHECKED BY"),
            param_label([x_from_right(col2_from_right - pad_x), json!(edge_m + 3.0 * scale_f)], meta_h, "left", "bottom", "Checked By", "CHECKER"),
            static_label([x_from_right(col3_from_right - pad_x), json!(row1_y - 2.0 * scale_f)], caption_h, "left", "DATE"),
            param_label([x_from_right(col3_from_right - pad_x), json!(edge_m + 3.0 * scale_f)], meta_h, "left", "bottom", "Sheet Issue Date", "2026-01-01"),
        ];

        let fam_def = json!({
            "category": "title_block",
            "parameters": [
                { "name": "Sheet Width", "kind": "length", "value": w },
                { "name": "Sheet Height", "kind": "length", "value": h },
                { "name": "Drawn By", "kind": "text", "instance": true, "value": "" },
                { "name": "Checked By", "kind": "text", "instance": true, "value": "" },
                { "name": "Sheet Issue Date", "kind": "text", "instance": true, "value": "" }
            ],
            "types": {
                type_name: {
                    "Sheet Width": w,
                    "Sheet Height": h
                }
            },
            "symbols": symbols
        });
        object_mut(project, "families").insert(resolved_fam.clone(), fam_def);

        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_STUB_FAMILY",
            "message": format!(
                "Synthesized starter ISO title block family '{resolved_fam}' (type '{type_name}', {}x{} mm) because it was not present in --base.",
                format_mm_compact(w),
                format_mm_compact(h)
            ),
            "metrics": {
                "kind": "title_block",
                "family_name": resolved_fam,
                "type_name": type_name,
                "width_mm": w,
                "height_mm": h
            }
        }));
    } else if let Some(fam_obj) = project
        .get_mut("families")
        .and_then(Value::as_object_mut)
        .and_then(|m| m.get_mut(&resolved_fam))
        .and_then(Value::as_object_mut)
    {
        let types_map = object_mut(fam_obj, "types");
        types_map.entry(type_name.to_string()).or_insert_with(|| {
            json!({
                "Sheet Width": w,
                "Sheet Height": h
            })
        });
    }

    let fam_guid = ensure_drawing_library_entry(project, next_id, "family", &resolved_fam);
    let full_type_name = format!("{resolved_fam}: {type_name}");
    let type_guid = ensure_drawing_library_entry(project, next_id, "family-type", &full_type_name);
    (resolved_fam, fam_guid, type_guid)
}

/// Maps sheet parameter keys (English, snake_case, and localized Russian) to canonical
/// BIMCraft title-block parameter names with explicit precedence (lower priority number wins).
///
/// Only true same-role aliases are mapped — cross-role fallbacks are intentionally forbidden
/// (#57): `Approved By` / `Утвердил` MUST NOT populate `Checked By`, and `Designed By` /
/// `Разработал` / `Кем разработано` / `Выполнил` MUST NOT populate `Drawn By`.
///
/// Priority order:
/// - `"Drawn By"`: `Drawn By`/`drawn_by` (0) > `Чертил` (`SHEET_DRAWN_BY`, 1)
/// - `"Checked By"`: `Checked By`/`checked_by` (0) > `Проверил`/`Кем проверено` (1)
/// - `"Sheet Issue Date"`: `Sheet Issue Date`/`sheet_issue_date` (0) > `Issue Date`/`issue_date` (1) > `Дата утверждения листа`/`Дата выпуска листа` (2)
pub(super) fn canonical_sheet_tb_param(raw_key: &str) -> Option<(&'static str, u8)> {
    match raw_key.trim().to_lowercase().as_str() {
        "drawn by" | "drawn_by" => Some(("Drawn By", 0)),
        "чертил" => Some(("Drawn By", 1)),
        "checked by" | "checked_by" => Some(("Checked By", 0)),
        "проверил" | "кем проверено" => Some(("Checked By", 1)),
        "sheet issue date" | "sheet_issue_date" => Some(("Sheet Issue Date", 0)),
        "issue date" | "issue_date" => Some(("Sheet Issue Date", 1)),
        "дата утверждения листа" | "дата выпуска листа" => Some(("Sheet Issue Date", 2)),
        _ => None,
    }
}

pub(super) struct ProjectParamMeta {
    pub(super) scope: String,
    pub(super) kind: String,
    pub(super) targets_titleblock: bool,
    pub(super) targets_sheet: bool,
}

pub(super) fn get_project_param_meta(
    project: &Map<String, Value>,
    param_name: &str,
) -> Option<ProjectParamMeta> {
    let obj = project
        .get("parameters")
        .and_then(|p| p.get(param_name))
        .and_then(Value::as_object)?;
    let scope = obj
        .get("scope")
        .and_then(Value::as_str)
        .unwrap_or("instance")
        .to_string();
    let kind = obj
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("text")
        .to_string();
    let cats = obj.get("categories").and_then(Value::as_array);
    let targets_titleblock =
        cats.is_some_and(|a| a.iter().any(|c| c.as_str() == Some("titleblock")));
    let targets_sheet = cats.is_some_and(|a| a.iter().any(|c| c.as_str() == Some("sheet")));
    Some(ProjectParamMeta {
        scope,
        kind,
        targets_titleblock,
        targets_sheet,
    })
}

pub(super) fn collect_tb_family_params(
    project: &Map<String, Value>,
    fam_name: &str,
) -> HashMap<String, (String, bool)> {
    let mut out = HashMap::new();
    if let Some(params) = project
        .get("families")
        .and_then(|f| f.get(fam_name))
        .and_then(|fv| fv.get("parameters"))
        .and_then(Value::as_array)
    {
        for p in params {
            if let Some(n) = p.get("name").and_then(Value::as_str) {
                let kind = p
                    .get("kind")
                    .and_then(Value::as_str)
                    .unwrap_or("text")
                    .to_string();
                let is_instance = p.get("instance").and_then(Value::as_bool).unwrap_or(false);
                out.insert(n.to_string(), (kind, is_instance));
            }
        }
    }
    out
}

fn infer_project_param_kind(v: &Value) -> &'static str {
    match v {
        Value::Bool(_) => "yesno",
        Value::Number(_) => "number",
        _ => "text",
    }
}

pub(super) fn value_matches_project_param_kind(kind: &str, v: &Value) -> bool {
    match kind {
        "text" => v.is_string(),
        "yesno" => v.is_boolean(),
        "integer" => v.as_i64().is_some() || v.as_u64().is_some(),
        "number" | "length" | "area" | "volume" | "angle" => {
            v.as_f64().is_some_and(f64::is_finite)
        }
        _ => false,
    }
}

/// Ensure a project parameter exists for `"sheet"` instances in `project.parameters` and `library`,
/// returning `Some(param_guid)` if compatible with `value`.
pub(super) fn ensure_sheet_project_parameter(
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    param_name: &str,
    value: &Value,
    diagnostics: &mut Vec<Value>,
) -> Option<String> {
    let trimmed = param_name.trim();
    if trimmed.is_empty() || is_internal_param_key(trimmed) {
        return None;
    }

    let existing_meta = project
        .get("parameters")
        .and_then(|p| p.get(trimmed))
        .and_then(Value::as_object)
        .map(|o| {
            let scope = o
                .get("scope")
                .and_then(Value::as_str)
                .unwrap_or("instance")
                .to_string();
            let kind = o
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("text")
                .to_string();
            (scope, kind)
        });

    if let Some((scope, kind)) = existing_meta {
        if scope != "instance" {
            diagnostics.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": "BIMCRAFT_DRAWING_SKIPPED",
                "message": format!("Skipped sheet parameter '{trimmed}': existing BIMCraft parameter has scope '{scope}' (expected 'instance')."),
                "metrics": { "parameter": trimmed }
            }));
            return None;
        }
        if !value_matches_project_param_kind(&kind, value) {
            diagnostics.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": "BIMCRAFT_DRAWING_SKIPPED",
                "message": format!("Skipped sheet parameter '{trimmed}': value does not match existing BIMCraft parameter kind '{kind}'."),
                "metrics": { "parameter": trimmed, "kind": kind }
            }));
            return None;
        }
        // Ensure "sheet" is in categories
        if let Some(pobj) = project
            .get_mut("parameters")
            .and_then(Value::as_object_mut)
            .and_then(|m| m.get_mut(trimmed))
            .and_then(Value::as_object_mut)
        {
            let mut cats: Vec<String> = pobj
                .get("categories")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            if !cats.iter().any(|c| c == "sheet") {
                cats.push("sheet".to_string());
                pobj.insert("categories".to_string(), json!(cats));
            }
        }
    } else {
        let kind = infer_project_param_kind(value);
        object_mut(project, "parameters").insert(
            trimmed.to_string(),
            json!({
                "kind": kind,
                "scope": "instance",
                "categories": ["sheet"]
            }),
        );
    }

    let param_guid = ensure_drawing_library_entry(project, next_id, "parameter", trimmed);
    Some(param_guid)
}
