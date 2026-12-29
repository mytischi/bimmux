//! BIMCraft `Spot` (`category: "spot"`) <-> IR v0.4 `DrawingItem::Spot` conversion
//! and surgical `--base` patching (ARC-215a).
//!
//! Covers all three spot kinds:
//! - `coordinate: true` -> `spot_kind: "coordinate"`
//! - `slope: true` -> `spot_kind: "slope"`
//! - otherwise -> `spot_kind: "elevation"`

use crate::drawings::identity::{resolve_export_identity, same_guid, DrawingSidecar};
use crate::drawings::refs::{read_p2, shift_p2, ExportRefIndex, WriteTargetIndex};
use crate::drawings::types::resolve_lib_name;
use crate::drawings::views::{ViewFrameKind, WrittenViewTarget};
use crate::drawings::{pts2_close_mm, CoordXform, COORD_TOL_MM};
use crate::json_mut::object_mut;
use bimmux_ir::errors::CliError;
use serde_json::{json, Map, Value};
use std::collections::HashMap;

const DEFAULT_SPOT_COORD_TYPE: &str = "Spot Coordinate - Project Base Point";
const SURVEY_SPOT_COORD_TYPE: &str = "Spot Coordinate - Survey Point";
const DEFAULT_SPOT_ELEV_TYPE: &str = "Spot Elevation";

fn bimc_origin_to_ir_relative_to(raw: Option<&str>) -> &'static str {
    match raw.map(str::trim).unwrap_or("base").to_ascii_lowercase().as_str() {
        "survey" | "shared" => "survey",
        "internal" => "internal",
        _ => "project_base",
    }
}

fn ir_relative_to_bimc_origin(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "survey" | "shared" => "survey",
        "internal" => "internal",
        _ => "base",
    }
}

fn resolve_spot_origin<'a>(
    el_origin: Option<&'a str>,
    spot_kind: &str,
    type_name: Option<&str>,
    root: &'a Map<String, Value>,
) -> Option<&'a str> {
    if let Some(o) = el_origin.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(o);
    }
    if spot_kind == "coordinate" {
        if let Some(tn) = type_name.map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(type_origin) = root
                .get("spot_coordinate_types")
                .and_then(|m| m.get(tn))
                .and_then(|t| t.get("origin"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Some(type_origin);
            }
            if root.get("spot_coordinate_types").is_none() && tn == SURVEY_SPOT_COORD_TYPE {
                return Some("survey");
            }
        }
    }
    None
}

fn read_origin_pt3(root: &Map<String, Value>, origin: &str) -> [f64; 3] {
    let coords = root.get("coordinates");
    let field = match origin {
        "survey" => "survey",
        "project_base" | "base" => "base",
        _ => return [0.0, 0.0, 0.0],
    };
    let Some(arr) = coords.and_then(|c| c.get(field)).and_then(Value::as_array) else {
        return [0.0, 0.0, 0.0];
    };
    if arr.len() < 3 {
        return [0.0, 0.0, 0.0];
    }
    match (arr[0].as_f64(), arr[1].as_f64(), arr[2].as_f64()) {
        (Some(x), Some(y), Some(z)) if x.is_finite() && y.is_finite() && z.is_finite() => [x, y, z],
        _ => [0.0, 0.0, 0.0],
    }
}

