//! BIMCraft `Annotation` (`category: "annotation"`, excluding sheet title blocks) <-> IR v0.4
//! `DrawingItem::AnnotationSymbol` conversion and surgical `--base` patching.
//!
//! Supports placement in plan, section/elevation, detail, drafting, and sheet views while respecting each
//! view's coordinate frame and angle convention (Spec §3):
//! - Plan / plan-detail: shifted & rotated by `coord_system`, scaled by document `units`
//! - Section / elevation / section-detail: X unshifted, Y shifted by `origin.z`, angle unrotated
//! - Drafting: 1:1 view-local mm, NEVER shifted or rotated by `coord_system`
//! - Sheet: paper mm, NEVER shifted, rotated, or scaled by `units`

use crate::drawings::identity::{resolve_export_identity, DrawingSidecar};
use crate::drawings::sheets::strip_family_prefix;
use crate::drawings::types::{ensure_drawing_library_entry, resolve_lib_name};
use crate::drawings::views::{
    materialize_primary_ceiling_planview, AppliedViews, ViewFrameKind, WrittenViewTarget,
};
use crate::drawings::{angles_close_deg, pts2_close_mm, CoordXform, COORD_TOL_MM};
use crate::guids::GuidIndex;
use crate::json_mut::object_mut;
use bimmux_ir::errors::CliError;
use serde_json::{json, Map, Value};
use std::collections::HashMap;

fn read_p2(val: Option<&Value>) -> Option<[f64; 2]> {
    let arr = val?.as_array()?;
    if arr.len() < 2 {
        return None;
    }
    let x = arr[0].as_f64()?;
    let y = arr[1].as_f64()?;
    if x.is_finite() && y.is_finite() {
        Some([x, y])
    } else {
        None
    }
}

fn shift_point_for_export(p: [f64; 2], frame: ViewFrameKind, origin_shift: [f64; 3]) -> [f64; 2] {
    match frame {
        ViewFrameKind::Plan => [p[0] - origin_shift[0], p[1] - origin_shift[1]],
        ViewFrameKind::Section => [p[0], p[1] - origin_shift[2]],
        ViewFrameKind::Drafting | ViewFrameKind::Sheet => p,
    }
}

/// Mirrors BIMCraft `family::nameable`: starts with letter or `_`, contains only alphanumeric / `_` / space,
/// no trailing space, length <= 256.
fn is_bimc_family_param_nameable(name: &str) -> bool {
    name.chars()
        .next()
        .is_some_and(|c| c.is_alphabetic() || c == '_')
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == ' ')
        && !name.ends_with(' ')
        && name.chars().count() <= 256
}

fn infer_family_param_kind(v: &Value) -> (&'static str, Value) {
    match v {
        Value::Bool(b) => ("yes_no", json!(if *b { 1.0 } else { 0.0 })),
        Value::Number(n) => ("number", json!(n.as_f64().unwrap_or(0.0))),
        _ => ("text", json!("")),
    }
}

fn coerce_for_family_param_kind(kind: &str, v: &Value) -> Option<Value> {
    match kind {
        "text" | "material" => v.as_str().map(|s| json!(s)),
        "yes_no" => match v {
            Value::Bool(b) => Some(json!(if *b { 1.0 } else { 0.0 })),
            Value::Number(n) => n
                .as_f64()
                .filter(|x| x.is_finite())
                .map(|x| json!(if x != 0.0 { 1.0 } else { 0.0 })),
            _ => None,
        },
        "integer" => v
            .as_i64()
            .map(|i| json!(i as f64))
            .or_else(|| v.as_f64().filter(|x| x.is_finite()).map(|x| json!(x.round()))),
        "number" | "length" | "area" | "volume" | "angle" => {
            v.as_f64().filter(|x| x.is_finite()).map(|x| json!(x))
        }
        _ => None,
    }
}

