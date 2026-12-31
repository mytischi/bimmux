//! BIMCraft `Viewport` (`category: "viewport"`) <-> IR v0.4 `DrawingItem::Viewport`.

use super::drafting_crop::compute_drafting_content_crop;
use super::{normalize_bimc_angle_deg, read_p2, DEFAULT_TITLE_TEXT};
use crate::drawings::identity::{
    normalize_guid_hex, resolve_export_identity, same_guid, DrawingSidecar,
};
use crate::drawings::views::{
    alloc_fresh_element_id, find_element_id_by_guid, materialize_primary_ceiling_planview,
    AppliedViews, ViewExportOutput, ViewFrameKind,
};
use crate::drawings::{angles_close_deg, pts2_close_mm, COORD_TOL_MM};
use crate::guids::GuidIndex;
use bimmux_ir::errors::CliError;
use serde_json::{json, Map, Value};
use std::collections::HashMap;

// ---------------------------------------------------------------------------
// Viewports (`Element::Viewport` <-> IR v0.4 `DrawingItem::Viewport`)
// ---------------------------------------------------------------------------

/// Export a BIMCraft `Viewport` (`category: "viewport"`) to IR v0.4 `DrawingItem::Viewport`.
/// Paper-mm `center_mm` is never shifted by `origin_shift`.
#[allow(clippy::too_many_arguments)]
pub fn extract_viewport(
    id_str: &str,
    el: &Value,
    view_export: &ViewExportOutput,
    sidecar: Option<&DrawingSidecar>,
    diagnostics: &mut Vec<Value>,
) -> Result<Option<Value>, CliError> {
    let raw_guid = el.get("guid").and_then(Value::as_str);
    let label = format!("viewport id={id_str}");
    let (sync_key, revit_uid) = resolve_export_identity("viewport", raw_guid, &label, sidecar)?;

    let sheet_guid = el.get("sheet").and_then(Value::as_str).unwrap_or("");
    let Some(sheet_target) = view_export
        .resolve_item_view(sheet_guid, false)
        .filter(|t| t.frame == ViewFrameKind::Sheet)
    else {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_SKIPPED",
            "message": format!("Skipped BIMCraft viewport (id={id_str}): sheet '{sheet_guid}' is not an exported sheet."),
            "metrics": { "bimcraft_id": id_str, "category": "viewport", "sheet": sheet_guid }
        }));
        return Ok(None);
    };

    let view_guid = el.get("view").and_then(Value::as_str).unwrap_or("");
    let Some(view_target) = view_export
        .resolve_item_view(view_guid, false)
        .filter(|t| t.frame != ViewFrameKind::Sheet)
    else {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_UNSUPPORTED",
            "message": format!("Skipped BIMCraft viewport (id={id_str}): target view '{view_guid}' is not an exported drawing view."),
            "metrics": { "bimcraft_id": id_str, "category": "viewport", "view": view_guid }
        }));
        return Ok(None);
    };

    let Some(center_mm) = read_p2(el.get("at")) else {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_SKIPPED",
            "message": format!("Skipped BIMCraft viewport (id={id_str}) with missing or non-finite 'at'."),
            "metrics": { "bimcraft_id": id_str, "category": "viewport" }
        }));
        return Ok(None);
    };

    let rotation_deg = el
        .get("angle")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .unwrap_or(0.0);
    let scale = el
        .get("scale")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0);
    let detail_number = el.get("detail_number").and_then(Value::as_u64);

    let title_visible = el
        .get("title_visible")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let title_offset = read_p2(el.get("title_offset")).unwrap_or([0.0, 0.0]);
    let title_text = el
        .get("title_text")
        .and_then(Value::as_str)
        .unwrap_or(DEFAULT_TITLE_TEXT);
    let has_custom_title = !title_visible
        || title_offset[0].abs() > 1e-6
        || title_offset[1].abs() > 1e-6
        || title_text != DEFAULT_TITLE_TEXT;

    let mut obj = Map::new();
    obj.insert("sync_key".to_string(), json!(sync_key));
    obj.insert("kind".to_string(), json!("viewport"));
    if let Some(uid) = revit_uid {
        obj.insert("revit".to_string(), json!({ "unique_id": uid }));
    }
    obj.insert("sheet_key".to_string(), json!(sheet_target.sync_key));
    obj.insert("view_key".to_string(), json!(view_target.sync_key));
    obj.insert("center_mm".to_string(), json!(center_mm));
    obj.insert("rotation_deg".to_string(), json!(rotation_deg));
    match scale {
        Some(s) => {
            obj.insert("scale".to_string(), json!(s));
        }
        None => {
            obj.insert("scale".to_string(), Value::Null);
        }
    }
    match detail_number {
        Some(n) => {
            obj.insert("detail_number".to_string(), json!(n));
        }
        None => {
            obj.insert("detail_number".to_string(), Value::Null);
        }
    }
    if has_custom_title {
        let mut to = Map::new();
        to.insert("visible".to_string(), json!(title_visible));
        to.insert("offset_mm".to_string(), json!(title_offset));
        to.insert("text".to_string(), json!(title_text));
        obj.insert("title".to_string(), Value::Object(to));
    } else {
        obj.insert("title".to_string(), Value::Null);
    }

    Ok(Some(Value::Object(obj)))
}

