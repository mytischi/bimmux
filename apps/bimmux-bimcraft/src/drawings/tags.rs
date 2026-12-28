//! BIMCraft `Tag` (`category: "tag"`) <-> IR v0.4 `DrawingItem::Tag` conversion
//! and surgical `--base` patching (ARC-215a).

use crate::drawings::identity::{resolve_export_identity, same_guid, DrawingSidecar};
use crate::drawings::refs::{
    anchor_in_project, host_level_in_project, read_p2, shift_p2, ExportRefIndex, WriteTargetIndex,
};
use crate::drawings::types::resolve_lib_name;
use crate::drawings::views::{ViewFrameKind, WrittenViewTarget};
use crate::drawings::{pts2_close_mm, CoordXform, COORD_TOL_MM};
use bimmux_ir::errors::CliError;
use serde_json::{json, Map, Value};

fn default_tag_field_for_category(cat: &str) -> &'static str {
    match cat {
        "door" | "window" | "rebar" => "Mark",
        "room" => "Name",
        _ => "Type",
    }
}

fn compute_measured_tag_text(
    host_el: &Value,
    explicit_label: Option<&str>,
    refs: &ExportRefIndex<'_>,
) -> Option<String> {
    let cat = host_el
        .get("category")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    let field = explicit_label
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default_tag_field_for_category(&cat));

    let direct = match field.to_ascii_lowercase().as_str() {
        "mark" => host_el
            .get("mark")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        "name" => host_el
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        "number" => host_el
            .get("number")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        "type" => host_el
            .get("type")
            .and_then(Value::as_str)
            .map(|raw| resolve_lib_name(raw, refs.guid_to_name()).trim())
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        _ => None,
    };
    if direct.is_some() {
        return direct;
    }

    // Fallback: check custom `params` map on the host element
    if let Some(params) = host_el.get("params").and_then(Value::as_object) {
        for (pk, pv) in params {
            let pname = resolve_lib_name(pk, refs.guid_to_name());
            if pname.eq_ignore_ascii_case(field) {
                if let Some(s) = pv.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    return Some(s.to_string());
                }
                if let Some(n) = pv.as_f64().filter(|v| v.is_finite()) {
                    return Some(n.to_string());
                }
                if let Some(b) = pv.as_bool() {
                    return Some(b.to_string());
                }
            }
        }
    }
    None
}

/// Export a BIMCraft `Tag` record (`category: "tag"`) to IR v0.4 `DrawingItem::Tag`.
/// Returns `Ok(None)` when skipped with a diagnostic (caller marks `drawings.complete = false`).
#[allow(clippy::too_many_arguments)]
pub fn extract_tag(
    id_str: &str,
    el: &Value,
    view_key: &str,
    frame: ViewFrameKind,
    origin_shift: [f64; 3],
    refs: &ExportRefIndex<'_>,
    sidecar: Option<&DrawingSidecar>,
    diagnostics: &mut Vec<Value>,
) -> Result<Option<Value>, CliError> {
    if frame != ViewFrameKind::Plan {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_UNSUPPORTED",
            "message": format!("Skipped BIMCraft tag (id={id_str}): tags are only supported in plan views."),
            "metrics": { "bimcraft_id": id_str, "category": "tag" }
        }));
        return Ok(None);
    }

    let raw_guid = el.get("guid").and_then(Value::as_str);
    let label_ctx = format!("tag id={id_str}");
    let (sync_key, revit_uid) = resolve_export_identity("tag", raw_guid, &label_ctx, sidecar)?;

    let host_guid = el
        .get("host")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let Some(target_key) = refs.resolve_target_key(host_guid) else {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_SKIPPED",
            "message": format!("Skipped BIMCraft tag (id={id_str}): host element '{host_guid}' was not exported to IR."),
            "metrics": { "bimcraft_id": id_str, "category": "tag", "host": host_guid }
        }));
        return Ok(None);
    };

    let Some(host_center_mm) = refs.host_anchor_plan(host_guid) else {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_SKIPPED",
            "message": format!("Skipped BIMCraft tag (id={id_str}): could not compute plan anchor for host '{host_guid}'."),
            "metrics": { "bimcraft_id": id_str, "category": "tag", "host": host_guid }
        }));
        return Ok(None);
    };

    let Some(offset_mm) = read_p2(el.get("offset")) else {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_SKIPPED",
            "message": format!("Skipped BIMCraft tag (id={id_str}) with missing or non-finite 'offset'."),
            "metrics": { "bimcraft_id": id_str, "category": "tag" }
        }));
        return Ok(None);
    };

    let raw_at = [
        host_center_mm[0] + offset_mm[0],
        host_center_mm[1] + offset_mm[1],
    ];
    let at = shift_p2(raw_at, frame, origin_shift);
    let host_center = shift_p2(host_center_mm, frame, origin_shift);

    let leader = el.get("leader").and_then(Value::as_bool).unwrap_or(false);
    let field = el
        .get("label")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let measured_text = refs
        .element_by_guid(host_guid)
        .and_then(|host_el| compute_measured_tag_text(host_el, field, refs));

    let mut obj = Map::new();
    obj.insert("sync_key".to_string(), json!(sync_key));
    obj.insert("kind".to_string(), json!("tag"));
    if let Some(uid) = revit_uid {
        obj.insert("revit".to_string(), json!({ "unique_id": uid }));
    }
    obj.insert("view_key".to_string(), json!(view_key));
    obj.insert("target_key".to_string(), json!(target_key));
    obj.insert("at".to_string(), json!(at));
    obj.insert("host_center".to_string(), json!(host_center));
    obj.insert("leader".to_string(), json!(leader));
    match field {
        Some(f) => {
            obj.insert("field".to_string(), json!(f));
        }
        None => {
            obj.insert("field".to_string(), Value::Null);
        }
    }
    obj.insert("tag_type".to_string(), Value::Null);
    match measured_text {
        Some(mt) => {
            obj.insert("measured_text".to_string(), json!(mt));
        }
        None => {
            obj.insert("measured_text".to_string(), Value::Null);
        }
    }

    Ok(Some(Value::Object(obj)))
}