/// Export a BIMCraft `Annotation` (`category: "annotation"`, non-title-block) to IR v0.4
/// `DrawingItem::AnnotationSymbol`.
#[allow(clippy::too_many_arguments)]
pub fn extract_annotation_symbol(
    id_str: &str,
    el: &Value,
    view_key: &str,
    frame: ViewFrameKind,
    origin_shift: [f64; 3],
    guid_to_name: &HashMap<String, String>,
    sidecar: Option<&DrawingSidecar>,
    diagnostics: &mut Vec<Value>,
) -> Result<Option<Value>, CliError> {
    let raw_guid = el.get("guid").and_then(Value::as_str);
    let label = format!("annotation id={id_str}");
    let (sync_key, revit_uid) =
        resolve_export_identity("annotation_symbol", raw_guid, &label, sidecar)?;

    let raw_fam = el.get("family").and_then(Value::as_str).unwrap_or("");
    let family_name = resolve_lib_name(raw_fam, guid_to_name).trim().to_string();
    let raw_type = el.get("type").and_then(Value::as_str).unwrap_or("");
    let resolved_type = resolve_lib_name(raw_type, guid_to_name);
    let type_name = strip_family_prefix(&family_name, resolved_type)
        .trim()
        .to_string();

    if family_name.is_empty() || type_name.is_empty() {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_SKIPPED",
            "message": format!("Skipped BIMCraft annotation (id={id_str}): missing family or type name."),
            "metrics": { "bimcraft_id": id_str, "category": "annotation" }
        }));
        return Ok(None);
    }

    let Some(raw_at) = read_p2(el.get("at")) else {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_SKIPPED",
            "message": format!("Skipped BIMCraft annotation (id={id_str}) with missing or non-finite 'at'."),
            "metrics": { "bimcraft_id": id_str, "category": "annotation" }
        }));
        return Ok(None);
    };
    let at = shift_point_for_export(raw_at, frame, origin_shift);
    let angle_deg = el
        .get("angle")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .unwrap_or(0.0);
    let mirrored = el
        .get("mirrored")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let mut parameters = Map::new();
    if let Some(params_obj) = el.get("params").and_then(Value::as_object) {
        for (pk, pv) in params_obj {
            let resolved = resolve_lib_name(pk, guid_to_name);
            let pname = strip_family_prefix(&family_name, resolved).trim();
            if pname.is_empty() {
                continue;
            }
            if pv.is_string()
                || pv.is_boolean()
                || pv.is_null()
                || pv.as_f64().is_some_and(f64::is_finite)
            {
                parameters.insert(pname.to_string(), pv.clone());
            }
        }
    }

    let mut obj = Map::new();
    obj.insert("sync_key".to_string(), json!(sync_key));
    obj.insert("kind".to_string(), json!("annotation_symbol"));
    if let Some(uid) = revit_uid {
        obj.insert("revit".to_string(), json!({ "unique_id": uid }));
    }
    obj.insert("view_key".to_string(), json!(view_key));
    obj.insert("family_name".to_string(), json!(family_name));
    obj.insert("type_name".to_string(), json!(type_name));
    obj.insert("at".to_string(), json!(at));
    obj.insert("angle_deg".to_string(), json!(angle_deg));
    obj.insert("mirrored".to_string(), json!(mirrored));
    obj.insert("parameters".to_string(), Value::Object(parameters));

    Ok(Some(Value::Object(obj)))
}