/// Tracking state for BIMCraft viewport invariants across a project write.
pub struct ViewportPlacementTracker {
    /// Normalized placed view GUID -> owning viewport element ID.
    pub placed_views: HashMap<String, String>,
    /// `(normalized_sheet_guid, detail_number)` -> owning viewport element ID.
    pub used_detail_numbers: HashMap<(String, u64), String>,
}

impl ViewportPlacementTracker {
    pub fn from_project(project: &Map<String, Value>) -> Self {
        let mut placed_views = HashMap::new();
        let mut used_detail_numbers = HashMap::new();
        if let Some(elems) = project.get("elements").and_then(Value::as_object) {
            for (id_s, el) in elems {
                if el.get("category").and_then(Value::as_str) != Some("viewport") {
                    continue;
                }
                if let Some(vg) = el
                    .get("view")
                    .and_then(Value::as_str)
                    .and_then(normalize_guid_hex)
                {
                    placed_views.entry(vg).or_insert_with(|| id_s.clone());
                }
                if let (Some(sg), Some(dn)) = (
                    el.get("sheet")
                        .and_then(Value::as_str)
                        .and_then(normalize_guid_hex),
                    el.get("detail_number").and_then(Value::as_u64),
                ) {
                    used_detail_numbers
                        .entry((sg, dn))
                        .or_insert_with(|| id_s.clone());
                }
            }
        }
        Self {
            placed_views,
            used_detail_numbers,
        }
    }
}

fn default_scale_for_bimc_view(project: &Map<String, Value>, view_guid: &str) -> f64 {
    let Some(id) = find_element_id_by_guid(project, view_guid) else {
        return 100.0;
    };
    let Some(el) = project.get("elements").and_then(|e| e.get(&id)) else {
        return 100.0;
    };
    if let Some(s) = el
        .get("scale")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && (1.0..=100_000.0).contains(v))
    {
        return s;
    }
    if let Some(s) = el
        .get("graphics")
        .and_then(|g| g.get("scale"))
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && (1.0..=100_000.0).contains(v))
    {
        return s;
    }
    100.0
}

fn bimc_element_category_by_guid<'a>(
    project: &'a Map<String, Value>,
    guid: &str,
) -> Option<&'a str> {
    let id = find_element_id_by_guid(project, guid)?;
    project
        .get("elements")
        .and_then(|e| e.get(&id))
        .and_then(|el| el.get("category"))
        .and_then(Value::as_str)
}

/// Element ID and BIMCraft JSON record produced by `apply_viewport`.
pub type ViewportRecord = (String, Map<String, Value>);