/// Result of applying an IR v0.4 `DrawingItem::Tag` to a BIMCraft project.
pub enum TagApplyOutcome {
    Written(Map<String, Value>),
    /// Intentionally suppressed because BIMCraft's native `Element::Room` already renders
    /// Name/Number/Area automatically on floor plans (does not poison `had_any_failure`).
    SuppressedRedundant,
    /// Skipped due to missing host or unsupported view (marks `had_any_failure = true`).
    Skipped,
}

fn host_category_in_project<'a>(project: &'a Map<String, Value>, host_guid: &str) -> Option<&'a str> {
    let elems = project.get("elements").and_then(Value::as_object)?;
    for el in elems.values() {
        let Some(g) = el.get("guid").and_then(Value::as_str) else {
            continue;
        };
        if same_guid(g, host_guid) {
            return el.get("category").and_then(Value::as_str);
        }
    }
    None
}

fn is_redundant_room_tag_field(field: Option<&str>) -> bool {
    match field.map(str::trim).filter(|s| !s.is_empty()) {
        None => true,
        Some(f) => matches!(
            f.to_ascii_lowercase().as_str(),
            "name" | "number" | "area"
        ),
    }
}

/// Create or surgically patch a BIMCraft `Tag` (`category: "tag"`) from an IR v0.4 `DrawingItem::Tag`.
#[allow(clippy::too_many_arguments)]
pub fn apply_tag(
    item: &Map<String, Value>,
    target_view: &WrittenViewTarget,
    guid: &str,
    existing_rec: Option<&Map<String, Value>>,
    write_targets: &WriteTargetIndex,
    project: &Map<String, Value>,
    xform: &CoordXform,
    unit_scale: f64,
    diagnostics: &mut Vec<Value>,
) -> Result<TagApplyOutcome, CliError> {
    let sync_key = item.get("sync_key").and_then(Value::as_str).unwrap_or("");

    if target_view.frame != ViewFrameKind::Plan {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_UNSUPPORTED",
            "message": format!("Skipped tag '{sync_key}': BIMCraft tags are only supported in plan views."),
            "metrics": { "sync_key": sync_key, "kind": "tag" }
        }));
        return Ok(TagApplyOutcome::Skipped);
    }

    let target_key = item
        .get("target_key")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let Some(host_guid) = write_targets.resolve_guid(target_key) else {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_SKIPPED",
            "message": format!("Skipped tag '{sync_key}': target_key '{target_key}' did not resolve to a BIMCraft element."),
            "metrics": { "sync_key": sync_key, "kind": "tag", "target_key": target_key }
        }));
        return Ok(TagApplyOutcome::Skipped);
    };

    let Some(ir_at_raw) = read_p2(item.get("at")) else {
        return Err(CliError::validation(
            "INVALID_DRAWING",
            format!("Tag '{sync_key}' is missing finite 'at' coordinates."),
            "Provide [x, y] for tag.at.",
            None,
        ));
    };
    let at_mm = xform.untransform_view_p2(
        [ir_at_raw[0] * unit_scale, ir_at_raw[1] * unit_scale],
        target_view.frame,
    );

    let host_center_mm = anchor_in_project(project, host_guid).or_else(|| {
        read_p2(item.get("host_center")).map(|hc| {
            xform.untransform_view_p2([hc[0] * unit_scale, hc[1] * unit_scale], target_view.frame)
        })
    });
    let Some(hc_mm) = host_center_mm else {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_SKIPPED",
            "message": format!("Skipped tag '{sync_key}': could not determine host anchor for '{target_key}'."),
            "metrics": { "sync_key": sync_key, "kind": "tag", "target_key": target_key }
        }));
        return Ok(TagApplyOutcome::Skipped);
    };
    let offset_mm = [at_mm[0] - hc_mm[0], at_mm[1] - hc_mm[1]];
    let ir_leader = item
        .get("leader")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    // BIMCraft `Element::Room` unconditionally renders a 3-line Name/Number/Area label at
    // `room.point` on every floor plan (`!up`) with no flag on `model::Room` to hide it.
    // Suppress new non-leader standard room tags (Name/Number/Area/default) on floor plans
    // so Revit-pulled RoomTags do not render duplicate room names over BIMCraft's built-in label.
    // Existing `--base` room tags, leader callout room tags, ceiling plan tags, and custom-field
    // room tags are preserved.
    let ir_field = item.get("field").and_then(Value::as_str);
    if existing_rec.is_none()
        && !target_view.ceiling
        && !ir_leader
        && host_category_in_project(project, host_guid) == Some("room")
        && is_redundant_room_tag_field(ir_field)
    {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "info",
            "code": "BIMCRAFT_ROOM_TAG_REDUNDANT",
            "message": format!(
                "Suppressed redundant room tag '{sync_key}' on room '{target_key}': BIMCraft renders every Room's Name/Number/Area automatically on floor plans with no toggle to disable it."
            ),
            "metrics": {
                "sync_key": sync_key,
                "kind": "tag",
                "target_key": target_key,
                "field": ir_field.unwrap_or("Name")
            }
        }));
        return Ok(TagApplyOutcome::SuppressedRedundant);
    }

    let host_lvl = host_level_in_project(project, host_guid);
    let host_matches_implicit_level = !target_view.is_explicit_planview
        && host_lvl
            .as_deref()
            .is_some_and(|hl| same_guid(hl, &target_view.bimc_view_guid));
    let needs_explicit_view = !host_matches_implicit_level;

    if let Some(base) = existing_rec {
        let mut rec = base.clone();

        let cur_host = base.get("host").and_then(Value::as_str).unwrap_or("");
        if !same_guid(cur_host, host_guid) {
            rec.insert("host".to_string(), json!(host_guid));
        }

        let cur_view = base.get("view").and_then(Value::as_str);
        let cur_ceiling = base.get("ceiling").and_then(Value::as_bool).unwrap_or(false);
        let view_matches = match cur_view {
            Some(cv) => target_view.matches_bimc_view(cv, cur_ceiling),
            None => {
                cur_ceiling == target_view.ceiling
                    && host_lvl
                        .as_deref()
                        .is_some_and(|hl| target_view.matches_bimc_view(hl, cur_ceiling))
            }
        };
        if !view_matches {
            if needs_explicit_view {
                rec.insert("view".to_string(), json!(target_view.bimc_view_guid));
            } else {
                rec.remove("view");
            }
            if target_view.ceiling {
                rec.insert("ceiling".to_string(), json!(true));
            } else {
                rec.remove("ceiling");
            }
        }

        let cur_offset = read_p2(base.get("offset"));
        if !cur_offset.is_some_and(|p| pts2_close_mm(p, offset_mm, COORD_TOL_MM)) {
            rec.insert("offset".to_string(), json!(offset_mm));
        }

        if item.contains_key("leader") {
            let cur_leader = base.get("leader").and_then(Value::as_bool).unwrap_or(false);
            if cur_leader != ir_leader {
                rec.insert("leader".to_string(), json!(ir_leader));
            }
        }

        match item.get("field") {
            None => {}
            Some(Value::Null) => {
                rec.remove("label");
            }
            Some(v) => {
                if let Some(f) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    if base.get("label").and_then(Value::as_str) != Some(f) {
                        rec.insert("label".to_string(), json!(f));
                    }
                } else {
                    rec.remove("label");
                }
            }
        }

        return Ok(TagApplyOutcome::Written(rec));
    }

    // Create new BIMCraft Tag
    let mut rec = Map::new();
    rec.insert("guid".to_string(), json!(guid));
    rec.insert("category".to_string(), json!("tag"));
    rec.insert("host".to_string(), json!(host_guid));
    if needs_explicit_view {
        rec.insert("view".to_string(), json!(target_view.bimc_view_guid));
    }
    if target_view.ceiling {
        rec.insert("ceiling".to_string(), json!(true));
    }
    rec.insert("offset".to_string(), json!(offset_mm));
    rec.insert("leader".to_string(), json!(ir_leader));
    if let Some(f) = item
        .get("field")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        rec.insert("label".to_string(), json!(f));
    }
    Ok(TagApplyOutcome::Written(rec))
}
