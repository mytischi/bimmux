//! Apply IR v0.4 `drawings.views[]` to a BIMCraft project (primary/non-primary plans,
//! pass orchestration, and sheet delegation).

use super::apply_non_plan::{
    apply_detail_views, apply_drafting_view, apply_section_or_elevation,
};
use super::{
    alloc_fresh_element_id, collect_existing_names, collect_existing_section_and_elevation_numbers,
    crop2_approx_eq, emit_view_renamed_diagnostic, find_element_id_by_guid,
    find_primary_planview_id, patch_graphics_scale, read_crop2, read_crop_visible,
    read_graphics_scale, register_view_name, resolve_drawing_slot, resolve_level_guid_for_view,
    resolve_unique_view_name, untransform_plan_crop, AppliedViews, ViewFrameKind, ViewNameKind,
    WrittenViewTarget,
};
use crate::drawings::identity::{normalize_guid_hex, same_guid, DrawingSidecar};
use crate::drawings::sheets::{apply_sheet, collect_existing_sheet_numbers};
use crate::drawings::{CoordXform, COORD_TOL_MM};
use crate::guids::GuidIndex;
use crate::json_mut::object_mut;
use bimmux_ir::errors::CliError;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};

/// Apply IR v0.4 `drawings.views[]` to `project`, returning the view lookup table for items.
#[allow(clippy::too_many_arguments)]
pub fn apply_views(
    ir_views: &[Value],
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    level_guid_by_name: &HashMap<String, (String, f64)>,
    level_guid_by_sync_key: &HashMap<String, String>,
    base_guid_to_name: &HashMap<String, String>,
    source_id: &str,
    base_sidecar: Option<&DrawingSidecar>,
    out_sidecar: &mut DrawingSidecar,
    guid_index: &GuidIndex,
    xform: &CoordXform,
    unit_scale: f64,
    diagnostics: &mut Vec<Value>,
) -> Result<AppliedViews, CliError> {
    let mut by_sync_key: HashMap<String, WrittenViewTarget> = HashMap::new();
    let mut unsupported_view_keys: HashSet<String> = HashSet::new();
    let mut explicit_crop_drafting_keys: HashSet<String> = HashSet::new();
    let mut written = 0usize;
    let mut updated = 0usize;
    let mut touched_keys: HashSet<String> = HashSet::new();
    let mut had_failure = false;

    let (level_names, mut used_view_names) = collect_existing_names(project);
    let (mut used_section_numbers, mut used_elevation_numbers) =
        collect_existing_section_and_elevation_numbers(project);
    let mut claimed_primary_plans: HashSet<(String, bool)> = HashSet::new();
    let mut demoted_primary_indices: HashSet<usize> = HashSet::new();

    // Pass 1: primary plans and sections (so dependent PlanViews can resolve parent_view_key)
    for (idx, raw) in ir_views.iter().enumerate() {
        let Some(view) = raw.as_object() else {
            continue;
        };
        let kind = view.get("kind").and_then(Value::as_str).unwrap_or("");
        let sync_key = view.get("sync_key").and_then(Value::as_str).unwrap_or("");
        let revit_uid = view
            .get("revit")
            .and_then(|r| r.get("unique_id"))
            .and_then(Value::as_str);

        match kind {
            "floor_plan" | "ceiling_plan" => {
                let is_primary = view.get("primary").and_then(Value::as_bool).unwrap_or(false);
                if !is_primary {
                    continue;
                }
                let ceiling = kind == "ceiling_plan";
                let Some(lvl_guid) = resolve_level_guid_for_view(
                    project,
                    level_guid_by_name,
                    level_guid_by_sync_key,
                    view,
                    sync_key,
                ) else {
                    had_failure = true;
                    diagnostics.push(json!({
                        "filter": "bimmux-bimcraft",
                        "level": "warn",
                        "code": "BIMCRAFT_DRAWING_SKIPPED",
                        "message": format!("Skipped primary plan view '{sync_key}': referenced level not found."),
                        "metrics": { "sync_key": sync_key, "kind": kind }
                    }));
                    continue;
                };

                let lvl_id = find_element_id_by_guid(project, &lvl_guid);
                let lvl_rec = lvl_id
                    .as_deref()
                    .and_then(|id| project.get("elements").and_then(|e| e.get(id)))
                    .cloned();
                let lvl_name = lvl_rec
                    .as_ref()
                    .and_then(|l| l.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("Level 1")
                    .to_string();

                // Guard BIMCraft invariant: at most one primary PlanView per (level, ceiling).
                let lvl_hex = normalize_guid_hex(&lvl_guid)
                    .unwrap_or_else(|| lvl_guid.to_ascii_lowercase());
                if !claimed_primary_plans.insert((lvl_hex, ceiling)) {
                    if ceiling {
                        had_failure = true;
                        diagnostics.push(json!({
                            "filter": "bimmux-bimcraft",
                            "level": "warn",
                            "code": "BIMCRAFT_DRAWING_UNSUPPORTED",
                            "message": format!(
                                "Skipped duplicate primary ceiling plan '{sync_key}' on level '{lvl_name}': BIMCraft allows only one primary ceiling plan per level and forbids non-primary ceiling plans."
                            ),
                            "metrics": { "sync_key": sync_key, "kind": kind, "level": lvl_name }
                        }));
                    } else {
                        demoted_primary_indices.insert(idx);
                        diagnostics.push(json!({
                            "filter": "bimmux-bimcraft",
                            "level": "warn",
                            "code": "BIMCRAFT_DRAWING_VIEW_DEMOTED",
                            "message": format!(
                                "Demoted duplicate primary floor plan '{sync_key}' on level '{lvl_name}' to a non-primary PlanView: BIMCraft allows only one primary floor plan per level."
                            ),
                            "metrics": { "sync_key": sync_key, "kind": kind, "level": lvl_name }
                        }));
                    }
                    continue;
                }

                let ir_name = view
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(&lvl_name);
                let ir_crop = read_crop2(view.get("crop"))
                    .map(|c| untransform_plan_crop(c, xform, unit_scale));
                let ir_crop_vis = view.get("crop_visible").and_then(Value::as_bool);
                let ir_scale = view.get("scale").and_then(Value::as_f64);
                let name_kind = if ceiling {
                    ViewNameKind::PrimaryCeiling
                } else {
                    ViewNameKind::PrimaryFloor
                };

                // Check for existing explicit primary PlanView
                if let Some((pv_id, pv_guid)) = find_primary_planview_id(project, &lvl_guid, ceiling) {
                    if let Some(existing) = project
                        .get("elements")
                        .and_then(|e| e.get(&pv_id))
                        .and_then(Value::as_object)
                        .cloned()
                    {
                        let mut rec = existing.clone();
                        let old_name = existing.get("name").and_then(Value::as_str);
                        let (resolved_name, was_renamed) = resolve_unique_view_name(
                            ir_name,
                            name_kind,
                            Some(lvl_name.as_str()),
                            Some(pv_id.as_str()),
                            &level_names,
                            &used_view_names,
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
                        if old_name != Some(resolved_name.as_str()) {
                            rec.insert("name".to_string(), json!(resolved_name));
                        }
                        // BIMCraft invariant: a primary PlanView always hangs from its own level.
                        if !same_guid(
                            existing.get("parent").and_then(Value::as_str).unwrap_or(""),
                            &lvl_guid,
                        ) {
                            rec.insert("parent".to_string(), json!(lvl_guid));
                        }
                        match view.get("crop") {
                            None => {}
                            Some(Value::Null) => {
                                rec.remove("crop");
                            }
                            Some(_) => {
                                if let Some(nc) = ir_crop {
                                    let cur = read_crop2(existing.get("crop"));
                                    if !cur.is_some_and(|c| crop2_approx_eq(c, nc, COORD_TOL_MM)) {
                                        rec.insert("crop".to_string(), json!(nc));
                                    }
                                }
                            }
                        }
                        if let Some(cv) = ir_crop_vis {
                            if read_crop_visible(&Value::Object(existing.clone())) != cv {
                                if cv {
                                    rec.remove("crop_visible");
                                } else {
                                    rec.insert("crop_visible".to_string(), json!(false));
                                }
                            }
                        }
                        patch_graphics_scale(&mut rec, view.get("scale"));
                        register_view_name(&mut used_view_names, &pv_id, old_name, &resolved_name);
                        object_mut(project, "elements").insert(pv_id, Value::Object(rec));
                        updated += 1;
                        written += 1;
                    }
                    by_sync_key.insert(
                        sync_key.to_string(),
                        WrittenViewTarget {
                            bimc_view_guid: pv_guid.clone(),
                            alt_bimc_view_guid: Some(lvl_guid.clone()),
                            level_guid: Some(lvl_guid.clone()),
                            is_explicit_planview: true,
                            is_detail: false,
                            ceiling,
                            frame: ViewFrameKind::Plan,
                        },
                    );
                    if !sync_key.starts_with("bimcraft/") || revit_uid.is_some() {
                        out_sidecar.upsert(
                            sync_key.to_string(),
                            kind.to_string(),
                            lvl_guid,
                            revit_uid,
                            None,
                        );
                    }
                    touched_keys.insert(sync_key.to_string());
                    continue;
                }

                // No explicit primary PlanView exists in base: check if Level defaults already match
                let lvl_crop = lvl_rec.as_ref().and_then(|l| read_crop2(l.get("crop")));
                let lvl_crop_vis = lvl_rec.as_ref().map(read_crop_visible).unwrap_or(true);
                let lvl_scale = lvl_rec.as_ref().and_then(read_graphics_scale);

                let name_differs = ir_name != lvl_name;
                let crop_differs = match (ir_crop, if ceiling { None } else { lvl_crop }) {
                    (None, None) => false,
                    (Some(a), Some(b)) => !crop2_approx_eq(a, b, COORD_TOL_MM),
                    _ => view.contains_key("crop"),
                };
                let vis_differs = ir_crop_vis.is_some_and(|cv| cv != if ceiling { true } else { lvl_crop_vis });
                let scale_differs = match (ir_scale, if ceiling { None } else { lvl_scale }) {
                    (None, None) => false,
                    (Some(a), Some(b)) => (a - b).abs() > 1e-6,
                    _ => view.get("scale").is_some_and(|v| !v.is_null()),
                };

                if !ceiling && !name_differs && (crop_differs || vis_differs || scale_differs) {
                    // Patch Level's own plan crop / scale / crop_visible directly (BIMCraft native)
                    if let Some(ref lid) = lvl_id {
                        if let Some(mut lrec) = project
                            .get("elements")
                            .and_then(|e| e.get(lid))
                            .and_then(Value::as_object)
                            .cloned()
                        {
                            if crop_differs {
                                match ir_crop {
                                    Some(nc) => {
                                        lrec.insert("crop".to_string(), json!(nc));
                                    }
                                    None => {
                                        lrec.remove("crop");
                                    }
                                }
                            }
                            if let Some(cv) = ir_crop_vis {
                                if cv {
                                    lrec.remove("crop_visible");
                                } else {
                                    lrec.insert("crop_visible".to_string(), json!(false));
                                }
                            }
                            patch_graphics_scale(&mut lrec, view.get("scale"));
                            object_mut(project, "elements").insert(lid.clone(), Value::Object(lrec));
                        }
                    }
                    by_sync_key.insert(
                        sync_key.to_string(),
                        WrittenViewTarget {
                            bimc_view_guid: lvl_guid.clone(),
                            alt_bimc_view_guid: None,
                            level_guid: Some(lvl_guid.clone()),
                            is_explicit_planview: false,
                            is_detail: false,
                            ceiling: false,
                            frame: ViewFrameKind::Plan,
                        },
                    );
                } else if name_differs || (ceiling && (crop_differs || vis_differs || scale_differs)) {
                    // Create explicit primary PlanView
                    let pv_guid = guid_index.claim_generated(
                        "planview",
                        &format!("{source_id}:{sync_key}:primary"),
                    );
                    let pv_id = alloc_fresh_element_id(project, next_id);
                    let (resolved_name, was_renamed) = resolve_unique_view_name(
                        ir_name,
                        name_kind,
                        Some(lvl_name.as_str()),
                        None,
                        &level_names,
                        &used_view_names,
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
                    let mut rec = Map::new();
                    rec.insert("guid".to_string(), json!(pv_guid));
                    rec.insert("category".to_string(), json!("planview"));
                    rec.insert("level".to_string(), json!(lvl_guid));
                    // BIMCraft invariant: a primary PlanView always hangs from its own level.
                    rec.insert("parent".to_string(), json!(lvl_guid));
                    rec.insert("name".to_string(), json!(resolved_name));
                    rec.insert("primary".to_string(), json!(true));
                    if ceiling {
                        rec.insert("ceiling".to_string(), json!(true));
                    }
                    if let Some(nc) = ir_crop {
                        rec.insert("crop".to_string(), json!(nc));
                    }
                    if ir_crop_vis == Some(false) {
                        rec.insert("crop_visible".to_string(), json!(false));
                    }
                    patch_graphics_scale(&mut rec, view.get("scale"));
                    register_view_name(&mut used_view_names, &pv_id, None, &resolved_name);
                    object_mut(project, "elements").insert(pv_id, Value::Object(rec));
                    written += 1;
                    by_sync_key.insert(
                        sync_key.to_string(),
                        WrittenViewTarget {
                            bimc_view_guid: pv_guid,
                            alt_bimc_view_guid: Some(lvl_guid.clone()),
                            level_guid: Some(lvl_guid.clone()),
                            is_explicit_planview: true,
                            is_detail: false,
                            ceiling,
                            frame: ViewFrameKind::Plan,
                        },
                    );
                } else {
                    // Matches implicit level plan: no PlanView record needed
                    by_sync_key.insert(
                        sync_key.to_string(),
                        WrittenViewTarget {
                            bimc_view_guid: lvl_guid.clone(),
                            alt_bimc_view_guid: None,
                            level_guid: Some(lvl_guid.clone()),
                            is_explicit_planview: false,
                            is_detail: false,
                            ceiling,
                            frame: ViewFrameKind::Plan,
                        },
                    );
                }

                if !sync_key.starts_with("bimcraft/") || revit_uid.is_some() {
                    out_sidecar.upsert(
                        sync_key.to_string(),
                        kind.to_string(),
                        lvl_guid,
                        revit_uid,
                        None,
                    );
                }
                touched_keys.insert(sync_key.to_string());
            }
            "section" | "elevation" => {
                apply_section_or_elevation(
                    view,
                    kind,
                    sync_key,
                    revit_uid,
                    project,
                    next_id,
                    source_id,
                    base_sidecar,
                    out_sidecar,
                    guid_index,
                    xform,
                    unit_scale,
                    &level_names,
                    &mut used_view_names,
                    &mut used_section_numbers,
                    &mut used_elevation_numbers,
                    &mut by_sync_key,
                    &mut touched_keys,
                    &mut written,
                    &mut updated,
                    &mut had_failure,
                    diagnostics,
                )?;
            }
            "drafting" => {
                apply_drafting_view(
                    view,
                    sync_key,
                    revit_uid,
                    project,
                    next_id,
                    source_id,
                    base_sidecar,
                    out_sidecar,
                    guid_index,
                    unit_scale,
                    &level_names,
                    &mut used_view_names,
                    &mut explicit_crop_drafting_keys,
                    &mut by_sync_key,
                    &mut touched_keys,
                    &mut written,
                    &mut updated,
                    diagnostics,
                )?;
            }
            "detail" | "sheet" => {
                // Handled in Pass 3 (details) and Pass 4 (sheets)
            }
            _ => {}
        }
    }

    // Pass 2a: Pre-resolve non-primary PlanView slots & GUIDs so parent_view_key resolves
    // cleanly regardless of view order in `drawings.views[]`.
    struct PendingNonPrimary<'a> {
        view: &'a Map<String, Value>,
        kind: &'a str,
        sync_key: &'a str,
        revit_uid: Option<&'a str>,
        lvl_guid: String,
        existing_id: Option<String>,
        guid: String,
    }

    let mut pending_non_primary: Vec<PendingNonPrimary<'_>> = Vec::new();
    let mut all_view_guids: HashMap<String, String> = by_sync_key
        .iter()
        .map(|(k, t)| (k.clone(), t.bimc_view_guid.clone()))
        .collect();

    for (idx, raw) in ir_views.iter().enumerate() {
        let Some(view) = raw.as_object() else {
            continue;
        };
        let kind = view.get("kind").and_then(Value::as_str).unwrap_or("");
        if !matches!(kind, "floor_plan" | "ceiling_plan") {
            continue;
        }
        let is_primary = view.get("primary").and_then(Value::as_bool).unwrap_or(false);
        if is_primary && !demoted_primary_indices.contains(&idx) {
            continue;
        }
        let sync_key = view.get("sync_key").and_then(Value::as_str).unwrap_or("");
        let revit_uid = view
            .get("revit")
            .and_then(|r| r.get("unique_id"))
            .and_then(Value::as_str);
        let ceiling = kind == "ceiling_plan";

        // BIMCraft invariant: `v.primary == false && v.ceiling == true` is forbidden
        // ("only a level's own plan is a ceiling plan"). Skip cleanly without writing an invalid PlanView.
        if ceiling {
            had_failure = true;
            diagnostics.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": "BIMCRAFT_DRAWING_UNSUPPORTED",
                "message": format!(
                    "Skipped non-primary ceiling plan '{sync_key}': BIMCraft only supports primary ceiling plans (one per level)."
                ),
                "metrics": { "sync_key": sync_key, "kind": kind }
            }));
            continue;
        }

        let Some(lvl_guid) = resolve_level_guid_for_view(
            project,
            level_guid_by_name,
            level_guid_by_sync_key,
            view,
            sync_key,
        ) else {
            had_failure = true;
            diagnostics.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": "BIMCRAFT_DRAWING_SKIPPED",
                "message": format!("Skipped plan view '{sync_key}': referenced level not found."),
                "metrics": { "sync_key": sync_key, "kind": kind }
            }));
            continue;
        };

        let (existing_id, guid) = resolve_drawing_slot(
            project,
            sync_key,
            revit_uid,
            source_id,
            base_sidecar,
            guid_index,
        );
        if let Some(ref eid) = existing_id {
            if let Some(base) = project
                .get("elements")
                .and_then(|e| e.get(eid))
                .and_then(Value::as_object)
            {
                let base_cat = base.get("category").and_then(Value::as_str).unwrap_or("");
                if base_cat != "planview" {
                    return Err(CliError::validation(
                        "DRAWING_KIND_CONFLICT",
                        format!("View '{sync_key}' is '{kind}' in IR, but matched base BIMCraft record is '{base_cat}'."),
                        "Use a distinct sync_key instead of reusing a record of a different category.",
                        Some(json!({ "sync_key": sync_key, "incoming_kind": kind, "base_kind": base_cat })),
                    ));
                }
            }
        }

        all_view_guids.insert(sync_key.to_string(), guid.clone());
        pending_non_primary.push(PendingNonPrimary {
            view,
            kind,
            sync_key,
            revit_uid,
            lvl_guid,
            existing_id,
            guid,
        });
    }

    // Pass 2b: Materialize non-primary PlanViews using `all_view_guids` for order-independent parent links
    for item in pending_non_primary {
        let PendingNonPrimary {
            view,
            kind,
            sync_key,
            revit_uid,
            lvl_guid,
            existing_id,
            guid,
        } = item;
        let existing_rec = existing_id
            .as_deref()
            .and_then(|id| project.get("elements").and_then(|e| e.get(id)))
            .and_then(Value::as_object)
            .cloned();

        let ir_name = view
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Plan");
        let (resolved_name, was_renamed) = resolve_unique_view_name(
            ir_name,
            ViewNameKind::NonPrimaryPlan,
            None,
            existing_id.as_deref(),
            &level_names,
            &used_view_names,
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
        let ir_crop = read_crop2(view.get("crop"))
            .map(|c| untransform_plan_crop(c, xform, unit_scale));
        let ir_crop_vis = view.get("crop_visible").and_then(Value::as_bool);
        let parent_guid: Option<String> = view
            .get("parent_view_key")
            .and_then(Value::as_str)
            .and_then(|pk| all_view_guids.get(pk))
            .cloned();

        let old_name = existing_rec
            .as_ref()
            .and_then(|b| b.get("name"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let (id_str, rec, is_upd) = if let Some(base) = existing_rec {
            let mut rec = base.clone();
            rec.remove("primary");
            rec.remove("ceiling");
            if base.get("name").and_then(Value::as_str) != Some(resolved_name.as_str()) {
                rec.insert("name".to_string(), json!(resolved_name));
            }
            if !same_guid(base.get("level").and_then(Value::as_str).unwrap_or(""), &lvl_guid) {
                rec.insert("level".to_string(), json!(lvl_guid));
            }
            match view.get("parent_view_key") {
                None => {}
                Some(Value::Null) => {
                    rec.remove("parent");
                }
                Some(_) => {
                    if let Some(ref pg) = parent_guid {
                        if !same_guid(base.get("parent").and_then(Value::as_str).unwrap_or(""), pg) {
                            rec.insert("parent".to_string(), json!(pg));
                        }
                    }
                }
            }
            match view.get("crop") {
                None => {}
                Some(Value::Null) => {
                    rec.remove("crop");
                }
                Some(_) => {
                    if let Some(nc) = ir_crop {
                        let cur = read_crop2(base.get("crop"));
                        if !cur.is_some_and(|c| crop2_approx_eq(c, nc, COORD_TOL_MM)) {
                            rec.insert("crop".to_string(), json!(nc));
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
            rec.insert("category".to_string(), json!("planview"));
            rec.insert("level".to_string(), json!(lvl_guid));
            rec.insert("name".to_string(), json!(resolved_name));
            if let Some(ref pg) = parent_guid {
                rec.insert("parent".to_string(), json!(pg));
            }
            if let Some(nc) = ir_crop {
                rec.insert("crop".to_string(), json!(nc));
            }
            if ir_crop_vis == Some(false) {
                rec.insert("crop_visible".to_string(), json!(false));
            }
            patch_graphics_scale(&mut rec, view.get("scale"));
            (id, rec, false)
        };

        register_view_name(
            &mut used_view_names,
            &id_str,
            old_name.as_deref(),
            &resolved_name,
        );
        object_mut(project, "elements").insert(id_str, Value::Object(rec));
        written += 1;
        if is_upd {
            updated += 1;
        }
        by_sync_key.insert(
            sync_key.to_string(),
            WrittenViewTarget {
                bimc_view_guid: guid.clone(),
                alt_bimc_view_guid: None,
                level_guid: Some(lvl_guid),
                is_explicit_planview: true,
                is_detail: false,
                ceiling: false,
                frame: ViewFrameKind::Plan,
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
    }

    // Pass 3: Materialize Detail views (`kind == "detail"`) after plans, sections, and elevations
    apply_detail_views(
        ir_views,
        project,
        next_id,
        source_id,
        base_sidecar,
        out_sidecar,
        guid_index,
        xform,
        unit_scale,
        &level_names,
        &mut used_view_names,
        &mut by_sync_key,
        &mut unsupported_view_keys,
        &mut touched_keys,
        &mut written,
        &mut updated,
        &mut had_failure,
        diagnostics,
    )?;

    // Pass 4: Materialize Sheet views (`kind == "sheet"`)
    let mut used_sheet_numbers = collect_existing_sheet_numbers(project);
    for raw in ir_views {
        let Some(view) = raw.as_object() else {
            continue;
        };
        if view.get("kind").and_then(Value::as_str) != Some("sheet") {
            continue;
        }
        let sync_key = view.get("sync_key").and_then(Value::as_str).unwrap_or("");
        match apply_sheet(
            view,
            project,
            next_id,
            source_id,
            base_sidecar,
            out_sidecar,
            base_guid_to_name,
            &mut used_sheet_numbers,
            guid_index,
            diagnostics,
        )? {
            Some((target, is_upd)) => {
                written += 1;
                if is_upd {
                    updated += 1;
                }
                by_sync_key.insert(sync_key.to_string(), target);
                touched_keys.insert(sync_key.to_string());
            }
            None => {
                had_failure = true;
            }
        }
    }

    Ok(AppliedViews {
        by_sync_key,
        unsupported_view_keys,
        explicit_crop_drafting_keys,
        written,
        updated,
        touched_keys,
        had_failure,
    })
}
