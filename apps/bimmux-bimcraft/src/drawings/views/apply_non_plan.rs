//! Apply IR v0.4 `section`, `elevation`, `drafting`, and `detail` views to a BIMCraft project.

use super::{
    alloc_fresh_element_id, crop2_approx_eq, emit_view_renamed_diagnostic, find_element_id_by_guid,
    materialize_primary_ceiling_planview, patch_graphics_scale, read_crop2, read_crop_visible,
    read_p2, register_view_name, register_view_number, resolve_drawing_slot,
    resolve_unique_view_name, sanitize_view_number, untransform_plan_crop, ViewFrameKind,
    ViewNameKind, WrittenViewTarget,
};
use crate::drawings::identity::DrawingSidecar;
use crate::drawings::{pts2_close_mm, CoordXform, COORD_TOL_MM};
use crate::guids::GuidIndex;
use crate::json_mut::object_mut;
use bimmux_ir::errors::CliError;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};

#[allow(clippy::too_many_arguments)]
pub(super) fn apply_section_or_elevation(
    view: &Map<String, Value>,
    kind: &str,
    sync_key: &str,
    revit_uid: Option<&str>,
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    source_id: &str,
    base_sidecar: Option<&DrawingSidecar>,
    out_sidecar: &mut DrawingSidecar,
    guid_index: &GuidIndex,
    xform: &CoordXform,
    unit_scale: f64,
    level_names: &HashSet<String>,
    used_view_names: &mut HashMap<String, String>,
    used_section_numbers: &mut HashMap<String, String>,
    used_elevation_numbers: &mut HashMap<String, String>,
    by_sync_key: &mut HashMap<String, WrittenViewTarget>,
    touched_keys: &mut HashSet<String>,
    written: &mut usize,
    updated: &mut usize,
    had_failure: &mut bool,
    diagnostics: &mut Vec<Value>,
) -> Result<(), CliError> {
    let is_elev = kind == "elevation";
    let (existing_id, guid) = resolve_drawing_slot(
        project,
        sync_key,
        revit_uid,
        source_id,
        base_sidecar,
        guid_index,
    );
    let existing_rec = existing_id
        .as_deref()
        .and_then(|id| project.get("elements").and_then(|e| e.get(id)))
        .and_then(Value::as_object)
        .cloned();

    if let Some(ref base) = existing_rec {
        let base_cat = base.get("category").and_then(Value::as_str).unwrap_or("");
        if base_cat != kind {
            return Err(CliError::validation(
                "DRAWING_KIND_CONFLICT",
                format!("View '{sync_key}' is '{kind}' in IR, but matched base BIMCraft record is '{base_cat}'."),
                "Use a distinct sync_key instead of reusing a record of a different category.",
                Some(json!({ "sync_key": sync_key, "incoming_kind": kind, "base_kind": base_cat })),
            ));
        }
    }

    let line_obj = view.get("line").and_then(Value::as_object);
    let (Some(raw_s), Some(raw_e)) = (
        read_p2(line_obj.and_then(|l| l.get("start"))),
        read_p2(line_obj.and_then(|l| l.get("end"))),
    ) else {
        *had_failure = true;
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_SKIPPED",
            "message": format!("Skipped {kind} view '{sync_key}': missing line start/end."),
            "metrics": { "sync_key": sync_key, "kind": kind }
        }));
        return Ok(());
    };
    let start_mm =
        xform.untransform_plan_p2([raw_s[0] * unit_scale, raw_s[1] * unit_scale]);
    let end_mm =
        xform.untransform_plan_p2([raw_e[0] * unit_scale, raw_e[1] * unit_scale]);
    if (end_mm[0] - start_mm[0]).hypot(end_mm[1] - start_mm[1]) <= 1e-3 {
        *had_failure = true;
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_SKIPPED",
            "message": format!("Skipped {kind} view '{sync_key}': degenerate cut line."),
            "metrics": { "sync_key": sync_key, "kind": kind }
        }));
        return Ok(());
    }

    let default_label = if is_elev { "Elevation" } else { "Section" };
    let ir_name = view
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(default_label);
    let name_kind = if is_elev {
        ViewNameKind::Elevation
    } else {
        ViewNameKind::Section
    };
    let (resolved_name, was_renamed) = resolve_unique_view_name(
        ir_name,
        name_kind,
        None,
        existing_id.as_deref(),
        level_names,
        used_view_names,
    );
    if was_renamed {
        emit_view_renamed_diagnostic(
            diagnostics,
            sync_key,
            kind,
            ir_name,
            &resolved_name,
        );
    }

    let mut ir_near = view
        .get("near")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .map(|v| v * unit_scale);
    if let Some(n) = ir_near {
        if n < 0.0 {
            ir_near = Some(0.0);
            diagnostics.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "info",
                "code": "BIMCRAFT_DRAWING_VIEW_ADJUSTED",
                "message": format!("Clamped negative near clip ({n} mm) on {kind} '{sync_key}' to 0.0 mm for BIMCraft."),
                "metrics": { "sync_key": sync_key, "kind": kind }
            }));
        }
    }
    let ir_far = view
        .get("far")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0)
        .map(|v| v * unit_scale);
    if let (Some(n), Some(f)) = (ir_near, ir_far) {
        if n >= f - 1e-3 {
            *had_failure = true;
            diagnostics.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": "BIMCRAFT_DRAWING_SKIPPED",
                "message": format!("Skipped {kind} view '{sync_key}': near ({n}) must be strictly less than far ({f})."),
                "metrics": { "sync_key": sync_key, "kind": kind }
            }));
            return Ok(());
        }
    }
    let ir_z_range = read_p2(view.get("z_range")).and_then(|[z0, z1]| {
        let b = xform.untransform_z(z0 * unit_scale);
        let t = xform.untransform_z(z1 * unit_scale);
        (b < t - 1e-3).then_some([b, t])
    });
    let ir_mark = if is_elev {
        read_p2(view.get("mark"))
            .map(|m| xform.untransform_plan_p2([m[0] * unit_scale, m[1] * unit_scale]))
    } else {
        None
    };
    let ir_crop_vis = view.get("crop_visible").and_then(Value::as_bool);

    let old_name = existing_rec
        .as_ref()
        .and_then(|b| b.get("name"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let old_number = existing_rec
        .as_ref()
        .and_then(|b| b.get("number"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    // Enforce BIMCraft `Model::check_section_numbers()`: section and elevation
    // numbers must be non-empty and unique within their own kind. Strip Revit
    // unplaced-view placeholders ("-", "---") and omit colliding numbers with a
    // non-fatal diagnostic so the output `.bimc` stays 100% openable.
    let used_numbers = if is_elev {
        used_elevation_numbers
    } else {
        used_section_numbers
    };
    let candidate_number: Option<String> = match view.get("number") {
        None => existing_rec
            .as_ref()
            .and_then(|b| b.get("number"))
            .and_then(Value::as_str)
            .and_then(|s| sanitize_view_number(Some(s))),
        Some(Value::Null) => None,
        Some(v) => sanitize_view_number(v.as_str()),
    };
    let resolved_number: Option<String> = match candidate_number {
        Some(num) => {
            let taken_by_other = used_numbers
                .get(&num)
                .is_some_and(|owner| existing_id.as_deref().is_none_or(|sid| owner != sid));
            if taken_by_other {
                diagnostics.push(json!({
                    "filter": "bimmux-bimcraft",
                    "level": "warn",
                    "code": "BIMCRAFT_DRAWING_NUMBER_CONFLICT",
                    "message": format!(
                        "Omitted duplicate {kind} number '{num}' on view '{sync_key}': already used by another {kind}."
                    ),
                    "metrics": {
                        "sync_key": sync_key,
                        "kind": kind,
                        "number": num
                    }
                }));
                None
            } else {
                Some(num)
            }
        }
        None => None,
    };

    let (id_str, rec, is_upd) = if let Some(base) = existing_rec {
        let mut rec = base.clone();
        if base.get("name").and_then(Value::as_str) != Some(resolved_name.as_str()) {
            rec.insert("name".to_string(), json!(resolved_name));
        }
        match resolved_number.as_deref() {
            Some(s) => {
                if base.get("number").and_then(Value::as_str) != Some(s) {
                    rec.insert("number".to_string(), json!(s));
                }
            }
            None => {
                rec.remove("number");
            }
        }
        if !read_p2(base.get("start"))
            .is_some_and(|p| pts2_close_mm(p, start_mm, COORD_TOL_MM))
        {
            rec.insert("start".to_string(), json!(start_mm));
        }
        if !read_p2(base.get("end"))
            .is_some_and(|p| pts2_close_mm(p, end_mm, COORD_TOL_MM))
        {
            rec.insert("end".to_string(), json!(end_mm));
        }
        match view.get("near") {
            None => {}
            Some(Value::Null) => {
                rec.remove("near");
            }
            Some(_) => {
                if let Some(n) = ir_near {
                    let cur = base.get("near").and_then(Value::as_f64);
                    if cur.is_none_or(|c| (c - n).abs() > COORD_TOL_MM) {
                        rec.insert("near".to_string(), json!(n));
                    }
                }
            }
        }
        match view.get("far") {
            None => {}
            Some(Value::Null) => {
                rec.remove("depth");
            }
            Some(_) => {
                if let Some(f) = ir_far {
                    let cur = base.get("depth").and_then(Value::as_f64);
                    if cur.is_none_or(|c| (c - f).abs() > COORD_TOL_MM) {
                        rec.insert("depth".to_string(), json!(f));
                    }
                }
            }
        }
        match view.get("z_range") {
            None => {}
            Some(Value::Null) => {
                rec.remove("crop");
            }
            Some(_) => {
                if let Some(zr) = ir_z_range {
                    let cur = read_p2(base.get("crop"));
                    if !cur.is_some_and(|c| {
                        (c[0] - zr[0]).abs() <= COORD_TOL_MM
                            && (c[1] - zr[1]).abs() <= COORD_TOL_MM
                    }) {
                        rec.insert("crop".to_string(), json!(zr));
                    }
                }
            }
        }
        if is_elev {
            match view.get("mark") {
                None => {}
                Some(Value::Null) => {
                    rec.remove("mark");
                }
                Some(_) => {
                    if let Some(m) = ir_mark {
                        let cur = read_p2(base.get("mark"));
                        if !cur.is_some_and(|p| pts2_close_mm(p, m, COORD_TOL_MM)) {
                            rec.insert("mark".to_string(), json!(m));
                        }
                    }
                }
            }
        }
        if let Some(cv) = ir_crop_vis {
            if read_crop_visible(&Value::Object(base.clone())) != cv {
                if cv {
                    rec.remove("crop_visible");
                } else {
                    rec.insert("crop_visible".to_string(), json!(false));
                }
            }
        }
        patch_graphics_scale(&mut rec, view.get("scale"));
        let id = existing_id.unwrap_or_else(|| alloc_fresh_element_id(project, next_id));
        (id, rec, true)
    } else {
        let id = alloc_fresh_element_id(project, next_id);
        let mut rec = Map::new();
        rec.insert("guid".to_string(), json!(guid));
        rec.insert("category".to_string(), json!(kind));
        rec.insert("name".to_string(), json!(resolved_name));
        if let Some(ref num) = resolved_number {
            rec.insert("number".to_string(), json!(num));
        }
        rec.insert("start".to_string(), json!(start_mm));
        rec.insert("end".to_string(), json!(end_mm));
        if let Some(n) = ir_near {
            rec.insert("near".to_string(), json!(n));
        }
        if let Some(f) = ir_far {
            rec.insert("depth".to_string(), json!(f));
        }
        if let Some(zr) = ir_z_range {
            rec.insert("crop".to_string(), json!(zr));
        }
        if let Some(m) = ir_mark {
            rec.insert("mark".to_string(), json!(m));
        }
        if ir_crop_vis == Some(false) {
            rec.insert("crop_visible".to_string(), json!(false));
        }
        patch_graphics_scale(&mut rec, view.get("scale"));
        (id, rec, false)
    };

    register_view_name(
        used_view_names,
        &id_str,
        old_name.as_deref(),
        &resolved_name,
    );
    register_view_number(
        used_numbers,
        &id_str,
        old_number.as_deref(),
        resolved_number.as_deref(),
    );
    object_mut(project, "elements").insert(id_str, Value::Object(rec));
    *written += 1;
    if is_upd {
        *updated += 1;
    }
    by_sync_key.insert(
        sync_key.to_string(),
        WrittenViewTarget {
            bimc_view_guid: guid.clone(),
            alt_bimc_view_guid: None,
            level_guid: None,
            is_explicit_planview: false,
            is_detail: false,
            ceiling: false,
            frame: ViewFrameKind::Section,
        },
    );
    if !sync_key.starts_with("bimcraft/") || revit_uid.is_some() {
        out_sidecar.upsert(
            sync_key.to_string(),
            kind.to_string(),
            guid,
            revit_uid,
            None,
        );
    }
    touched_keys.insert(sync_key.to_string());
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn apply_drafting_view(
    view: &Map<String, Value>,
    sync_key: &str,
    revit_uid: Option<&str>,
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    source_id: &str,
    base_sidecar: Option<&DrawingSidecar>,
    out_sidecar: &mut DrawingSidecar,
    guid_index: &GuidIndex,
    unit_scale: f64,
    level_names: &HashSet<String>,
    used_view_names: &mut HashMap<String, String>,
    explicit_crop_drafting_keys: &mut HashSet<String>,
    by_sync_key: &mut HashMap<String, WrittenViewTarget>,
    touched_keys: &mut HashSet<String>,
    written: &mut usize,
    updated: &mut usize,
    diagnostics: &mut Vec<Value>,
) -> Result<(), CliError> {
    let (existing_id, guid) = resolve_drawing_slot(
        project,
        sync_key,
        revit_uid,
        source_id,
        base_sidecar,
        guid_index,
    );
    let existing_rec = existing_id
        .as_deref()
        .and_then(|id| project.get("elements").and_then(|e| e.get(id)))
        .and_then(Value::as_object)
        .cloned();

    if let Some(ref base) = existing_rec {
        let base_cat = base.get("category").and_then(Value::as_str).unwrap_or("");
        if base_cat != "drafting" {
            return Err(CliError::validation(
                "DRAWING_KIND_CONFLICT",
                format!("View '{sync_key}' is 'drafting' in IR, but matched base BIMCraft record is '{base_cat}'."),
                "Use a distinct sync_key instead of reusing a record of a different category.",
                Some(json!({ "sync_key": sync_key, "incoming_kind": "drafting", "base_kind": base_cat })),
            ));
        }
    }

    let ir_name = view
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("Drafting");
    let (resolved_name, was_renamed) = resolve_unique_view_name(
        ir_name,
        ViewNameKind::Drafting,
        None,
        existing_id.as_deref(),
        level_names,
        used_view_names,
    );
    if was_renamed {
        emit_view_renamed_diagnostic(
            diagnostics,
            sync_key,
            "drafting",
            ir_name,
            &resolved_name,
        );
    }

    let raw_scale = view
        .get("scale")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(1.0);
    let scale = raw_scale.clamp(1.0, 100_000.0);
    if (scale - raw_scale).abs() > 1e-6 {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_VIEW_ADJUSTED",
            "message": format!("Clamped drafting view '{sync_key}' scale from 1:{raw_scale} to 1:{scale} (BIMCraft allows 1:1..1:100000)."),
            "metrics": { "sync_key": sync_key, "kind": "drafting", "original_scale": raw_scale, "clamped_scale": scale }
        }));
    }

    // Drafting view coordinates are 1:1 view-local mm (scaled by `unit_scale`,
    // NEVER shifted or rotated by `coord_system`).
    let raw_crop_field = view
        .get("crop")
        .or_else(|| view.get("extensions").and_then(|x| x.get("crop")));
    let parsed_crop_mm: Option<[[f64; 2]; 2]> = match raw_crop_field {
        Some(v) if !v.is_null() => {
            if let Some(raw_c) = read_crop2(Some(v)) {
                let x0 = (raw_c[0][0] * unit_scale).min(raw_c[1][0] * unit_scale);
                let x1 = (raw_c[0][0] * unit_scale).max(raw_c[1][0] * unit_scale);
                let y0 = (raw_c[0][1] * unit_scale).min(raw_c[1][1] * unit_scale);
                let y1 = (raw_c[0][1] * unit_scale).max(raw_c[1][1] * unit_scale);
                if x0 < x1 - 1e-3 && y0 < y1 - 1e-3 {
                    Some([[x0, y0], [x1, y1]])
                } else {
                    diagnostics.push(json!({
                        "filter": "bimmux-bimcraft",
                        "level": "warn",
                        "code": "BIMCRAFT_DRAWING_VIEW_ADJUSTED",
                        "message": format!("Omitted degenerate crop region on drafting view '{sync_key}'."),
                        "metrics": { "sync_key": sync_key, "kind": "drafting" }
                    }));
                    None
                }
            } else {
                None
            }
        }
        _ => None,
    };

    let raw_number_field = view
        .get("number")
        .or_else(|| view.get("extensions").and_then(|x| x.get("number")));
    let sanitize_drafting_number = |raw: Option<&str>| -> Option<String> {
        let s = sanitize_view_number(raw)?;
        let clean: String = s
            .chars()
            .filter(|c| !c.is_control())
            .take(32)
            .collect();
        let trimmed = clean.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    };

    let had_explicit_crop = parsed_crop_mm.is_some()
        || (existing_rec.is_some() && sync_key.starts_with("bimcraft/"));
    if had_explicit_crop {
        explicit_crop_drafting_keys.insert(sync_key.to_string());
    }

    let old_name = existing_rec
        .as_ref()
        .and_then(|b| b.get("name"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let (id_str, rec, is_upd) = if let Some(base) = existing_rec {
        let mut rec = base.clone();
        if base.get("name").and_then(Value::as_str) != Some(resolved_name.as_str()) {
            rec.insert("name".to_string(), json!(resolved_name));
        }
        let cur_scale = base.get("scale").and_then(Value::as_f64);
        if cur_scale.is_none_or(|c| (c - scale).abs() > 1e-6) {
            rec.insert("scale".to_string(), json!(scale));
        }
        match raw_crop_field {
            None => {}
            Some(Value::Null) => {
                rec.remove("crop");
            }
            Some(_) => {
                if let Some(nc) = parsed_crop_mm {
                    let cur = read_crop2(base.get("crop"));
                    if !cur.is_some_and(|c| crop2_approx_eq(c, nc, COORD_TOL_MM)) {
                        rec.insert("crop".to_string(), json!(nc));
                    }
                }
            }
        }
        match raw_number_field {
            None => {}
            Some(Value::Null) => {
                rec.remove("number");
            }
            Some(v) => match sanitize_drafting_number(v.as_str()) {
                Some(s) => {
                    if base.get("number").and_then(Value::as_str) != Some(s.as_str()) {
                        rec.insert("number".to_string(), json!(s));
                    }
                }
                None => {
                    rec.remove("number");
                }
            },
        }
        let id = existing_id.unwrap_or_else(|| alloc_fresh_element_id(project, next_id));
        (id, rec, true)
    } else {
        let id = alloc_fresh_element_id(project, next_id);
        let mut rec = Map::new();
        rec.insert("guid".to_string(), json!(guid));
        rec.insert("category".to_string(), json!("drafting"));
        rec.insert("name".to_string(), json!(resolved_name));
        rec.insert("scale".to_string(), json!(scale));
        if let Some(nc) = parsed_crop_mm {
            rec.insert("crop".to_string(), json!(nc));
        }
        if let Some(num) =
            raw_number_field.and_then(|v| sanitize_drafting_number(v.as_str()))
        {
            rec.insert("number".to_string(), json!(num));
        }
        (id, rec, false)
    };

    register_view_name(
        used_view_names,
        &id_str,
        old_name.as_deref(),
        &resolved_name,
    );
    object_mut(project, "elements").insert(id_str, Value::Object(rec));
    *written += 1;
    if is_upd {
        *updated += 1;
    }
    by_sync_key.insert(
        sync_key.to_string(),
        WrittenViewTarget {
            bimc_view_guid: guid.clone(),
            alt_bimc_view_guid: None,
            level_guid: None,
            is_explicit_planview: false,
            is_detail: false,
            ceiling: false,
            frame: ViewFrameKind::Drafting,
        },
    );
    if !sync_key.starts_with("bimcraft/") || revit_uid.is_some() {
        out_sidecar.upsert(
            sync_key.to_string(),
            "drafting".to_string(),
            guid,
            revit_uid,
            None,
        );
    }
    touched_keys.insert(sync_key.to_string());
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn apply_detail_views(
    ir_views: &[Value],
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    source_id: &str,
    base_sidecar: Option<&DrawingSidecar>,
    out_sidecar: &mut DrawingSidecar,
    guid_index: &GuidIndex,
    xform: &CoordXform,
    unit_scale: f64,
    level_names: &HashSet<String>,
    used_view_names: &mut HashMap<String, String>,
    by_sync_key: &mut HashMap<String, WrittenViewTarget>,
    unsupported_view_keys: &mut HashSet<String>,
    touched_keys: &mut HashSet<String>,
    written: &mut usize,
    updated: &mut usize,
    had_failure: &mut bool,
    diagnostics: &mut Vec<Value>,
) -> Result<(), CliError> {
    // Pass 3: Materialize Detail views (`kind == "detail"`) after plans, sections, and elevations
    for raw in ir_views {
        let Some(view) = raw.as_object() else {
            continue;
        };
        if view.get("kind").and_then(Value::as_str) != Some("detail") {
            continue;
        }
        let sync_key = view.get("sync_key").and_then(Value::as_str).unwrap_or("");
        let revit_uid = view
            .get("revit")
            .and_then(|r| r.get("unique_id"))
            .and_then(Value::as_str);
        let parent_key = view
            .get("parent_view_key")
            .and_then(Value::as_str)
            .unwrap_or("");

        if unsupported_view_keys.contains(parent_key) {
            *had_failure = true;
            unsupported_view_keys.insert(sync_key.to_string());
            diagnostics.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": "BIMCRAFT_DRAWING_UNSUPPORTED",
                "message": format!("Skipped detail view '{sync_key}': parent view '{parent_key}' is unsupported in BIMCraft."),
                "metrics": { "sync_key": sync_key, "kind": "detail", "parent_view_key": parent_key }
            }));
            continue;
        }

        let Some(mut parent_target) = by_sync_key.get(parent_key).cloned() else {
            *had_failure = true;
            diagnostics.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": "BIMCRAFT_DRAWING_SKIPPED",
                "message": format!("Skipped detail view '{sync_key}': parent_view_key '{parent_key}' did not resolve to a written view."),
                "metrics": { "sync_key": sync_key, "kind": "detail", "parent_view_key": parent_key }
            }));
            continue;
        };
        if matches!(
            parent_target.frame,
            ViewFrameKind::Sheet | ViewFrameKind::Drafting
        ) || parent_target.is_detail
        {
            *had_failure = true;
            unsupported_view_keys.insert(sync_key.to_string());
            diagnostics.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": "BIMCRAFT_DRAWING_UNSUPPORTED",
                "message": format!("Skipped detail view '{sync_key}': BIMCraft detail parent must be a plan, section, or elevation."),
                "metrics": { "sync_key": sync_key, "kind": "detail", "parent_view_key": parent_key }
            }));
            continue;
        }
        // If parent is an implicit primary ceiling plan, materialize an explicit ceiling PlanView
        if parent_target.ceiling && !parent_target.is_explicit_planview {
            if let Some(updated_parent) = materialize_primary_ceiling_planview(
                parent_key,
                &parent_target,
                project,
                next_id,
                source_id,
                guid_index,
            ) {
                if let Some(pv_id) = find_element_id_by_guid(project, &updated_parent.bimc_view_guid)
                {
                    if let Some(pv_name) = project
                        .get("elements")
                        .and_then(|e| e.get(&pv_id))
                        .and_then(|v| v.get("name"))
                        .and_then(Value::as_str)
                        .map(str::to_string)
                    {
                        register_view_name(used_view_names, &pv_id, None, &pv_name);
                    }
                }
                by_sync_key.insert(parent_key.to_string(), updated_parent.clone());
                parent_target = updated_parent;
            }
        }

        let (existing_id, guid) = resolve_drawing_slot(
            project,
            sync_key,
            revit_uid,
            source_id,
            base_sidecar,
            guid_index,
        );
        let existing_rec = existing_id
            .as_deref()
            .and_then(|id| project.get("elements").and_then(|e| e.get(id)))
            .and_then(Value::as_object)
            .cloned();

        if let Some(ref base) = existing_rec {
            let base_cat = base.get("category").and_then(Value::as_str).unwrap_or("");
            if base_cat != "detail" {
                return Err(CliError::validation(
                    "DRAWING_KIND_CONFLICT",
                    format!("View '{sync_key}' is 'detail' in IR, but matched base BIMCraft record is '{base_cat}'."),
                    "Use a distinct sync_key instead of reusing a record of a different category.",
                    Some(json!({ "sync_key": sync_key, "incoming_kind": "detail", "base_kind": base_cat })),
                ));
            }
        }

        let Some(raw_region) = read_crop2(view.get("region")) else {
            *had_failure = true;
            diagnostics.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": "BIMCRAFT_DRAWING_SKIPPED",
                "message": format!("Skipped detail view '{sync_key}': missing or invalid region."),
                "metrics": { "sync_key": sync_key, "kind": "detail" }
            }));
            continue;
        };
        let region_mm = match parent_target.frame {
            ViewFrameKind::Plan => untransform_plan_crop(raw_region, xform, unit_scale),
            ViewFrameKind::Section => {
                let x0 = (raw_region[0][0] * unit_scale).min(raw_region[1][0] * unit_scale);
                let x1 = (raw_region[0][0] * unit_scale).max(raw_region[1][0] * unit_scale);
                let z0 =
                    xform.untransform_z((raw_region[0][1] * unit_scale).min(raw_region[1][1] * unit_scale));
                let z1 =
                    xform.untransform_z((raw_region[0][1] * unit_scale).max(raw_region[1][1] * unit_scale));
                [[x0, z0], [x1, z1]]
            }
            ViewFrameKind::Drafting | ViewFrameKind::Sheet => continue,
        };
        if !(region_mm[0][0] < region_mm[1][0] - 1e-3 && region_mm[0][1] < region_mm[1][1] - 1e-3) {
            *had_failure = true;
            diagnostics.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": "BIMCRAFT_DRAWING_SKIPPED",
                "message": format!("Skipped detail view '{sync_key}': degenerate detail region."),
                "metrics": { "sync_key": sync_key, "kind": "detail" }
            }));
            continue;
        }

        let raw_scale = view
            .get("scale")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(10.0);
        let scale = raw_scale.clamp(1.0, 50.0);
        if (scale - raw_scale).abs() > 1e-6 {
            diagnostics.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": "BIMCRAFT_DRAWING_VIEW_ADJUSTED",
                "message": format!("Clamped detail view '{sync_key}' scale from 1:{raw_scale} to 1:{scale} (BIMCraft allows 1:1..1:50)."),
                "metrics": { "sync_key": sync_key, "kind": "detail", "original_scale": raw_scale, "clamped_scale": scale }
            }));
        }

        let ir_mark = read_p2(view.get("mark")).map(|m| {
            xform.untransform_view_p2([m[0] * unit_scale, m[1] * unit_scale], parent_target.frame)
        });
        let ir_name = view
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Detail");
        let (resolved_name, was_renamed) = resolve_unique_view_name(
            ir_name,
            ViewNameKind::Detail,
            None,
            existing_id.as_deref(),
            level_names,
            used_view_names,
        );
        if was_renamed {
            emit_view_renamed_diagnostic(diagnostics, sync_key, "detail", ir_name, &resolved_name);
        }

        let old_name = existing_rec
            .as_ref()
            .and_then(|b| b.get("name"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let (id_str, rec, is_upd) = if let Some(base) = existing_rec {
            let mut rec = base.clone();
            if base.get("name").and_then(Value::as_str) != Some(resolved_name.as_str()) {
                rec.insert("name".to_string(), json!(resolved_name));
            }
            let cur_parent = base.get("parent").and_then(Value::as_str).unwrap_or("");
            if !parent_target.matches_bimc_view(cur_parent, parent_target.ceiling) {
                rec.insert("parent".to_string(), json!(parent_target.bimc_view_guid));
            }
            if !read_crop2(base.get("region"))
                .is_some_and(|c| crop2_approx_eq(c, region_mm, COORD_TOL_MM))
            {
                rec.insert("region".to_string(), json!(region_mm));
            }
            let cur_scale = base.get("scale").and_then(Value::as_f64);
            if cur_scale.is_none_or(|c| (c - scale).abs() > 1e-6) {
                rec.insert("scale".to_string(), json!(scale));
            }
            match view.get("number") {
                None => {}
                Some(Value::Null) => {
                    rec.remove("number");
                }
                Some(v) => match sanitize_view_number(v.as_str()) {
                    Some(s) => {
                        if base.get("number").and_then(Value::as_str) != Some(s.as_str()) {
                            rec.insert("number".to_string(), json!(s));
                        }
                    }
                    None => {
                        rec.remove("number");
                    }
                },
            }
            match view.get("mark") {
                None => {}
                Some(Value::Null) => {
                    rec.remove("mark");
                }
                Some(_) => {
                    if let Some(m) = ir_mark {
                        let cur = read_p2(base.get("mark"));
                        if !cur.is_some_and(|p| pts2_close_mm(p, m, COORD_TOL_MM)) {
                            rec.insert("mark".to_string(), json!(m));
                        }
                    }
                }
            }
            let id = existing_id.unwrap_or_else(|| alloc_fresh_element_id(project, next_id));
            (id, rec, true)
        } else {
            let id = alloc_fresh_element_id(project, next_id);
            let mut rec = Map::new();
            rec.insert("guid".to_string(), json!(guid));
            rec.insert("category".to_string(), json!("detail"));
            rec.insert("name".to_string(), json!(resolved_name));
            rec.insert("parent".to_string(), json!(parent_target.bimc_view_guid));
            rec.insert("region".to_string(), json!(region_mm));
            rec.insert("scale".to_string(), json!(scale));
            if let Some(num) = sanitize_view_number(view.get("number").and_then(Value::as_str)) {
                rec.insert("number".to_string(), json!(num));
            }
            if let Some(m) = ir_mark {
                rec.insert("mark".to_string(), json!(m));
            }
            (id, rec, false)
        };

        register_view_name(
            used_view_names,
            &id_str,
            old_name.as_deref(),
            &resolved_name,
        );
        object_mut(project, "elements").insert(id_str, Value::Object(rec));
        *written += 1;
        if is_upd {
            *updated += 1;
        }
        by_sync_key.insert(
            sync_key.to_string(),
            WrittenViewTarget {
                bimc_view_guid: guid.clone(),
                alt_bimc_view_guid: None,
                level_guid: parent_target.level_guid.clone(),
                is_explicit_planview: true,
                is_detail: true,
                ceiling: false,
                frame: parent_target.frame,
            },
        );
        if !sync_key.starts_with("bimcraft/") || revit_uid.is_some() {
            out_sidecar.upsert(
                sync_key.to_string(),
                "detail".to_string(),
                guid,
                revit_uid,
                None,
            );
        }
        touched_keys.insert(sync_key.to_string());
    }
    Ok(())
}