/// Create or surgically patch a BIMCraft `Viewport` (`category: "viewport"`) from an IR v0.4
/// `DrawingItem::Viewport`. Paper-mm `center_mm` is NEVER shifted or rotated.
#[allow(clippy::too_many_arguments)]
pub fn apply_viewport(
    item: &Map<String, Value>,
    applied_views: &mut AppliedViews,
    tracker: &mut ViewportPlacementTracker,
    guid: &str,
    existing_id: Option<&str>,
    existing_rec: Option<&Map<String, Value>>,
    base_guid_to_name: &HashMap<String, String>,
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    source_id: &str,
    guid_index: &GuidIndex,
    diagnostics: &mut Vec<Value>,
) -> Result<Option<ViewportRecord>, CliError> {
    let sync_key = item.get("sync_key").and_then(Value::as_str).unwrap_or("");
    let sheet_key = item.get("sheet_key").and_then(Value::as_str).unwrap_or("");
    let view_key = item.get("view_key").and_then(Value::as_str).unwrap_or("");

    let Some(sheet_target) = applied_views
        .by_sync_key
        .get(sheet_key)
        .filter(|t| t.frame == ViewFrameKind::Sheet)
        .cloned()
    else {
        let code = if applied_views.unsupported_view_keys.contains(sheet_key) {
            "BIMCRAFT_DRAWING_UNSUPPORTED"
        } else {
            "BIMCRAFT_DRAWING_SKIPPED"
        };
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": code,
            "message": format!("Skipped viewport '{sync_key}': sheet_key '{sheet_key}' did not resolve to a written sheet."),
            "metrics": { "sync_key": sync_key, "kind": "viewport", "sheet_key": sheet_key }
        }));
        return Ok(None);
    };

    if applied_views.unsupported_view_keys.contains(view_key) {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_UNSUPPORTED",
            "message": format!("Skipped viewport '{sync_key}': target view '{view_key}' is unsupported in BIMCraft."),
            "metrics": { "sync_key": sync_key, "kind": "viewport", "view_key": view_key }
        }));
        return Ok(None);
    }

    let Some(mut view_target) = applied_views
        .by_sync_key
        .get(view_key)
        .filter(|t| t.frame != ViewFrameKind::Sheet)
        .cloned()
    else {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_SKIPPED",
            "message": format!("Skipped viewport '{sync_key}': view_key '{view_key}' did not resolve to a written view."),
            "metrics": { "sync_key": sync_key, "kind": "viewport", "view_key": view_key }
        }));
        return Ok(None);
    };

    // BIMCraft `Viewport` has no `ceiling` flag, so placing a ceiling plan on a sheet requires
    // an explicit primary ceiling `PlanView` GUID distinct from the level GUID (floor plan).
    if view_target.ceiling && !view_target.is_explicit_planview {
        if let Some(updated_target) = materialize_primary_ceiling_planview(
            view_key,
            &view_target,
            project,
            next_id,
            source_id,
            guid_index,
        ) {
            applied_views
                .by_sync_key
                .insert(view_key.to_string(), updated_target.clone());
            view_target = updated_target;
        }
    }

    let Some(center_mm) = read_p2(item.get("center_mm")) else {
        return Err(CliError::validation(
            "INVALID_DRAWING",
            format!("Viewport '{sync_key}' is missing finite 'center_mm'."),
            "Provide [x_mm, y_mm] for viewport.center_mm.",
            None,
        ));
    };

    // Resolve target view GUID (preserving existing Level vs primary PlanView GUID on --base match)
    let want_view_guid = if let Some(base) = existing_rec {
        let cur_v = base.get("view").and_then(Value::as_str).unwrap_or("");
        if same_guid(cur_v, &view_target.bimc_view_guid)
            || (!view_target.ceiling
                && view_target
                    .alt_bimc_view_guid
                    .as_deref()
                    .is_some_and(|alt| same_guid(cur_v, alt)))
        {
            cur_v.to_string()
        } else {
            view_target.bimc_view_guid.clone()
        }
    } else {
        view_target.bimc_view_guid.clone()
    };

    let view_hex = normalize_guid_hex(&want_view_guid)
        .unwrap_or_else(|| want_view_guid.to_ascii_lowercase());
    let sheet_hex = normalize_guid_hex(&sheet_target.bimc_view_guid)
        .unwrap_or_else(|| sheet_target.bimc_view_guid.to_ascii_lowercase());

    // BIMCraft invariant: a view may be placed on at most one sheet across the whole project!
    // Check both the chosen GUID and any logical alias (e.g. Level GUID vs primary PlanView GUID).
    let mut candidate_view_hexes = vec![view_hex.clone()];
    let primary_hex = normalize_guid_hex(&view_target.bimc_view_guid)
        .unwrap_or_else(|| view_target.bimc_view_guid.to_ascii_lowercase());
    if primary_hex != view_hex {
        candidate_view_hexes.push(primary_hex);
    }
    if !view_target.ceiling {
        if let Some(alt) = view_target.alt_bimc_view_guid.as_deref() {
            let alt_hex = normalize_guid_hex(alt).unwrap_or_else(|| alt.to_ascii_lowercase());
            if !candidate_view_hexes.contains(&alt_hex) {
                candidate_view_hexes.push(alt_hex);
            }
        }
    }
    for check_hex in &candidate_view_hexes {
        if let Some(other_id) = tracker.placed_views.get(check_hex) {
            if existing_id.is_none_or(|sid| sid != other_id) {
                diagnostics.push(json!({
                    "filter": "bimmux-bimcraft",
                    "level": "warn",
                    "code": "BIMCRAFT_DRAWING_UNSUPPORTED",
                    "message": format!(
                        "Skipped viewport '{sync_key}': view '{view_key}' is already placed on a sheet (BIMCraft allows each view on at most one sheet)."
                    ),
                    "metrics": { "sync_key": sync_key, "kind": "viewport", "view_key": view_key }
                }));
                return Ok(None);
            }
        }
    }

    let raw_rot = item
        .get("rotation_deg")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let angle = normalize_bimc_angle_deg(raw_rot);
    let ir_scale = item
        .get("scale")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0)
        .map(|s| s.clamp(1.0, 100_000.0));

    // BIMCraft invariant: `detail_number` is ONLY valid as a positive integer (>= 1) on a `section`
    // viewport and unique per sheet (`Model::check()`). Validate both explicit IR values and any
    // retained `--base` value when IR omits `detail_number`.
    //
    // For non-section viewports (`elevation`, `detail`, `drafting`, `level`, `planview`) where IR
    // passes a positive `detail_number`:
    // - Preserve the detail number in the rendered viewport title via `title_text: "{n} {View Name}"`
    //   when no explicit title text was supplied (#61).
    // - Backfill the target view's own `number` field on views that carry one (`elevation`, `detail`,
    //   `drafting`) when unset and unique (never on `level` or `planview`).
    let target_cat = bimc_element_category_by_guid(project, &want_view_guid).map(str::to_string);
    let target_is_section = target_cat.as_deref() == Some("section");
    let target_supports_view_number =
        matches!(target_cat.as_deref(), Some("elevation" | "detail" | "drafting"));
    let target_supports_title_detail_number = target_supports_view_number
        || matches!(target_cat.as_deref(), Some("level" | "planview"));
    let mut non_section_detail_number: Option<u64> = None;

    // For drafting views without an explicit IR/native crop, synthesize a content crop that includes
    // the full rendered width & height of `text` notes so BIMCraft's viewport framing centers on the
    // true content bbox rather than `Note.at` + ±1000 mm padding (#59).
    if target_cat.as_deref() == Some("drafting")
        && !applied_views.explicit_crop_drafting_keys.contains(view_key)
    {
        let eff_scale =
            ir_scale.unwrap_or_else(|| default_scale_for_bimc_view(project, &want_view_guid));
        if let Some(crop) =
            compute_drafting_content_crop(project, &want_view_guid, eff_scale, base_guid_to_name)
        {
            if let Some(target_id) = find_element_id_by_guid(project, &want_view_guid) {
                if let Some(target_el) = project
                    .get_mut("elements")
                    .and_then(Value::as_object_mut)
                    .and_then(|elems| elems.get_mut(&target_id))
                    .and_then(Value::as_object_mut)
                {
                    target_el.insert("crop".to_string(), json!(crop));
                }
            }
        }
    }

    let mut validate_detail_number = |n: u64, from_ir: bool, diagnostics: &mut Vec<Value>| -> Option<u64> {
        if n == 0 || !target_is_section {
            let cat_label = target_cat.as_deref().unwrap_or("view");
            if from_ir && n > 0 && target_supports_title_detail_number {
                non_section_detail_number = Some(n);
            }
            let level = if from_ir && n > 0 && target_supports_view_number {
                "warn"
            } else {
                "info"
            };
            let msg = if target_supports_view_number && n > 0 {
                format!(
                    "Omitted viewport.detail_number={n} on {cat_label} viewport '{sync_key}': BIMCraft Model::check() permits Viewport.detail_number on section viewports only; populated {cat_label}.number and viewport title_text instead (note: BIMCraft callout/elevation marks do not render '{n}/<sheet>' inside bubbles)."
                )
            } else if target_supports_title_detail_number && from_ir && n > 0 {
                format!(
                    "Omitted viewport.detail_number={n} on {cat_label} viewport '{sync_key}': BIMCraft Model::check() permits Viewport.detail_number on section viewports only; populated viewport title_text instead."
                )
            } else {
                format!(
                    "Omitted detail_number={n} on viewport '{sync_key}': BIMCraft allows positive detail_number on section viewports only."
                )
            };
            diagnostics.push(json!({
                "filter": "bimmux-bimcraft",
                "level": level,
                "code": "DRAWING_TYPE_SIMPLIFIED",
                "message": msg,
                "metrics": {
                    "sync_key": sync_key,
                    "detail_number": n,
                    "target_category": cat_label,
                    "bimcraft_limitation": "viewport_detail_number_section_only"
                }
            }));
            None
        } else if tracker
            .used_detail_numbers
            .get(&(sheet_hex.clone(), n))
            .is_some_and(|owner| existing_id.is_none_or(|sid| sid != owner))
        {
            diagnostics.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": "DRAWING_TYPE_SIMPLIFIED",
                "message": format!(
                    "Omitted duplicate detail_number={n} on viewport '{sync_key}' (already used on sheet '{sheet_key}')."
                ),
                "metrics": { "sync_key": sync_key, "detail_number": n }
            }));
            None
        } else {
            Some(n)
        }
    };
    let validated_detail_number: Option<u64> = match item.get("detail_number") {
        None => existing_rec
            .and_then(|b| b.get("detail_number"))
            .and_then(Value::as_u64)
            .and_then(|n| validate_detail_number(n, false, diagnostics)),
        Some(Value::Null) => None,
        Some(v) => v
            .as_u64()
            .and_then(|n| validate_detail_number(n, true, diagnostics)),
    };

    // When IR supplied a positive `detail_number` on an `elevation`, `detail`, or `drafting`
    // viewport, backfill the target view's own `number` field if currently empty (respecting
    // BIMCraft elevation number uniqueness). Never write `number` on `level` or `planview`.
    if target_supports_view_number {
        if let Some(n) = non_section_detail_number {
            let num_str = n.to_string();
            if let Some(target_id) = find_element_id_by_guid(project, &want_view_guid) {
                let can_assign_number = if target_cat.as_deref() == Some("elevation") {
                    !project
                        .get("elements")
                        .and_then(Value::as_object)
                        .is_some_and(|elems| {
                            elems.iter().any(|(eid, el)| {
                                eid != &target_id
                                    && el.get("category").and_then(Value::as_str) == Some("elevation")
                                    && el.get("number").and_then(Value::as_str).map(str::trim)
                                        == Some(num_str.as_str())
                            })
                        })
                } else {
                    true
                };
                if can_assign_number {
                    if let Some(target_el) = project
                        .get_mut("elements")
                        .and_then(Value::as_object_mut)
                        .and_then(|elems| elems.get_mut(&target_id))
                        .and_then(Value::as_object_mut)
                    {
                        let cur_empty = target_el
                            .get("number")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .is_none_or(str::is_empty);
                        if cur_empty {
                            target_el.insert("number".to_string(), json!(num_str));
                        }
                    }
                }
            }
        }
    }

    let id_str = existing_id
        .map(str::to_string)
        .unwrap_or_else(|| alloc_fresh_element_id(project, next_id));

    let ir_has_explicit_title_text = item
        .get("title")
        .and_then(Value::as_object)
        .and_then(|to| to.get("text"))
        .and_then(Value::as_str)
        .map(str::trim)
        .is_some_and(|s| !s.is_empty());

    let mut rec = if let Some(base) = existing_rec {
        let mut rec = base.clone();

        // Release old tracker slots if sheet/view/detail_number changed
        if let Some(old_vg) = base
            .get("view")
            .and_then(Value::as_str)
            .and_then(normalize_guid_hex)
        {
            if old_vg != view_hex
                && tracker
                    .placed_views
                    .get(&old_vg)
                    .is_some_and(|o| o == &id_str)
            {
                tracker.placed_views.remove(&old_vg);
            }
        }
        if let (Some(old_sg), Some(old_dn)) = (
            base.get("sheet")
                .and_then(Value::as_str)
                .and_then(normalize_guid_hex),
            base.get("detail_number").and_then(Value::as_u64),
        ) {
            if (old_sg != sheet_hex || validated_detail_number != Some(old_dn))
                && tracker
                    .used_detail_numbers
                    .get(&(old_sg.clone(), old_dn))
                    .is_some_and(|o| o == &id_str)
            {
                tracker.used_detail_numbers.remove(&(old_sg, old_dn));
            }
        }

        if !same_guid(
            base.get("sheet").and_then(Value::as_str).unwrap_or(""),
            &sheet_target.bimc_view_guid,
        ) {
            rec.insert("sheet".to_string(), json!(sheet_target.bimc_view_guid));
        }
        if !same_guid(
            base.get("view").and_then(Value::as_str).unwrap_or(""),
            &want_view_guid,
        ) {
            rec.insert("view".to_string(), json!(want_view_guid));
        }
        if !read_p2(base.get("at"))
            .is_some_and(|p| pts2_close_mm(p, center_mm, COORD_TOL_MM))
        {
            rec.insert("at".to_string(), json!(center_mm));
        }
        if let Some(s) = ir_scale {
            let cur_s = base.get("scale").and_then(Value::as_f64);
            if cur_s.is_none_or(|c| (c - s).abs() > 1e-6) {
                rec.insert("scale".to_string(), json!(s));
            }
        }
        if item.contains_key("rotation_deg") {
            let cur_a = base.get("angle").and_then(Value::as_f64).unwrap_or(0.0);
            if !angles_close_deg(cur_a, angle) {
                if angle.abs() <= 1e-9 {
                    rec.remove("angle");
                } else {
                    rec.insert("angle".to_string(), json!(angle));
                }
            }
        }
        match validated_detail_number {
            Some(n) => {
                if base.get("detail_number").and_then(Value::as_u64) != Some(n) {
                    rec.insert("detail_number".to_string(), json!(n));
                }
            }
            None => {
                rec.remove("detail_number");
            }
        }
        patch_viewport_title(&mut rec, base, item.get("title"));
        rec
    } else {
        let scale = ir_scale.unwrap_or_else(|| default_scale_for_bimc_view(project, &want_view_guid));
        let mut rec = Map::new();
        rec.insert("guid".to_string(), json!(guid));
        rec.insert("category".to_string(), json!("viewport"));
        rec.insert("sheet".to_string(), json!(sheet_target.bimc_view_guid));
        rec.insert("view".to_string(), json!(want_view_guid));
        rec.insert("at".to_string(), json!(center_mm));
        rec.insert("scale".to_string(), json!(scale));
        if angle.abs() > 1e-9 {
            rec.insert("angle".to_string(), json!(angle));
        }
        if let Some(n) = validated_detail_number {
            rec.insert("detail_number".to_string(), json!(n));
        }
        apply_new_viewport_title(&mut rec, item.get("title"));
        rec
    };

    // Preserve the detail number in the rendered viewport title on non-section viewports
    // (`level`, `planview`, `elevation`, `detail`, `drafting`) — matching BIMCraft's section
    // viewport convention `{n} {View Name}` — when no explicit custom title text was supplied
    // by IR or already set on `--base` (#61).
    if let Some(n) = non_section_detail_number {
        let base_has_custom_title = existing_rec
            .and_then(|b| b.get("title_text"))
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty() && s != DEFAULT_TITLE_TEXT);
        if !ir_has_explicit_title_text && !base_has_custom_title {
            rec.insert("title_text".to_string(), json!(format!("{n} {{View Name}}")));
        }
    }

    tracker.placed_views.insert(view_hex, id_str.clone());
    if let Some(n) = rec.get("detail_number").and_then(Value::as_u64) {
        tracker
            .used_detail_numbers
            .insert((sheet_hex, n), id_str.clone());
    }

    Ok(Some((id_str, rec)))
}