/// Ensure a named spot type exists in the project's `spot_coordinate_types` or
/// `spot_elevation_types` map so BIMCraft `Model::check()` accepts the file.
fn ensure_spot_type_in_project(
    project: &mut Map<String, Value>,
    spot_kind: &str,
    type_name: &str,
) {
    let trimmed = type_name.trim();
    if trimmed.is_empty() {
        return;
    }
    if spot_kind == "coordinate" {
        let already_has_map = project.contains_key("spot_coordinate_types");
        if !already_has_map
            && (trimmed == DEFAULT_SPOT_COORD_TYPE || trimmed == SURVEY_SPOT_COORD_TYPE)
        {
            return;
        }
        let map = object_mut(project, "spot_coordinate_types");
        if !already_has_map {
            map.entry(DEFAULT_SPOT_COORD_TYPE.to_string())
                .or_insert_with(|| json!({}));
            map.entry(SURVEY_SPOT_COORD_TYPE.to_string())
                .or_insert_with(|| json!({ "origin": "survey", "units": "m", "decimals": 4 }));
        }
        map.entry(trimmed.to_string())
            .or_insert_with(|| json!({}));
    } else {
        let already_has_map = project.contains_key("spot_elevation_types");
        if !already_has_map && trimmed == DEFAULT_SPOT_ELEV_TYPE {
            return;
        }
        let map = object_mut(project, "spot_elevation_types");
        if !already_has_map {
            map.entry(DEFAULT_SPOT_ELEV_TYPE.to_string())
                .or_insert_with(|| json!({}));
        }
        map.entry(trimmed.to_string())
            .or_insert_with(|| json!({}));
    }
}

/// Export a BIMCraft `Spot` record (`category: "spot"`) to IR v0.4 `DrawingItem::Spot`.
/// Returns `Ok(None)` when skipped with a diagnostic (caller marks `drawings.complete = false`).
#[allow(clippy::too_many_arguments)]
pub fn extract_spot(
    id_str: &str,
    el: &Value,
    view_key: &str,
    frame: ViewFrameKind,
    origin_shift: [f64; 3],
    refs: &ExportRefIndex<'_>,
    sidecar: Option<&DrawingSidecar>,
    diagnostics: &mut Vec<Value>,
) -> Result<Option<Value>, CliError> {
    if matches!(frame, ViewFrameKind::Sheet | ViewFrameKind::Drafting) {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_UNSUPPORTED",
            "message": format!("Skipped BIMCraft spot (id={id_str}): spots are not supported on sheets or drafting views."),
            "metrics": { "bimcraft_id": id_str, "category": "spot" }
        }));
        return Ok(None);
    }

    let raw_guid = el.get("guid").and_then(Value::as_str);
    let label_ctx = format!("spot id={id_str}");
    let (sync_key, revit_uid) = resolve_export_identity("spot", raw_guid, &label_ctx, sidecar)?;

    let is_coord = el
        .get("coordinate")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let is_slope = el.get("slope").and_then(Value::as_bool).unwrap_or(false);
    let spot_kind = if is_coord {
        "coordinate"
    } else if is_slope {
        "slope"
    } else {
        "elevation"
    };

    if spot_kind == "coordinate" && frame != ViewFrameKind::Plan {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_UNSUPPORTED",
            "message": format!("Skipped BIMCraft spot coordinate (id={id_str}): spot coordinates are only supported in plan views."),
            "metrics": { "bimcraft_id": id_str, "category": "spot", "spot_kind": spot_kind }
        }));
        return Ok(None);
    }

    let Some(raw_at) = read_p2(el.get("at")) else {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_SKIPPED",
            "message": format!("Skipped BIMCraft spot (id={id_str}) with missing or non-finite 'at'."),
            "metrics": { "bimcraft_id": id_str, "category": "spot" }
        }));
        return Ok(None);
    };

    let host_guid = el
        .get("host")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let target_key: Option<String> = match host_guid {
        Some(hg) => match refs.resolve_target_key(hg) {
            Some(tk) => Some(tk.to_string()),
            None => {
                diagnostics.push(json!({
                    "filter": "bimmux-bimcraft",
                    "level": "warn",
                    "code": "BIMCRAFT_DRAWING_SKIPPED",
                    "message": format!("Skipped BIMCraft spot (id={id_str}): host element '{hg}' was not exported to IR."),
                    "metrics": { "bimcraft_id": id_str, "category": "spot", "host": hg }
                }));
                return Ok(None);
            }
        },
        None => None,
    };

    let at = shift_p2(raw_at, frame, origin_shift);
    let end = read_p2(el.get("end")).map(|p| shift_p2(p, frame, origin_shift));
    let type_name = el
        .get("type")
        .and_then(Value::as_str)
        .map(|raw| resolve_lib_name(raw, refs.guid_to_name()).trim())
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let raw_origin = resolve_spot_origin(
        el.get("origin").and_then(Value::as_str),
        spot_kind,
        type_name.as_deref(),
        refs.root(),
    );
    let relative_to = bimc_origin_to_ir_relative_to(raw_origin);

    // Analytical read-only check values for `measured`
    let origin_pt = read_origin_pt3(refs.root(), relative_to);
    let mut measured = Map::new();
    match spot_kind {
        "coordinate" => {
            if frame == ViewFrameKind::Plan {
                measured.insert("east".to_string(), json!(raw_at[0] - origin_pt[0]));
                measured.insert("north".to_string(), json!(raw_at[1] - origin_pt[1]));
            }
        }
        "elevation" => match frame {
            ViewFrameKind::Section => {
                measured.insert("elevation".to_string(), json!(raw_at[1] - origin_pt[2]));
            }
            ViewFrameKind::Plan => {
                if let Some(hg) = host_guid {
                    if let Some((_, top_z)) = refs.element_z_span(hg) {
                        measured.insert("elevation".to_string(), json!(top_z - origin_pt[2]));
                    }
                }
            }
            ViewFrameKind::Drafting | ViewFrameKind::Sheet => {}
        },
        "slope" => {
            if let Some(hg) = host_guid {
                if let Some(host_el) = refs.element_by_guid(hg) {
                    if let Some(s) = host_el
                        .get("slope")
                        .and_then(Value::as_f64)
                        .filter(|v| v.is_finite())
                    {
                        measured.insert("slope_deg".to_string(), json!(s));
                    }
                }
            }
        }
        _ => {}
    }

    let mut obj = Map::new();
    obj.insert("sync_key".to_string(), json!(sync_key));
    obj.insert("kind".to_string(), json!("spot"));
    if let Some(uid) = revit_uid {
        obj.insert("revit".to_string(), json!({ "unique_id": uid }));
    }
    obj.insert("view_key".to_string(), json!(view_key));
    obj.insert("spot_kind".to_string(), json!(spot_kind));
    match target_key {
        Some(tk) => {
            obj.insert("target_key".to_string(), json!(tk));
        }
        None => {
            obj.insert("target_key".to_string(), Value::Null);
        }
    }
    obj.insert("at".to_string(), json!(at));
    match end {
        Some(e) => {
            obj.insert("end".to_string(), json!(e));
        }
        None => {
            obj.insert("end".to_string(), Value::Null);
        }
    }
    obj.insert("bend".to_string(), Value::Null);
    match type_name {
        Some(tn) => {
            obj.insert("type_name".to_string(), json!(tn));
        }
        None => {
            obj.insert("type_name".to_string(), Value::Null);
        }
    }
    obj.insert("relative_to".to_string(), json!(relative_to));
    obj.insert("measured".to_string(), Value::Object(measured));

    Ok(Some(Value::Object(obj)))
}

