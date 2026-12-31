//! Export BIMCraft views (`floor_plan`, `ceiling_plan`, `section`, `elevation`, `detail`,
//! `drafting`, `sheet`) to IR v0.4 `drawings.views[]`.

use super::{
    read_crop2, read_crop_visible, read_graphics_scale, read_p2, shift_crop_for_export,
    ExportedViewTarget, LevelMeta, ViewExportOutput, ViewFrameKind,
};
use crate::drawings::identity::{normalize_guid_hex, resolve_export_identity, DrawingSidecar};
use crate::drawings::sheets::extract_sheet;
use bimmux_ir::errors::CliError;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Extract views (`floor_plan`, `ceiling_plan`, `section`, `elevation`, `detail`, `sheet`)
/// from a BIMCraft project.
///
/// `used_plan_levels` holds `(level_guid_hex, ceiling)` pairs referenced by included items/viewports;
/// `required_view_guids` holds explicit view GUIDs referenced by included items/viewports
/// (so `--only-ids` always pulls in the owning view and its parent chain).
#[allow(clippy::too_many_arguments)]
pub fn extract_views(
    root: &Map<String, Value>,
    sorted_entries: &[(&String, &Value)],
    guid_to_name: &HashMap<String, String>,
    title_blocks_by_sheet: &HashMap<String, (&String, &Value)>,
    only_ids: Option<&HashSet<String>>,
    used_plan_levels: &HashSet<(String, bool)>,
    required_view_guids: &HashSet<String>,
    origin_shift: [f64; 3],
    sidecar: Option<&DrawingSidecar>,
    diagnostics: &mut Vec<Value>,
) -> Result<ViewExportOutput, CliError> {
    let mut levels_by_hex: BTreeMap<String, LevelMeta> = BTreeMap::new();
    for (id_str, el) in sorted_entries {
        if el.get("category").and_then(Value::as_str) != Some("level") {
            continue;
        }
        let raw_guid = el.get("guid").and_then(Value::as_str).unwrap_or("");
        let Some(hex) = normalize_guid_hex(raw_guid) else {
            continue;
        };
        let name = el
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(id_str.as_str())
            .to_string();
        levels_by_hex.insert(
            hex,
            LevelMeta {
                guid: raw_guid.to_string(),
                name,
                crop: read_crop2(el.get("crop")),
                crop_visible: read_crop_visible(el),
                scale: read_graphics_scale(el),
            },
        );
    }

    // Collect explicit PlanViews and Sections
    struct RawPlanView<'a> {
        id_str: &'a str,
        el: &'a Value,
        guid: &'a str,
        guid_hex: String,
        level_hex: String,
        primary: bool,
        ceiling: bool,
        parent_hex: Option<String>,
    }

    let mut all_plan_views: Vec<RawPlanView<'_>> = Vec::new();
    let mut primary_pv_by_level: HashMap<(String, bool), usize> = HashMap::new();
    let mut skipped_any = false;

    // Transitively expand required view GUIDs across non-primary PlanView & DetailView `parent` chains
    // so `--only-ids` on a child dependent/detail view or an item inside it always pulls its ancestor views.
    let mut effective_required_views: HashSet<String> = required_view_guids.clone();
    let mut view_parent_map: HashMap<String, String> = HashMap::new();
    for (id_str, el) in sorted_entries {
        let cat = el.get("category").and_then(Value::as_str).unwrap_or("");
        if !matches!(cat, "planview" | "detail") {
            continue;
        }
        let Some(gh) = el.get("guid").and_then(Value::as_str).and_then(normalize_guid_hex) else {
            continue;
        };
        if only_ids.is_some_and(|f| f.contains(*id_str)) {
            effective_required_views.insert(gh.clone());
        }
        if let Some(phex) = el
            .get("parent")
            .and_then(Value::as_str)
            .and_then(normalize_guid_hex)
        {
            view_parent_map.insert(gh, phex);
        }
    }
    let mut extra_primary_plan_levels: HashSet<(String, bool)> = HashSet::new();
    if only_ids.is_some() {
        let mut frontier: Vec<String> = effective_required_views.iter().cloned().collect();
        while let Some(cur) = frontier.pop() {
            if let Some(parent) = view_parent_map.get(&cur) {
                if levels_by_hex.contains_key(parent) {
                    extra_primary_plan_levels.insert((parent.clone(), false));
                }
                if effective_required_views.insert(parent.clone()) {
                    frontier.push(parent.clone());
                }
            }
        }
    }
    // Also ensure any included DetailView whose parent is an implicit Level pulls that Level's primary plan
    for (id_str, el) in sorted_entries {
        if el.get("category").and_then(Value::as_str) != Some("detail") {
            continue;
        }
        let gh = el
            .get("guid")
            .and_then(Value::as_str)
            .and_then(normalize_guid_hex);
        let included = only_ids.is_none_or(|f| f.contains(*id_str))
            || gh.as_ref().is_some_and(|h| effective_required_views.contains(h));
        if !included {
            continue;
        }
        if let Some(phex) = el
            .get("parent")
            .and_then(Value::as_str)
            .and_then(normalize_guid_hex)
        {
            if levels_by_hex.contains_key(&phex) {
                extra_primary_plan_levels.insert((phex, false));
            }
        }
    }

    for (id_str, el) in sorted_entries {
        let cat = el.get("category").and_then(Value::as_str).unwrap_or("");
        if cat != "planview" {
            continue;
        }
        let raw_guid = el.get("guid").and_then(Value::as_str);
        let label = format!("planview id={id_str}");
        // Validate GUID eagerly if this planview will be included
        let guid_hex = raw_guid.and_then(normalize_guid_hex);
        let included_directly = only_ids.is_none_or(|f| f.contains(*id_str))
            || guid_hex.as_ref().is_some_and(|h| effective_required_views.contains(h));
        if !included_directly {
            continue;
        }
        let Some(g) = raw_guid.filter(|s| !s.trim().is_empty()) else {
            return Err(CliError::validation(
                "DRAWING_GUID_MISSING",
                format!("BIMCraft drawing object ({label}) has no GUID."),
                "Re-save the project in BIMCraft so every drawing record has a 128-bit GUID.",
                Some(json!({ "kind": "planview", "object": label })),
            ));
        };
        let Some(gh) = normalize_guid_hex(g) else {
            return Err(CliError::validation(
                "DRAWING_GUID_MISSING",
                format!("BIMCraft drawing object ({label}) has non-UUID guid '{g}'."),
                "Re-save the project in BIMCraft so every drawing record carries a valid 32-hex GUID.",
                Some(json!({ "kind": "planview", "object": label, "guid": g })),
            ));
        };
        let level_raw = el.get("level").and_then(Value::as_str).unwrap_or("");
        let Some(level_hex) = normalize_guid_hex(level_raw) else {
            skipped_any = true;
            diagnostics.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": "BIMCRAFT_DRAWING_SKIPPED",
                "message": format!("Skipped BIMCraft PlanView (id={id_str}) with invalid level reference '{level_raw}'."),
                "metrics": { "bimcraft_id": id_str, "category": "planview" }
            }));
            continue;
        };
        if !levels_by_hex.contains_key(&level_hex) {
            skipped_any = true;
            diagnostics.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": "BIMCRAFT_DRAWING_SKIPPED",
                "message": format!("Skipped BIMCraft PlanView (id={id_str}) referencing missing level '{level_raw}'."),
                "metrics": { "bimcraft_id": id_str, "category": "planview", "level": level_raw }
            }));
            continue;
        }
        let primary = el.get("primary").and_then(Value::as_bool).unwrap_or(false);
        let ceiling = el.get("ceiling").and_then(Value::as_bool).unwrap_or(false);
        let parent_hex = el
            .get("parent")
            .and_then(Value::as_str)
            .and_then(normalize_guid_hex);
        let idx = all_plan_views.len();
        if primary {
            primary_pv_by_level.insert((level_hex.clone(), ceiling), idx);
        }
        all_plan_views.push(RawPlanView {
            id_str,
            el,
            guid: g,
            guid_hex: gh,
            level_hex,
            primary,
            ceiling,
            parent_hex,
        });
    }

    // Any level primary plan referenced as a parent of a dependent PlanView or DetailView must also be emitted
    let mut needed_primary_plans: HashSet<(String, bool)> = used_plan_levels.clone();
    needed_primary_plans.extend(extra_primary_plan_levels);
    for pv in &all_plan_views {
        if pv.primary {
            needed_primary_plans.insert((pv.level_hex.clone(), pv.ceiling));
        } else if let Some(ref phex) = pv.parent_hex {
            if levels_by_hex.contains_key(phex) {
                needed_primary_plans.insert((phex.clone(), pv.ceiling));
            }
        }
    }

    let mut views_out: Vec<Value> = Vec::new();
    let mut by_guid_and_ceiling: HashMap<(String, bool), ExportedViewTarget> = HashMap::new();
    let mut by_guid: HashMap<String, ExportedViewTarget> = HashMap::new();
    let mut emitted_keys: HashSet<String> = HashSet::new();

    // 1. Emit primary floor_plan / ceiling_plan views (deterministic order by level_hex, ceiling)
    let mut primary_list: Vec<(String, bool)> = needed_primary_plans.into_iter().collect();
    primary_list.sort();

    for (level_hex, ceiling) in primary_list {
        let Some(lvl) = levels_by_hex.get(&level_hex) else {
            continue;
        };
        let ir_kind = if ceiling { "ceiling_plan" } else { "floor_plan" };
        let label = format!("level '{}' ({ir_kind})", lvl.name);
        let (sync_key, revit_uid) =
            resolve_export_identity(ir_kind, Some(&lvl.guid), &label, sidecar)?;

        let explicit_pv = primary_pv_by_level
            .get(&(level_hex.clone(), ceiling))
            .map(|&i| &all_plan_views[i]);

        let name = explicit_pv
            .and_then(|pv| pv.el.get("name").and_then(Value::as_str))
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&lvl.name);
        let scale = explicit_pv
            .and_then(|pv| read_graphics_scale(pv.el))
            .or(if !ceiling { lvl.scale } else { None });
        let crop = explicit_pv
            .and_then(|pv| read_crop2(pv.el.get("crop")))
            .or(if !ceiling { lvl.crop } else { None })
            .map(|c| shift_crop_for_export(c, origin_shift));
        let crop_visible = explicit_pv
            .map(|pv| read_crop_visible(pv.el))
            .unwrap_or(if !ceiling { lvl.crop_visible } else { true });

        let mut obj = Map::new();
        obj.insert("sync_key".to_string(), json!(sync_key));
        obj.insert("kind".to_string(), json!(ir_kind));
        if let Some(uid) = revit_uid {
            obj.insert("revit".to_string(), json!({ "unique_id": uid }));
        }
        obj.insert("name".to_string(), json!(name));
        obj.insert("level".to_string(), json!(lvl.name));
        obj.insert("primary".to_string(), json!(true));
        obj.insert("parent_view_key".to_string(), Value::Null);
        if let Some(s) = scale {
            obj.insert("scale".to_string(), json!(s));
        } else {
            obj.insert("scale".to_string(), Value::Null);
        }
        if let Some(c) = crop {
            obj.insert("crop".to_string(), json!(c));
        } else {
            obj.insert("crop".to_string(), Value::Null);
        }
        obj.insert("crop_visible".to_string(), json!(crop_visible));

        if emitted_keys.insert(sync_key.clone()) {
            views_out.push(Value::Object(obj));
        }
        let target = ExportedViewTarget {
            sync_key,
            frame: ViewFrameKind::Plan,
        };
        by_guid_and_ceiling.insert((level_hex.clone(), ceiling), target.clone());
        if let Some(pv) = explicit_pv {
            by_guid.insert(pv.guid_hex.clone(), target.clone());
            by_guid_and_ceiling.insert((pv.guid_hex.clone(), ceiling), target);
        }
    }

    // 2. Emit non-primary PlanViews (only those with valid levels are in `all_plan_views`)
    let non_primary: Vec<&RawPlanView<'_>> = all_plan_views
        .iter()
        .filter(|pv| !pv.primary && levels_by_hex.contains_key(&pv.level_hex))
        .collect();
    // Pre-assign keys ONLY for emittable non-primary PlanViews so no child can emit a dangling parent_view_key
    let mut non_primary_keys: HashMap<String, (String, Option<String>)> = HashMap::new();
    for pv in &non_primary {
        let ir_kind = if pv.ceiling { "ceiling_plan" } else { "floor_plan" };
        let label = format!("planview id={}", pv.id_str);
        let pair = resolve_export_identity(ir_kind, Some(pv.guid), &label, sidecar)?;
        non_primary_keys.insert(pv.guid_hex.clone(), pair);
    }

    for pv in &non_primary {
        let Some(lvl) = levels_by_hex.get(&pv.level_hex) else {
            skipped_any = true;
            continue;
        };
        let ir_kind = if pv.ceiling { "ceiling_plan" } else { "floor_plan" };
        let Some((sync_key, revit_uid)) = non_primary_keys.get(&pv.guid_hex) else {
            continue;
        };
        let name = pv
            .el
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&lvl.name);
        let parent_view_key: Option<String> = match pv.parent_hex.as_ref() {
            Some(phex) => {
                let resolved = by_guid_and_ceiling
                    .get(&(phex.clone(), pv.ceiling))
                    .map(|t| t.sync_key.clone())
                    .or_else(|| non_primary_keys.get(phex).map(|(k, _)| k.clone()));
                if resolved.is_none() {
                    skipped_any = true;
                    diagnostics.push(json!({
                        "filter": "bimmux-bimcraft",
                        "level": "warn",
                        "code": "BIMCRAFT_DRAWING_SKIPPED",
                        "message": format!("PlanView (id={}) parent reference could not be resolved to an exported view; emitted with parent_view_key=null.", pv.id_str),
                        "metrics": { "bimcraft_id": pv.id_str, "category": "planview" }
                    }));
                }
                resolved
            }
            None => None,
        };
        let scale = read_graphics_scale(pv.el);
        let crop = read_crop2(pv.el.get("crop")).map(|c| shift_crop_for_export(c, origin_shift));
        let crop_visible = read_crop_visible(pv.el);

        let mut obj = Map::new();
        obj.insert("sync_key".to_string(), json!(sync_key));
        obj.insert("kind".to_string(), json!(ir_kind));
        if let Some(uid) = revit_uid {
            obj.insert("revit".to_string(), json!({ "unique_id": uid }));
        }
        obj.insert("name".to_string(), json!(name));
        obj.insert("level".to_string(), json!(lvl.name));
        obj.insert("primary".to_string(), json!(false));
        match parent_view_key {
            Some(pk) => {
                obj.insert("parent_view_key".to_string(), json!(pk));
            }
            None => {
                obj.insert("parent_view_key".to_string(), Value::Null);
            }
        }
        match scale {
            Some(s) => {
                obj.insert("scale".to_string(), json!(s));
            }
            None => {
                obj.insert("scale".to_string(), Value::Null);
            }
        }
        match crop {
            Some(c) => {
                obj.insert("crop".to_string(), json!(c));
            }
            None => {
                obj.insert("crop".to_string(), Value::Null);
            }
        }
        obj.insert("crop_visible".to_string(), json!(crop_visible));

        if emitted_keys.insert(sync_key.clone()) {
            views_out.push(Value::Object(obj));
        }
        let target = ExportedViewTarget {
            sync_key: sync_key.clone(),
            frame: ViewFrameKind::Plan,
        };
        by_guid.insert(pv.guid_hex.clone(), target.clone());
        by_guid_and_ceiling.insert((pv.guid_hex.clone(), pv.ceiling), target);
    }

    // 3. Emit Section and Elevation views (`category == "section" | "elevation"`)
    for (id_str, el) in sorted_entries {
        let cat = el.get("category").and_then(Value::as_str).unwrap_or("");
        if !matches!(cat, "section" | "elevation") {
            continue;
        }
        let raw_guid = el.get("guid").and_then(Value::as_str);
        let guid_hex = raw_guid.and_then(normalize_guid_hex);
        let included = only_ids.is_none_or(|f| f.contains(*id_str))
            || guid_hex
                .as_ref()
                .is_some_and(|h| effective_required_views.contains(h));
        if !included {
            continue;
        }

        let label = format!("{cat} id={id_str}");
        let (sync_key, revit_uid) = resolve_export_identity(cat, raw_guid, &label, sidecar)?;
        let Some(gh) = raw_guid.and_then(normalize_guid_hex) else {
            continue;
        };

        let (Some(start), Some(end)) = (read_p2(el.get("start")), read_p2(el.get("end"))) else {
            skipped_any = true;
            diagnostics.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": "BIMCRAFT_DRAWING_SKIPPED",
                "message": format!("Skipped BIMCraft {cat} (id={id_str}) with missing start/end."),
                "metrics": { "bimcraft_id": id_str, "category": cat }
            }));
            continue;
        };
        let shifted_start = [start[0] - origin_shift[0], start[1] - origin_shift[1]];
        let shifted_end = [end[0] - origin_shift[0], end[1] - origin_shift[1]];
        let name = el
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(id_str.as_str());
        let number = el.get("number").and_then(Value::as_str);
        let near = el
            .get("near")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite());
        let far = el
            .get("depth")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite());
        let z_range = read_p2(el.get("crop"))
            .map(|[z0, z1]| [z0 - origin_shift[2], z1 - origin_shift[2]]);
        let scale = read_graphics_scale(el);
        let crop_visible = read_crop_visible(el);

        let mut obj = Map::new();
        obj.insert("sync_key".to_string(), json!(sync_key));
        obj.insert("kind".to_string(), json!(cat));
        if let Some(uid) = revit_uid {
            obj.insert("revit".to_string(), json!({ "unique_id": uid }));
        }
        obj.insert("name".to_string(), json!(name));
        match number {
            Some(n) => {
                obj.insert("number".to_string(), json!(n));
            }
            None => {
                obj.insert("number".to_string(), Value::Null);
            }
        }
        obj.insert(
            "line".to_string(),
            json!({ "start": shifted_start, "end": shifted_end }),
        );
        match near {
            Some(n) => {
                obj.insert("near".to_string(), json!(n));
            }
            None => {
                obj.insert("near".to_string(), Value::Null);
            }
        }
        match far {
            Some(f) => {
                obj.insert("far".to_string(), json!(f));
            }
            None => {
                obj.insert("far".to_string(), Value::Null);
            }
        }
        match z_range {
            Some(zr) => {
                obj.insert("z_range".to_string(), json!(zr));
            }
            None => {
                obj.insert("z_range".to_string(), Value::Null);
            }
        }
        match scale {
            Some(s) => {
                obj.insert("scale".to_string(), json!(s));
            }
            None => {
                obj.insert("scale".to_string(), Value::Null);
            }
        }
        obj.insert("crop_visible".to_string(), json!(crop_visible));
        if cat == "elevation" {
            let mark = read_p2(el.get("mark"))
                .map(|m| [m[0] - origin_shift[0], m[1] - origin_shift[1]]);
            match mark {
                Some(m) => {
                    obj.insert("mark".to_string(), json!(m));
                }
                None => {
                    obj.insert("mark".to_string(), Value::Null);
                }
            }
            obj.insert("host_view_key".to_string(), Value::Null);
        }

        if emitted_keys.insert(sync_key.clone()) {
            views_out.push(Value::Object(obj));
        }
        by_guid.insert(
            gh,
            ExportedViewTarget {
                sync_key,
                frame: ViewFrameKind::Section,
            },
        );
    }

    // 4. Emit Detail views (`category == "detail"`) after parent plans/sections/elevations
    for (id_str, el) in sorted_entries {
        if el.get("category").and_then(Value::as_str) != Some("detail") {
            continue;
        }
        let raw_guid = el.get("guid").and_then(Value::as_str);
        let guid_hex = raw_guid.and_then(normalize_guid_hex);
        let included = only_ids.is_none_or(|f| f.contains(*id_str))
            || guid_hex
                .as_ref()
                .is_some_and(|h| effective_required_views.contains(h));
        if !included {
            continue;
        }

        let label = format!("detail id={id_str}");
        let (sync_key, revit_uid) = resolve_export_identity("detail", raw_guid, &label, sidecar)?;
        let Some(gh) = raw_guid.and_then(normalize_guid_hex) else {
            continue;
        };

        let parent_raw = el.get("parent").and_then(Value::as_str).unwrap_or("");
        let parent_target = normalize_guid_hex(parent_raw).and_then(|phex| {
            by_guid
                .get(&phex)
                .or_else(|| by_guid_and_ceiling.get(&(phex, false)))
                .cloned()
        });
        let Some(parent) = parent_target
            .filter(|p| !matches!(p.frame, ViewFrameKind::Sheet | ViewFrameKind::Drafting))
        else {
            skipped_any = true;
            diagnostics.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": "BIMCRAFT_DRAWING_SKIPPED",
                "message": format!("Skipped BIMCraft detail view (id={id_str}): parent view '{parent_raw}' is not an exported plan/section/elevation."),
                "metrics": { "bimcraft_id": id_str, "category": "detail", "parent": parent_raw }
            }));
            continue;
        };

        let Some(raw_region) = read_crop2(el.get("region")) else {
            skipped_any = true;
            diagnostics.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": "BIMCRAFT_DRAWING_SKIPPED",
                "message": format!("Skipped BIMCraft detail view (id={id_str}) with missing or invalid region."),
                "metrics": { "bimcraft_id": id_str, "category": "detail" }
            }));
            continue;
        };
        let Some(scale) = el
            .get("scale")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v > 0.0)
        else {
            skipped_any = true;
            diagnostics.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": "BIMCRAFT_DRAWING_SKIPPED",
                "message": format!("Skipped BIMCraft detail view (id={id_str}) with missing or non-positive scale."),
                "metrics": { "bimcraft_id": id_str, "category": "detail" }
            }));
            continue;
        };

        let shift_in_parent = |p: [f64; 2]| match parent.frame {
            ViewFrameKind::Plan => [p[0] - origin_shift[0], p[1] - origin_shift[1]],
            ViewFrameKind::Section => [p[0], p[1] - origin_shift[2]],
            ViewFrameKind::Drafting | ViewFrameKind::Sheet => p,
        };
        let shifted_region = [shift_in_parent(raw_region[0]), shift_in_parent(raw_region[1])];
        let shifted_mark = read_p2(el.get("mark")).map(shift_in_parent);
        let name = el
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(id_str.as_str());
        let number = el
            .get("number")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty());

        let mut obj = Map::new();
        obj.insert("sync_key".to_string(), json!(sync_key));
        obj.insert("kind".to_string(), json!("detail"));
        if let Some(uid) = revit_uid {
            obj.insert("revit".to_string(), json!({ "unique_id": uid }));
        }
        obj.insert("name".to_string(), json!(name));
        match number {
            Some(n) => {
                obj.insert("number".to_string(), json!(n));
            }
            None => {
                obj.insert("number".to_string(), Value::Null);
            }
        }
        obj.insert("parent_view_key".to_string(), json!(parent.sync_key));
        obj.insert("region".to_string(), json!(shifted_region));
        match shifted_mark {
            Some(m) => {
                obj.insert("mark".to_string(), json!(m));
            }
            None => {
                obj.insert("mark".to_string(), Value::Null);
            }
        }
        obj.insert("scale".to_string(), json!(scale));

        if emitted_keys.insert(sync_key.clone()) {
            views_out.push(Value::Object(obj));
        }
        by_guid.insert(
            gh,
            ExportedViewTarget {
                sync_key,
                frame: parent.frame,
            },
        );
    }

    // 5. Emit Drafting views (`category == "drafting"`) in 1:1 view-local mm (never shifted)
    for (id_str, el) in sorted_entries {
        if el.get("category").and_then(Value::as_str) != Some("drafting") {
            continue;
        }
        let raw_guid = el.get("guid").and_then(Value::as_str);
        let guid_hex = raw_guid.and_then(normalize_guid_hex);
        let included = only_ids.is_none_or(|f| f.contains(*id_str))
            || guid_hex
                .as_ref()
                .is_some_and(|h| effective_required_views.contains(h));
        if !included {
            continue;
        }

        let label = format!("drafting id={id_str}");
        let (sync_key, revit_uid) = resolve_export_identity("drafting", raw_guid, &label, sidecar)?;
        let Some(gh) = raw_guid.and_then(normalize_guid_hex) else {
            continue;
        };

        let Some(scale) = el
            .get("scale")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v > 0.0)
        else {
            skipped_any = true;
            diagnostics.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": "BIMCRAFT_DRAWING_SKIPPED",
                "message": format!("Skipped BIMCraft drafting view (id={id_str}) with missing or non-positive scale."),
                "metrics": { "bimcraft_id": id_str, "category": "drafting" }
            }));
            continue;
        };

        let name = el
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(id_str.as_str());
        // Drafting view coordinates are 1:1 view-local mm and NEVER shifted by `origin_shift`.
        let crop = read_crop2(el.get("crop"));
        let number = el
            .get("number")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let mut obj = Map::new();
        obj.insert("sync_key".to_string(), json!(sync_key));
        obj.insert("kind".to_string(), json!("drafting"));
        if let Some(uid) = revit_uid {
            obj.insert("revit".to_string(), json!({ "unique_id": uid }));
        }
        obj.insert("name".to_string(), json!(name));
        obj.insert("scale".to_string(), json!(scale));
        // Carry optional BIMCraft `crop` and `number` under `extensions` so exported IR strictly
        // satisfies `schema/scene-ir.v0.4.json` (`additionalProperties: false` on `drafting`)
        // while round-tripping losslessly.
        let mut ext = Map::new();
        if let Some(c) = crop {
            ext.insert("crop".to_string(), json!(c));
        }
        if let Some(num) = number {
            ext.insert("number".to_string(), json!(num));
        }
        if !ext.is_empty() {
            obj.insert("extensions".to_string(), Value::Object(ext));
        }

        if emitted_keys.insert(sync_key.clone()) {
            views_out.push(Value::Object(obj));
        }
        by_guid.insert(
            gh,
            ExportedViewTarget {
                sync_key,
                frame: ViewFrameKind::Drafting,
            },
        );
    }

    // 6. Emit Sheet views (`category == "sheet"`)
    for (id_str, el) in sorted_entries {
        if el.get("category").and_then(Value::as_str) != Some("sheet") {
            continue;
        }
        let raw_guid = el.get("guid").and_then(Value::as_str);
        let guid_hex = raw_guid.and_then(normalize_guid_hex);
        let included = only_ids.is_none_or(|f| f.contains(*id_str))
            || guid_hex
                .as_ref()
                .is_some_and(|h| effective_required_views.contains(h));
        if !included {
            continue;
        }
        let tb_ann = guid_hex
            .as_ref()
            .and_then(|h| title_blocks_by_sheet.get(h).copied());
        match extract_sheet(
            id_str,
            el,
            root,
            guid_to_name,
            tb_ann,
            sidecar,
            diagnostics,
        )? {
            Some((sheet_val, target)) => {
                if let Some(gh) = guid_hex {
                    if emitted_keys.insert(target.sync_key.clone()) {
                        views_out.push(sheet_val);
                    }
                    by_guid.insert(gh, target);
                }
            }
            None => {
                skipped_any = true;
            }
        }
    }

    Ok(ViewExportOutput {
        views: views_out,
        by_guid_and_ceiling,
        by_guid,
        skipped_any,
    })
}