/// Ensure a valid BIMCraft `category: "annotation"` family and type exist in `project.families`
/// and `project.library`. Returns `(resolved_family_name, family_guid, family_type_guid)`.
fn ensure_annotation_family_and_type(
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    desired_family: &str,
    desired_type: &str,
    diagnostics: &mut Vec<Value>,
) -> (String, String, String) {
    let fam_base = desired_family.trim();
    let fam_base = if fam_base.is_empty() {
        "Annotation Symbol"
    } else {
        fam_base
    };
    let type_name = desired_type.trim();
    let type_name = if type_name.is_empty() {
        "Standard"
    } else {
        type_name
    };

    // Never collide with an existing component or title_block family of the same name
    let resolved_fam = {
        let existing_cat = project
            .get("families")
            .and_then(|f| f.get(fam_base))
            .and_then(|fv| fv.get("category"))
            .and_then(Value::as_str);
        match existing_cat {
            None | Some("annotation") => fam_base.to_string(),
            Some(other) => {
                let mut cand = format!("{fam_base} (Annotation)");
                let mut n = 2usize;
                while project
                    .get("families")
                    .and_then(|f| f.get(&cand))
                    .and_then(|fv| fv.get("category"))
                    .and_then(Value::as_str)
                    .is_some_and(|c| c != "annotation")
                {
                    cand = format!("{fam_base} (Annotation {n})");
                    n += 1;
                }
                diagnostics.push(json!({
                    "filter": "bimmux-bimcraft",
                    "level": "warn",
                    "code": "BIMCRAFT_DRAWING_VIEW_RENAMED",
                    "message": format!(
                        "Annotation family '{fam_base}' collided with existing '{other}' family; created '{cand}'."
                    ),
                    "metrics": { "original_family": fam_base, "resolved_family": cand }
                }));
                cand
            }
        }
    };

    let fam_exists = project
        .get("families")
        .and_then(Value::as_object)
        .is_some_and(|m| m.contains_key(&resolved_fam));

    if !fam_exists {
        let fam_lower = resolved_fam.to_lowercase();
        let is_north_arrow = fam_lower.contains("north") || fam_lower.contains("север");

        let symbols = if is_north_arrow {
            // Recognizable architectural North Arrow in paper mm:
            // 6 mm radius compass ring, 7.5 mm crosshairs, half-filled directional pointer to +Y,
            // and upright "N" label above the tip.
            json!([
                {
                    "arc": {
                        "centre": [0.0, 0.0],
                        "radius": 6.0,
                        "from": 0.0,
                        "to": 360.0
                    },
                    "style": "Medium Lines"
                },
                { "line": [[-7.5, 0.0], [7.5, 0.0]], "style": "Thin Lines" },
                { "line": [[0.0, -7.5], [0.0, 7.5]], "style": "Thin Lines" },
                {
                    "fill": {
                        "rings": [
                            [[0.0, 6.0], [0.0, 0.0], [2.8, -1.8]]
                        ]
                    }
                },
                {
                    "line": [[0.0, 6.0], [-2.8, -1.8], [0.0, 0.0], [2.8, -1.8], [0.0, 6.0]],
                    "style": "Medium Lines"
                },
                {
                    "text": {
                        "at": [0.0, 9.8],
                        "height": 3.0,
                        "value": "N",
                        "align": "center",
                        "valign": "middle"
                    }
                }
            ])
        } else {
            json!([
                { "line": [[-2.0, 0.0], [2.0, 0.0]] },
                { "line": [[0.0, -2.0], [0.0, 2.0]] }
            ])
        };

        let fam_def = json!({
            "category": "annotation",
            "parameters": [],
            "types": {
                type_name: {}
            },
            "symbols": symbols
        });
        object_mut(project, "families").insert(resolved_fam.clone(), fam_def);

        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_STUB_FAMILY",
            "message": format!(
                "Synthesized starter annotation symbol family '{resolved_fam}' (type '{type_name}'{}) because it was not present in --base.",
                if is_north_arrow { ", north arrow preset" } else { "" }
            ),
            "metrics": {
                "kind": "annotation",
                "family_name": resolved_fam,
                "type_name": type_name,
                "preset": if is_north_arrow { "north_arrow" } else { "generic_crosshair" }
            }
        }));
    } else if let Some(fam_obj) = project
        .get_mut("families")
        .and_then(Value::as_object_mut)
        .and_then(|m| m.get_mut(&resolved_fam))
        .and_then(Value::as_object_mut)
    {
        object_mut(fam_obj, "types")
            .entry(type_name.to_string())
            .or_insert_with(|| json!({}));
    }

    let fam_guid = ensure_drawing_library_entry(project, next_id, "family", &resolved_fam);
    let full_type_name = format!("{resolved_fam}: {type_name}");
    let type_guid = ensure_drawing_library_entry(project, next_id, "family-type", &full_type_name);
    (resolved_fam, fam_guid, type_guid)
}