/// Create or surgically patch a BIMCraft `Spot` (`category: "spot"`) from an IR v0.4 `DrawingItem::Spot`.
/// Returns `Ok(None)` when skipped with a diagnostic (caller marks `had_any_failure = true`).
#[allow(clippy::too_many_arguments)]
pub fn apply_spot(
    item: &Map<String, Value>,
    target_view: &WrittenViewTarget,
    guid: &str,
    existing_rec: Option<&Map<String, Value>>,
    base_guid_to_name: &HashMap<String, String>,
    write_targets: &WriteTargetIndex,
    project: &mut Map<String, Value>,
    xform: &CoordXform,
    unit_scale: f64,
    diagnostics: &mut Vec<Value>,
) -> Result<Option<Map<String, Value>>, CliError> {
    let sync_key = item.get("sync_key").and_then(Value::as_str).unwrap_or("");
    let spot_kind = item
        .get("spot_kind")
        .and_then(Value::as_str)
        .unwrap_or("elevation")
        .to_ascii_lowercase();
    if !matches!(spot_kind.as_str(), "elevation" | "coordinate" | "slope") {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_UNSUPPORTED",
            "message": format!("Skipped spot '{sync_key}': unsupported spot_kind '{spot_kind}'."),
            "metrics": { "sync_key": sync_key, "kind": "spot", "spot_kind": spot_kind }
        }));
        return Ok(None);
    }

    if matches!(
        target_view.frame,
        ViewFrameKind::Sheet | ViewFrameKind::Drafting
    ) {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_UNSUPPORTED",
            "message": format!("Skipped spot '{sync_key}': BIMCraft spots are not supported on sheets or drafting views."),
            "metrics": { "sync_key": sync_key, "kind": "spot" }
        }));
        return Ok(None);
    }

    if spot_kind == "coordinate" && target_view.frame != ViewFrameKind::Plan {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_UNSUPPORTED",
            "message": format!("Skipped spot coordinate '{sync_key}': BIMCraft spot coordinates are only supported in plan views."),
            "metrics": { "sync_key": sync_key, "kind": "spot", "spot_kind": spot_kind }
        }));
        return Ok(None);
    }

    let Some(ir_at_raw) = read_p2(item.get("at")) else {
        return Err(CliError::validation(
            "INVALID_DRAWING",
            format!("Spot '{sync_key}' is missing finite 'at' coordinates."),
            "Provide [x, y] for spot.at.",
            None,
        ));
    };
    let at_mm = xform.untransform_view_p2(
        [ir_at_raw[0] * unit_scale, ir_at_raw[1] * unit_scale],
        target_view.frame,
    );

    let resolved_host: Option<Option<String>> = match item.get("target_key") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(v) => {
            if let Some(tk) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                match write_targets.resolve_guid(tk) {
                    Some(g) => Some(Some(g.to_string())),
                    None => {
                        diagnostics.push(json!({
                            "filter": "bimmux-bimcraft",
                            "level": "warn",
                            "code": "BIMCRAFT_DRAWING_SKIPPED",
                            "message": format!("Skipped spot '{sync_key}': target_key '{tk}' did not resolve to a BIMCraft element."),
                            "metrics": { "sync_key": sync_key, "kind": "spot", "target_key": tk }
                        }));
                        return Ok(None);
                    }
                }
            } else {
                Some(None)
            }
        }
    };

    let ir_end_mm = read_p2(item.get("end")).map(|p| {
        xform.untransform_view_p2([p[0] * unit_scale, p[1] * unit_scale], target_view.frame)
    });

    if let Some(base) = existing_rec {
        let mut rec = base.clone();

        // View & ceiling
        let cur_view = base.get("view").and_then(Value::as_str).unwrap_or("");
        let cur_ceiling = base.get("ceiling").and_then(Value::as_bool).unwrap_or(false);
        if !target_view.matches_bimc_view(cur_view, cur_ceiling) {
            rec.insert("view".to_string(), json!(target_view.bimc_view_guid));
            if target_view.ceiling {
                rec.insert("ceiling".to_string(), json!(true));
            } else {
                rec.remove("ceiling");
            }
        }

        // `at`
        let cur_at = read_p2(base.get("at"));
        if !cur_at.is_some_and(|p| pts2_close_mm(p, at_mm, COORD_TOL_MM)) {
            rec.insert("at".to_string(), json!(at_mm));
        }

        // `host`
        if let Some(opt_host) = resolved_host {
            match opt_host {
                Some(hg) => {
                    let cur_host = base.get("host").and_then(Value::as_str).unwrap_or("");
                    if !same_guid(cur_host, &hg) {
                        rec.insert("host".to_string(), json!(hg));
                    }
                }
                None => {
                    rec.remove("host");
                }
            }
        }

        // `coordinate` / `slope` flags
        let want_coord = spot_kind == "coordinate";
        let want_slope = spot_kind == "slope";
        let cur_coord = base
            .get("coordinate")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let cur_slope = base.get("slope").and_then(Value::as_bool).unwrap_or(false);
        if cur_coord != want_coord {
            if want_coord {
                rec.insert("coordinate".to_string(), json!(true));
            } else {
                rec.remove("coordinate");
            }
        }
        if cur_slope != want_slope {
            if want_slope {
                rec.insert("slope".to_string(), json!(true));
            } else {
                rec.remove("slope");
            }
        }

        // `type` (applied before `origin` so origin inheritance sees the final type)
        match item.get("type_name") {
            None => {}
            Some(Value::Null) => {
                rec.remove("type");
            }
            Some(v) => {
                if let Some(tn) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    let cur_raw = base.get("type").and_then(Value::as_str).unwrap_or("");
                    let cur_name = resolve_lib_name(cur_raw, base_guid_to_name);
                    if cur_name != tn {
                        ensure_spot_type_in_project(project, &spot_kind, tn);
                        rec.insert("type".to_string(), json!(tn));
                    }
                } else {
                    rec.remove("type");
                }
            }
        }

        // `origin` from `relative_to` (respecting the final type's inherited origin)
        if let Some(rel) = item.get("relative_to").and_then(Value::as_str) {
            let want_origin = ir_relative_to_bimc_origin(rel);
            let final_type_raw = rec.get("type").and_then(Value::as_str).unwrap_or("");
            let final_type_name = resolve_lib_name(final_type_raw, base_guid_to_name);
            let final_type_opt = (!final_type_name.is_empty()).then_some(final_type_name);
            let inherited_origin =
                resolve_spot_origin(None, &spot_kind, final_type_opt, project).unwrap_or("base");
            let cur_effective_origin = resolve_spot_origin(
                rec.get("origin").and_then(Value::as_str),
                &spot_kind,
                final_type_opt,
                project,
            )
            .unwrap_or("base");
            if !cur_effective_origin.eq_ignore_ascii_case(want_origin) {
                if want_origin.eq_ignore_ascii_case(inherited_origin) {
                    rec.remove("origin");
                } else {
                    rec.insert("origin".to_string(), json!(want_origin));
                }
            }
        }

        // `end`
        match item.get("end") {
            None => {}
            Some(Value::Null) => {
                rec.remove("end");
            }
            Some(_) => {
                if let Some(end_mm) = ir_end_mm {
                    let cur_end = read_p2(base.get("end"));
                    if !cur_end.is_some_and(|p| pts2_close_mm(p, end_mm, COORD_TOL_MM)) {
                        rec.insert("end".to_string(), json!(end_mm));
                    }
                }
            }
        }

        return Ok(Some(rec));
    }

    // Create new BIMCraft Spot
    let mut rec = Map::new();
    rec.insert("guid".to_string(), json!(guid));
    rec.insert("category".to_string(), json!("spot"));
    rec.insert("view".to_string(), json!(target_view.bimc_view_guid));
    if target_view.ceiling {
        rec.insert("ceiling".to_string(), json!(true));
    }
    rec.insert("at".to_string(), json!(at_mm));
    if let Some(Some(hg)) = resolved_host {
        rec.insert("host".to_string(), json!(hg));
    }
    if spot_kind == "coordinate" {
        rec.insert("coordinate".to_string(), json!(true));
    } else if spot_kind == "slope" {
        rec.insert("slope".to_string(), json!(true));
    }
    let created_type = item
        .get("type_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(tn) = created_type {
        ensure_spot_type_in_project(project, &spot_kind, tn);
        rec.insert("type".to_string(), json!(tn));
    }
    if let Some(rel) = item.get("relative_to").and_then(Value::as_str) {
        let want_origin = ir_relative_to_bimc_origin(rel);
        let inherited_origin =
            resolve_spot_origin(None, &spot_kind, created_type, project).unwrap_or("base");
        if !want_origin.eq_ignore_ascii_case(inherited_origin) {
            rec.insert("origin".to_string(), json!(want_origin));
        }
    }
    if let Some(end_mm) = ir_end_mm {
        rec.insert("end".to_string(), json!(end_mm));
    }
    Ok(Some(rec))
}
