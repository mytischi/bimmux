//! Apply IR v0.4 `DrawingView::Sheet` records to a BIMCraft project (surgical `--base`
//! patching, FORMAT 22 title block placement, and sheet/title-block parameter syncing).

use super::titleblock::{
    canonical_sheet_tb_param, collect_tb_family_params, ensure_sheet_project_parameter,
    ensure_title_block_family_and_type, find_title_block_annotation_on_sheet,
    get_project_param_meta, strip_family_prefix, value_matches_project_param_kind,
};
use super::{
    is_internal_param_key, parse_bimc_paper_mm, resolve_bimc_sheet_paper,
    resolve_unique_sheet_number, MAX_PAPER_MM, MIN_PAPER_MM,
};
use crate::drawings::identity::DrawingSidecar;
use crate::drawings::types::{ensure_drawing_library_entry, resolve_lib_name};
use crate::drawings::views::{
    alloc_fresh_element_id, resolve_drawing_slot, ViewFrameKind, WrittenViewTarget,
};
use crate::guids::GuidIndex;
use crate::json_mut::object_mut;
use bimmux_ir::errors::CliError;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};

/// Apply a single IR v0.4 `DrawingView::Sheet` to `project` (surgical `--base` patching + title block).
/// Returns `Ok(Some((target, is_updated)))` or `Ok(None)` if skipped.
#[allow(clippy::too_many_arguments)]
pub fn apply_sheet(
    view: &Map<String, Value>,
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    source_id: &str,
    base_sidecar: Option<&DrawingSidecar>,
    out_sidecar: &mut DrawingSidecar,
    base_guid_to_name: &HashMap<String, String>,
    used_sheet_numbers: &mut HashMap<String, String>,
    guid_index: &GuidIndex,
    diagnostics: &mut Vec<Value>,
) -> Result<Option<(WrittenViewTarget, bool)>, CliError> {
    let sync_key = view.get("sync_key").and_then(Value::as_str).unwrap_or("");
    let revit_uid = view
        .get("revit")
        .and_then(|r| r.get("unique_id"))
        .and_then(Value::as_str);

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
        if base_cat != "sheet" {
            return Err(CliError::validation(
                "DRAWING_KIND_CONFLICT",
                format!(
                    "View '{sync_key}' is 'sheet' in IR, but matched base BIMCraft record is '{base_cat}'."
                ),
                "Use a distinct sync_key instead of reusing a record of a different category.",
                Some(json!({ "sync_key": sync_key, "incoming_kind": "sheet", "base_kind": base_cat })),
            ));
        }
    }

    let raw_number = view
        .get("number")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("S-01");
    let raw_name = view
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(raw_number);
    let (Some(width_mm), Some(height_mm)) = (
        view.get("width_mm")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v > 0.0),
        view.get("height_mm")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v > 0.0),
    ) else {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_SKIPPED",
            "message": format!("Skipped sheet '{sync_key}': missing positive width_mm/height_mm."),
            "metrics": { "sync_key": sync_key, "kind": "sheet" }
        }));
        return Ok(None);
    };

    let (resolved_number, was_renumbered) =
        resolve_unique_sheet_number(raw_number, existing_id.as_deref(), used_sheet_numbers);
    if was_renumbered {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_VIEW_RENAMED",
            "message": format!(
                "Renumbered sheet '{sync_key}' from '{raw_number}' to '{resolved_number}' to satisfy BIMCraft unique sheet numbers."
            ),
            "metrics": {
                "sync_key": sync_key,
                "kind": "sheet",
                "original_number": raw_number,
                "resolved_number": resolved_number
            }
        }));
    }

    let (bimc_size, bimc_orient, paper_mm, clamped) = resolve_bimc_sheet_paper(
        view.get("size").and_then(Value::as_str),
        view.get("orientation").and_then(Value::as_str),
        width_mm,
        height_mm,
    );
    if clamped {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_DRAWING_VIEW_ADJUSTED",
            "message": format!(
                "Clamped sheet '{sync_key}' paper dimensions from {width_mm}x{height_mm} mm to {}x{} mm (BIMCraft limits: {MIN_PAPER_MM}..={MAX_PAPER_MM} mm).",
                paper_mm[0], paper_mm[1]
            ),
            "metrics": { "sync_key": sync_key, "kind": "sheet" }
        }));
    }

    let old_number = existing_rec
        .as_ref()
        .and_then(|b| b.get("number"))
        .and_then(Value::as_str)
        .map(str::to_string);

    // Build / patch Sheet record
    let (id_str, mut rec, is_upd) = if let Some(base) = existing_rec {
        let mut rec = base.clone();
        if base.get("number").and_then(Value::as_str) != Some(resolved_number.as_str()) {
            rec.insert("number".to_string(), json!(resolved_number));
        }
        if base.get("name").and_then(Value::as_str) != Some(raw_name) {
            rec.insert("name".to_string(), json!(raw_name));
        }
        let cur_size = base.get("size").and_then(Value::as_str).unwrap_or("");
        let cur_orient = base
            .get("orientation")
            .and_then(Value::as_str)
            .unwrap_or("landscape");
        let cur_paper = parse_bimc_paper_mm(cur_size, cur_orient);
        let paper_matches = cur_paper.is_some_and(|cp| {
            (cp[0] - paper_mm[0]).abs() <= 0.5 && (cp[1] - paper_mm[1]).abs() <= 0.5
        }) && cur_orient.eq_ignore_ascii_case(bimc_orient);
        if !paper_matches {
            rec.insert("size".to_string(), json!(bimc_size));
            if bimc_orient == "portrait" {
                rec.insert("orientation".to_string(), json!("portrait"));
            } else {
                rec.remove("orientation");
            }
        }
        let id = existing_id.unwrap_or_else(|| alloc_fresh_element_id(project, next_id));
        (id, rec, true)
    } else {
        let id = alloc_fresh_element_id(project, next_id);
        let mut rec = Map::new();
        rec.insert("guid".to_string(), json!(guid));
        rec.insert("category".to_string(), json!("sheet"));
        rec.insert("number".to_string(), json!(resolved_number));
        rec.insert("name".to_string(), json!(raw_name));
        rec.insert("size".to_string(), json!(bimc_size));
        if bimc_orient == "portrait" {
            rec.insert("orientation".to_string(), json!("portrait"));
        }
        (id, rec, false)
    };

    // Build combined lookup map (base + current library) for resolving titleblock/param GUIDs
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

    // Handle `titleblock` on this sheet (FORMAT 22 title-block family annotation)
    let existing_tb = find_title_block_annotation_on_sheet(project, &guid, &cur_guid_to_name);
    let mut active_tb_fam_params: HashMap<String, (String, bool)> = HashMap::new();
    let mut active_tb_info: Option<(String, String)> = None;

    match view.get("titleblock") {
        None => {
            if let Some((ref tb_id, ref tb_obj)) = existing_tb {
                let raw_fam = tb_obj.get("family").and_then(Value::as_str).unwrap_or("");
                let fam_name = resolve_lib_name(raw_fam, &cur_guid_to_name).to_string();
                active_tb_info = Some((tb_id.clone(), fam_name.clone()));
                active_tb_fam_params = collect_tb_family_params(project, &fam_name);
            }
        }
        Some(Value::Null) => {
            if let Some((tb_id, _)) = existing_tb {
                if let Some(elems) = project.get_mut("elements").and_then(Value::as_object_mut) {
                    elems.remove(&tb_id);
                }
            }
        }
        Some(Value::Object(tb_ref)) => {
            let want_fam = tb_ref
                .get("family_name")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let want_type = tb_ref
                .get("type_name")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if !want_fam.is_empty() && !want_type.is_empty() {
                if let Some((tb_id, mut tb_rec)) = existing_tb {
                    let cur_fam_raw = tb_rec.get("family").and_then(Value::as_str).unwrap_or("");
                    let cur_fam_name = resolve_lib_name(cur_fam_raw, &cur_guid_to_name).to_string();
                    let cur_type_raw = tb_rec.get("type").and_then(Value::as_str).unwrap_or("");
                    let cur_type_resolved = resolve_lib_name(cur_type_raw, &cur_guid_to_name);
                    let cur_type_name =
                        strip_family_prefix(&cur_fam_name, cur_type_resolved).to_string();
                    let final_fam = if cur_fam_name != want_fam || cur_type_name != want_type {
                        let (rf, fg, tg) = ensure_title_block_family_and_type(
                            project,
                            next_id,
                            want_fam,
                            want_type,
                            paper_mm,
                            diagnostics,
                        );
                        if cur_fam_name != rf {
                            // Clear stale family-parameter GUIDs belonging to the old title block family
                            tb_rec.remove("params");
                        }
                        tb_rec.insert("family".to_string(), json!(fg));
                        tb_rec.insert("type".to_string(), json!(tg));
                        object_mut(project, "elements").insert(tb_id.clone(), Value::Object(tb_rec));
                        rf
                    } else {
                        cur_fam_name
                    };
                    active_tb_info = Some((tb_id, final_fam.clone()));
                    active_tb_fam_params = collect_tb_family_params(project, &final_fam);
                } else {
                    let (rf, fg, tg) = ensure_title_block_family_and_type(
                        project,
                        next_id,
                        want_fam,
                        want_type,
                        paper_mm,
                        diagnostics,
                    );
                    let tb_guid = guid_index.claim_generated(
                        "titleblock",
                        &format!("{source_id}:{sync_key}:titleblock"),
                    );
                    let tb_id = alloc_fresh_element_id(project, next_id);
                    let mut tb_rec = Map::new();
                    tb_rec.insert("guid".to_string(), json!(tb_guid));
                    tb_rec.insert("category".to_string(), json!("annotation"));
                    tb_rec.insert("view".to_string(), json!(guid));
                    tb_rec.insert("family".to_string(), json!(fg));
                    tb_rec.insert("type".to_string(), json!(tg));
                    tb_rec.insert("at".to_string(), json!([0.0, 0.0]));
                    object_mut(project, "elements").insert(tb_id.clone(), Value::Object(tb_rec));
                    active_tb_info = Some((tb_id, rf.clone()));
                    active_tb_fam_params = collect_tb_family_params(project, &rf);
                }
            }
        }
        _ => {}
    }

    // Collect effective sheet parameters from `view.parameters` plus optional top-level
    // `drawn_by` / `checked_by` / `issue_date` fields, mirroring true same-role localized/alias keys
    // (e.g. Russian "Чертил" -> "Drawn By", "Проверил" -> "Checked By", "Дата утверждения листа" ->
    // "Sheet Issue Date") onto canonical title block label names using explicit priority rather than
    // map iteration order. Blank/omitted roles remain blank without cross-role fallback (#57).
    let mut effective_params: Vec<(String, Value)> = Vec::new();
    let mut seen_param_keys: HashSet<String> = HashSet::new();
    let mut best_canonical_aliases: HashMap<&'static str, (u8, Value)> = HashMap::new();

    let mut consider_alias = |canon: &'static str, prio: u8, val: Value| {
        let is_blank = val.as_str().is_some_and(|s| s.trim().is_empty());
        let normalized_val = if is_blank { json!("") } else { val };
        let effective_prio = prio.saturating_add(if is_blank { 10 } else { 0 });
        match best_canonical_aliases.get_mut(canon) {
            Some((cur_prio, cur_val)) => {
                if effective_prio < *cur_prio {
                    *cur_prio = effective_prio;
                    *cur_val = normalized_val;
                }
            }
            None => {
                best_canonical_aliases.insert(canon, (effective_prio, normalized_val));
            }
        }
    };

    if let Some(ir_params) = view.get("parameters").and_then(Value::as_object) {
        for (k, v) in ir_params {
            if v.is_null() || is_internal_param_key(k) {
                continue;
            }
            let scalar = if let Some(obj) = v.as_object() {
                if let Some(inner) = obj.get("value") {
                    inner
                } else {
                    continue;
                }
            } else {
                v
            };
            if !(scalar.is_string() || scalar.is_number() || scalar.is_boolean()) {
                continue;
            }
            seen_param_keys.insert(k.clone());
            effective_params.push((k.clone(), scalar.clone()));
            if let Some((canon, prio)) = canonical_sheet_tb_param(k) {
                if canon != k.as_str() {
                    consider_alias(canon, prio, scalar.clone());
                }
            }
        }
    }
    for (top_key, canon, prio) in [
        ("drawn_by", "Drawn By", 0u8),
        ("checked_by", "Checked By", 0u8),
        ("issue_date", "Sheet Issue Date", 1u8),
    ] {
        if let Some(v) = view.get(top_key).filter(|v| v.is_string()) {
            consider_alias(canon, prio, v.clone());
        }
    }
    for canon in ["Drawn By", "Checked By", "Sheet Issue Date"] {
        if !seen_param_keys.contains(canon) {
            if let Some((_, val)) = best_canonical_aliases.remove(canon) {
                seen_param_keys.insert(canon.to_string());
                effective_params.push((canon.to_string(), val));
            }
        }
    }

    // Apply `parameters` onto `sheet.params` (and title block annotation `params` when a `--base`
    // project parameter targets `titleblock`, plus `sheet.fields["DATE"]` for `Sheet Issue Date`).
    if !effective_params.is_empty() {
        // Index existing sheet params by resolved parameter name
        let mut existing_key_by_name: HashMap<String, String> = HashMap::new();
        if let Some(cur_params) = rec.get("params").and_then(Value::as_object) {
            for pk in cur_params.keys() {
                let pname = resolve_lib_name(pk, &cur_guid_to_name).to_string();
                existing_key_by_name.insert(pname, pk.clone());
            }
        }

        let mut params_map = rec
            .get("params")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let mut params_changed = false;

        // Check if a parameter came from the title block annotation itself (and is already equal there)
        let tb_param_values: HashMap<String, Value> = {
            let mut m = HashMap::new();
            if let Some((_, tb_obj)) =
                find_title_block_annotation_on_sheet(project, &guid, &cur_guid_to_name)
            {
                let raw_fam = tb_obj.get("family").and_then(Value::as_str).unwrap_or("");
                let fam_name = resolve_lib_name(raw_fam, &cur_guid_to_name);
                if let Some(tbp) = tb_obj.get("params").and_then(Value::as_object) {
                    for (pk, pv) in tbp {
                        let resolved = resolve_lib_name(pk, &cur_guid_to_name);
                        let pname = strip_family_prefix(fam_name, resolved).trim();
                        if !pname.is_empty() {
                            m.insert(pname.to_string(), pv.clone());
                        }
                    }
                }
            }
            m
        };

        for (k, scalar) in &effective_params {
            // Mirror non-empty `Sheet Issue Date` onto both native `sheet.date` (FORMAT 23+ built-in
            // `Date` label) and FORMAT 22 `sheet.fields["DATE"]` while keeping the `Sheet Issue Date`
            // sheet parameter for the synthesized starter title block label.
            if k == "Sheet Issue Date" {
                if let Some(date_str) = scalar.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    rec.insert("date".to_string(), json!(date_str));
                    let fields_map = rec
                        .entry("fields".to_string())
                        .or_insert_with(|| Value::Object(Map::new()));
                    if let Some(fm) = fields_map.as_object_mut() {
                        fm.insert("DATE".to_string(), json!(date_str));
                    }
                }
            }

            // When an existing `--base` project parameter targets `titleblock`, BIMCraft's
            // `title_block::values_on` reads the value from the placed title block annotation's
            // `params` (keyed by `family-parameter` GUID), not from `sheet.params`. Validate both
            // project and family parameter scope/kind before writing, and keep `sheet.params` in
            // sync (or clear a stale titleblock-only sheet entry) so round-trip read sees the update.
            if let Some((fam_kind, fam_is_instance)) = active_tb_fam_params.get(k) {
                if let Some(pm) = get_project_param_meta(project, k) {
                    if pm.targets_titleblock {
                        if let Some((ref tb_id, ref tb_fam_name)) = active_tb_info {
                            if pm.scope != "instance" {
                                diagnostics.push(json!({
                                    "filter": "bimmux-bimcraft",
                                    "level": "warn",
                                    "code": "BIMCRAFT_DRAWING_SKIPPED",
                                    "message": format!("Skipped title block parameter '{k}': existing BIMCraft parameter has scope '{}' (expected 'instance').", pm.scope),
                                    "metrics": { "family": tb_fam_name, "parameter": k }
                                }));
                                continue;
                            }
                            if !*fam_is_instance {
                                diagnostics.push(json!({
                                    "filter": "bimmux-bimcraft",
                                    "level": "warn",
                                    "code": "BIMCRAFT_DRAWING_SKIPPED",
                                    "message": format!("Skipped title block parameter '{k}' on family '{tb_fam_name}': existing family parameter is type-scoped, not an instance parameter."),
                                    "metrics": { "family": tb_fam_name, "parameter": k, "kind": fam_kind }
                                }));
                                continue;
                            }
                            if !value_matches_project_param_kind(&pm.kind, scalar)
                                || !value_matches_project_param_kind(fam_kind, scalar)
                            {
                                diagnostics.push(json!({
                                    "filter": "bimmux-bimcraft",
                                    "level": "warn",
                                    "code": "BIMCRAFT_DRAWING_SKIPPED",
                                    "message": format!("Skipped title block parameter '{k}' on family '{tb_fam_name}': value does not match existing BIMCraft parameter kind '{fam_kind}'."),
                                    "metrics": { "family": tb_fam_name, "parameter": k, "kind": fam_kind }
                                }));
                                continue;
                            }
                            let fp_guid = ensure_drawing_library_entry(
                                project,
                                next_id,
                                "family-parameter",
                                &format!("{tb_fam_name}: {k}"),
                            );
                            if let Some(tb_el) = project
                                .get_mut("elements")
                                .and_then(Value::as_object_mut)
                                .and_then(|elems| elems.get_mut(tb_id))
                                .and_then(Value::as_object_mut)
                            {
                                let tbp = tb_el
                                    .entry("params".to_string())
                                    .or_insert_with(|| Value::Object(Map::new()));
                                if let Some(m) = tbp.as_object_mut() {
                                    m.insert(fp_guid, scalar.clone());
                                }
                            }
                            if let Some(existing_key) = existing_key_by_name.get(k) {
                                if pm.targets_sheet {
                                    if params_map.get(existing_key) != Some(scalar) {
                                        params_map.insert(existing_key.clone(), scalar.clone());
                                        params_changed = true;
                                    }
                                } else if params_map.remove(existing_key).is_some() {
                                    params_changed = true;
                                }
                            }
                            continue;
                        }
                    }
                }
            }

            // If this parameter is already stored with the exact same value on the sheet's title block
            // annotation (and not on the sheet itself), don't duplicate it onto `sheet.params`.
            if !existing_key_by_name.contains_key(k)
                && tb_param_values.get(k) == Some(scalar)
                && active_tb_fam_params
                    .get(k)
                    .is_some_and(|(_, is_inst)| *is_inst)
            {
                continue;
            }
            if let Some(existing_key) = existing_key_by_name.get(k) {
                if params_map.get(existing_key) != Some(scalar)
                    && ensure_sheet_project_parameter(
                        project,
                        next_id,
                        k,
                        scalar,
                        diagnostics,
                    )
                    .is_some()
                {
                    params_map.insert(existing_key.clone(), scalar.clone());
                    params_changed = true;
                }
            } else if let Some(p_guid) =
                ensure_sheet_project_parameter(project, next_id, k, scalar, diagnostics)
            {
                params_map.insert(p_guid, scalar.clone());
                params_changed = true;
            }
        }

        if params_changed {
            if params_map.is_empty() {
                rec.remove("params");
            } else {
                rec.insert("params".to_string(), Value::Object(params_map));
            }
        }
    }

    if let Some(old) = old_number.as_deref() {
        if old != resolved_number
            && used_sheet_numbers
                .get(old)
                .is_some_and(|owner| owner == &id_str)
        {
            used_sheet_numbers.remove(old);
        }
    }
    used_sheet_numbers.insert(resolved_number, id_str.clone());

    object_mut(project, "elements").insert(id_str, Value::Object(rec));

    if !sync_key.starts_with("bimcraft/") || revit_uid.is_some() {
        out_sidecar.upsert(
            sync_key.to_string(),
            "sheet".to_string(),
            guid.clone(),
            revit_uid,
            None,
        );
    }

    let target = WrittenViewTarget {
        bimc_view_guid: guid,
        alt_bimc_view_guid: None,
        level_guid: None,
        is_explicit_planview: false,
        is_detail: false,
        ceiling: false,
        frame: ViewFrameKind::Sheet,
    };
    Ok(Some((target, is_upd)))
}