/// Ensure an instance parameter exists on annotation family `fam_name`, returning its
/// `(family_parameter_guid, coerced_value)` if valid for `Family::check()`.
fn ensure_annotation_family_param(
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    fam_name: &str,
    param_name: &str,
    raw_value: &Value,
    diagnostics: &mut Vec<Value>,
) -> Option<(String, Value)> {
    let trimmed = param_name.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Unwrap { "value": ..., "unit": ... } parameter_value form if present
    let scalar = if let Some(obj) = raw_value.as_object() {
        obj.get("value")?
    } else {
        raw_value
    };
    if scalar.is_null() {
        return None;
    }

    let existing_meta: Option<(String, bool)> = project
        .get("families")
        .and_then(|f| f.get(fam_name))
        .and_then(|fv| fv.get("parameters"))
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|p| p.get("name").and_then(Value::as_str) == Some(trimmed))
                .and_then(|p| {
                    let k = p.get("kind").and_then(Value::as_str)?;
                    let inst = p.get("instance").and_then(Value::as_bool).unwrap_or(false);
                    Some((k.to_string(), inst))
                })
        });

    let coerced = if let Some((kind, is_instance)) = existing_meta {
        if !is_instance {
            diagnostics.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": "BIMCRAFT_DRAWING_SKIPPED",
                "message": format!("Skipped annotation symbol parameter '{trimmed}' on family '{fam_name}': existing family parameter is type-scoped, not an instance parameter."),
                "metrics": { "family": fam_name, "parameter": trimmed, "kind": kind }
            }));
            return None;
        }
        match coerce_for_family_param_kind(&kind, scalar) {
            Some(c) => c,
            None => {
                diagnostics.push(json!({
                    "filter": "bimmux-bimcraft",
                    "level": "warn",
                    "code": "BIMCRAFT_DRAWING_SKIPPED",
                    "message": format!("Skipped annotation symbol parameter '{trimmed}' on family '{fam_name}': value incompatible with parameter kind '{kind}'."),
                    "metrics": { "family": fam_name, "parameter": trimmed, "kind": kind }
                }));
                return None;
            }
        }
    } else {
        if !is_bimc_family_param_nameable(trimmed) {
            diagnostics.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": "BIMCRAFT_DRAWING_SKIPPED",
                "message": format!("Skipped annotation symbol parameter '{trimmed}' on family '{fam_name}': name does not satisfy BIMCraft family parameter naming rules."),
                "metrics": { "family": fam_name, "parameter": trimmed }
            }));
            return None;
        }
        let (kind, default_val) = infer_family_param_kind(scalar);
        let coerced = coerce_for_family_param_kind(kind, scalar)?;
        if let Some(fam_obj) = project
            .get_mut("families")
            .and_then(Value::as_object_mut)
            .and_then(|m| m.get_mut(fam_name))
            .and_then(Value::as_object_mut)
        {
            let params_arr = fam_obj
                .entry("parameters".to_string())
                .or_insert_with(|| Value::Array(Vec::new()));
            if let Some(arr) = params_arr.as_array_mut() {
                arr.push(json!({
                    "name": trimmed,
                    "kind": kind,
                    "instance": true,
                    "value": default_val
                }));
            }
        }
        coerced
    };

    let full_param_name = format!("{fam_name}: {trimmed}");
    let p_guid =
        ensure_drawing_library_entry(project, next_id, "family-parameter", &full_param_name);
    Some((p_guid, coerced))
}