fn patch_viewport_title(
    rec: &mut Map<String, Value>,
    base: &Map<String, Value>,
    title_val: Option<&Value>,
) {
    match title_val {
        None => {}
        Some(Value::Null) => {
            rec.remove("title_visible");
            rec.remove("title_offset");
            rec.remove("title_text");
        }
        Some(Value::Object(to)) => {
            if let Some(vis) = to.get("visible").and_then(Value::as_bool) {
                let cur = base
                    .get("title_visible")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                if cur != vis {
                    if vis {
                        rec.remove("title_visible");
                    } else {
                        rec.insert("title_visible".to_string(), json!(false));
                    }
                }
            }
            if let Some(off) = read_p2(to.get("offset_mm")) {
                let cur = read_p2(base.get("title_offset")).unwrap_or([0.0, 0.0]);
                if !pts2_close_mm(cur, off, COORD_TOL_MM) {
                    if pts2_close_mm(off, [0.0, 0.0], 1e-6) {
                        rec.remove("title_offset");
                    } else {
                        rec.insert("title_offset".to_string(), json!(off));
                    }
                }
            }
            if let Some(txt) = to.get("text").and_then(Value::as_str) {
                let clean: String = txt.chars().filter(|c| !c.is_control()).collect();
                let cur = base
                    .get("title_text")
                    .and_then(Value::as_str)
                    .unwrap_or(DEFAULT_TITLE_TEXT);
                if cur != clean {
                    if clean.is_empty() || clean == DEFAULT_TITLE_TEXT {
                        rec.remove("title_text");
                    } else {
                        rec.insert("title_text".to_string(), json!(clean));
                    }
                }
            }
        }
        _ => {}
    }
}

fn apply_new_viewport_title(rec: &mut Map<String, Value>, title_val: Option<&Value>) {
    let Some(to) = title_val.and_then(Value::as_object) else {
        return;
    };
    if to.get("visible").and_then(Value::as_bool) == Some(false) {
        rec.insert("title_visible".to_string(), json!(false));
    }
    if let Some(off) = read_p2(to.get("offset_mm")) {
        if !pts2_close_mm(off, [0.0, 0.0], 1e-6) {
            rec.insert("title_offset".to_string(), json!(off));
        }
    }
    if let Some(txt) = to.get("text").and_then(Value::as_str) {
        let clean: String = txt.chars().filter(|c| !c.is_control()).collect();
        if !clean.is_empty() && clean != DEFAULT_TITLE_TEXT {
            rec.insert("title_text".to_string(), json!(clean));
        }
    }
}