/// Create or surgically patch a BIMCraft `Annotation` (`category: "annotation"`) from an IR v0.4
/// `DrawingItem::AnnotationSymbol`.
#[allow(clippy::too_many_arguments)]
pub fn apply_annotation_symbol(
    item: &Map<String, Value>,
    view_key: &str,
    applied_views: &mut AppliedViews,
    guid: &str,
    existing_rec: Option<&Map<String, Value>>,
    base_guid_to_name: &HashMap<String, String>,
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    source_id: &str,
    guid_index: &GuidIndex,
    xform: &CoordXform,
    unit_scale: f64,
    diagnostics: &mut Vec<Value>,
) -> Result<Option<Map<String, Value>>, CliError> {
    let sync_key = item.get("sync_key").and_then(Value::as_str).unwrap_or("");

    let Some(mut target_view) = applied_views.by_sync_key.get(view_key).cloned() else {
        let code = if applied_views.unsupported_view_keys.contains(view_key) {
            "BIMCRAFT_DRAWING_UNSUPPORTED"
        } else {
            "BIMCRAFT_DRAWING_SKIPPED"
        };
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": code,
            "message": format!("Annotation symbol '{sync_key}' references unmapped/unsupported view '{view_key}'; skipped."),
            "metrics": { "sync_key": sync_key, "kind": "annotation_symbol", "view_key": view_key }
        }));
        return Ok(None);
    };

    // BIMCraft `Element::Annotation` has no `ceiling` flag, so symbols in a ceiling plan require
    // an explicit primary ceiling `PlanView` GUID.
    if target_view.ceiling && !target_view.is_explicit_planview {
        if let Some(updated_target) = materialize_primary_ceiling_planview(
            view_key,
            &target_view,
            project,
            next_id,
            source_id,
            guid_index,
        ) {
            applied_views
                .by_sync_key
                .insert(view_key.to_string(), updated_target.clone());
            target_view = updated_target;
        }
    }

    let Some(ir_at_raw) = read_p2(item.get("at")) else {
        return Err(CliError::validation(
            "INVALID_DRAWING",
            format!("Annotation symbol '{sync_key}' is missing finite 'at' coordinates."),
            "Provide [x, y] for annotation_symbol.at.",
            None,
        ));
    };

    let eff_scale = if target_view.frame == ViewFrameKind::Sheet {
        1.0
    } else {
        unit_scale
    };
    let at_mm = xform.untransform_view_p2(
        [ir_at_raw[0] * eff_scale, ir_at_raw[1] * eff_scale],
        target_view.frame,
    );
    let ir_angle = xform.untransform_view_angle(
        item.get("angle_deg").and_then(Value::as_f64).unwrap_or(0.0),
        target_view.frame,
    );
    let ir_mirrored = item
        .get("mirrored")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let want_fam = item
        .get("family_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Annotation Symbol");
    let want_type = item
        .get("type_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Standard");

    // Combined library lookup (base + newly added)
    let mut cur_guid_to_name = base_guid_to_name.clone();
    if let Some(lib) = project.get("library").and_then(Value::as_object) {
        for entry in lib.values() {
            if let (Some(g), Some(n)) = (
                entry.get("guid").and_then(Value::as_str),
                entry.get("name").and_then(Value::as_str),
            ) {
                cur_guid_to_name.insert(g.to_string(), n.to_string());
            }
        }
    }

    if let Some(base) = existing_rec {
        let mut rec = base.clone();

        // View
        let cur_view = base.get("view").and_then(Value::as_str).unwrap_or("");
        if !matches_annotation_view(&target_view, cur_view) {
            rec.insert("view".to_string(), json!(target_view.bimc_view_guid));
        }

        // Family & type (preserve untouched GUIDs if resolved names already match)
        let cur_fam_raw = base.get("family").and_then(Value::as_str).unwrap_or("");
        let cur_fam_name = resolve_lib_name(cur_fam_raw, &cur_guid_to_name).to_string();
        let cur_type_raw = base.get("type").and_then(Value::as_str).unwrap_or("");
        let cur_type_resolved = resolve_lib_name(cur_type_raw, &cur_guid_to_name);
        let cur_type_name = strip_family_prefix(&cur_fam_name, cur_type_resolved).to_string();

        let final_fam_name = if cur_fam_name != want_fam || cur_type_name != want_type {
            let (rf, fg, tg) =
                ensure_annotation_family_and_type(project, next_id, want_fam, want_type, diagnostics);
            rec.insert("family".to_string(), json!(fg));
            rec.insert("type".to_string(), json!(tg));
            rf
        } else {
            cur_fam_name.clone()
        };
        let family_changed = cur_fam_name != final_fam_name;
        if family_changed {
            // Drop stale family-parameter GUIDs belonging to the previous family so
            // BIMCraft `Model::check()` and future `read --drawings` never see foreign params.
            rec.remove("params");
        }

        // `at`
        if !read_p2(base.get("at")).is_some_and(|p| pts2_close_mm(p, at_mm, COORD_TOL_MM)) {
            rec.insert("at".to_string(), json!(at_mm));
        }

        // `angle`
        if item.contains_key("angle_deg") {
            let cur_angle = base.get("angle").and_then(Value::as_f64).unwrap_or(0.0);
            if !angles_close_deg(cur_angle, ir_angle) {
                if ir_angle.abs() <= 1e-9 && !base.contains_key("angle") {
                    rec.remove("angle");
                } else {
                    rec.insert("angle".to_string(), json!(ir_angle));
                }
            }
        }

        // `mirrored`
        if item.contains_key("mirrored") {
            let cur_mir = base
                .get("mirrored")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if cur_mir != ir_mirrored {
                if ir_mirrored {
                    rec.insert("mirrored".to_string(), json!(true));
                } else {
                    rec.remove("mirrored");
                }
            }
        }

        // `params`
        if let Some(ir_params) = item.get("parameters").and_then(Value::as_object) {
            if !ir_params.is_empty() {
                let mut existing_key_by_name: HashMap<String, String> = HashMap::new();
                if !family_changed {
                    if let Some(cur_params) = base.get("params").and_then(Value::as_object) {
                        for pk in cur_params.keys() {
                            let resolved = resolve_lib_name(pk, &cur_guid_to_name);
                            let pname = strip_family_prefix(&final_fam_name, resolved).trim();
                            if !pname.is_empty() {
                                existing_key_by_name.insert(pname.to_string(), pk.clone());
                            }
                        }
                    }
                }
                let mut params_map = rec
                    .get("params")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                let mut changed = false;
                for (k, v) in ir_params {
                    if v.is_null() {
                        continue;
                    }
                    if let Some(ek) = existing_key_by_name.get(k) {
                        if let Some((_, coerced)) = ensure_annotation_family_param(
                            project,
                            next_id,
                            &final_fam_name,
                            k,
                            v,
                            diagnostics,
                        ) {
                            if params_map.get(ek) != Some(&coerced) {
                                params_map.insert(ek.clone(), coerced);
                                changed = true;
                            }
                        }
                    } else if let Some((pg, coerced)) = ensure_annotation_family_param(
                        project,
                        next_id,
                        &final_fam_name,
                        k,
                        v,
                        diagnostics,
                    ) {
                        params_map.insert(pg, coerced);
                        changed = true;
                    }
                }
                if changed {
                    rec.insert("params".to_string(), Value::Object(params_map));
                }
            }
        }

        return Ok(Some(rec));
    }

    // Create new BIMCraft Annotation
    let (resolved_fam, fam_guid, type_guid) =
        ensure_annotation_family_and_type(project, next_id, want_fam, want_type, diagnostics);

    let mut rec = Map::new();
    rec.insert("guid".to_string(), json!(guid));
    rec.insert("category".to_string(), json!("annotation"));
    rec.insert("view".to_string(), json!(target_view.bimc_view_guid));
    rec.insert("family".to_string(), json!(fam_guid));
    rec.insert("type".to_string(), json!(type_guid));
    rec.insert("at".to_string(), json!(at_mm));
    if ir_angle.abs() > 1e-9 {
        rec.insert("angle".to_string(), json!(ir_angle));
    }
    if ir_mirrored {
        rec.insert("mirrored".to_string(), json!(true));
    }
    if let Some(ir_params) = item.get("parameters").and_then(Value::as_object) {
        let mut params_map = Map::new();
        for (k, v) in ir_params {
            if v.is_null() {
                continue;
            }
            if let Some((pg, coerced)) = ensure_annotation_family_param(
                project,
                next_id,
                &resolved_fam,
                k,
                v,
                diagnostics,
            ) {
                params_map.insert(pg, coerced);
            }
        }
        if !params_map.is_empty() {
            rec.insert("params".to_string(), Value::Object(params_map));
        }
    }

    Ok(Some(rec))
}

fn matches_annotation_view(target_view: &WrittenViewTarget, cur_view_guid: &str) -> bool {
    if target_view.ceiling {
        crate::drawings::identity::same_guid(cur_view_guid, &target_view.bimc_view_guid)
    } else {
        target_view.matches_bimc_view(cur_view_guid, false)
    }
}
