//! BIMCraft `PlanView` / `Level` primary plans / `Section` <-> IR v0.4 `drawings.views[]`.
//!
//! - Primary floor and ceiling plans ALWAYS use the level's GUID:
//!   `bimcraft/floor_plan/<level_32hex>` / `bimcraft/ceiling_plan/<level_32hex>`.
//! - Non-primary `PlanView` records use their own GUID.
//! - `Section` records map to `kind: "section"` with Spec §3 coordinates.

use crate::drawings::identity::{
    deterministic_drawing_guid, normalize_guid_hex, parse_bimcraft_drawing_key,
    resolve_export_identity, same_guid, DrawingSidecar,
};
use crate::drawings::{pts2_close_mm, CoordXform, COORD_TOL_MM};
use crate::guids::GuidIndex;
use crate::json_mut::object_mut;
use bimmux_ir::errors::CliError;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Coordinate frame class of a Phase 1 drawing view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewFrameKind {
    Plan,
    Section,
}

/// Exported view lookup target used by Phase 1 items (`text`, `line`, `region`).
#[derive(Clone, Debug)]
pub struct ExportedViewTarget {
    pub sync_key: String,
    pub frame: ViewFrameKind,
}

/// Resolved BIMCraft view target after writing `drawings.views[]`, used by drawing items.
#[derive(Clone, Debug)]
pub struct WrittenViewTarget {
    /// Primary GUID written into `item.view` (Level GUID for implicit primary plan, PlanView GUID, or Section GUID).
    pub bimc_view_guid: String,
    /// Optional alternate GUID that refers to the same logical view (e.g. Level GUID when a primary PlanView exists).
    pub alt_bimc_view_guid: Option<String>,
    /// Owning Level GUID for Plan views (primary or non-primary); `None` for Section views.
    pub level_guid: Option<String>,
    /// True when `bimc_view_guid` refers to an explicit `PlanView` record rather than a `Level` or `Section`.
    pub is_explicit_planview: bool,
    pub ceiling: bool,
    pub frame: ViewFrameKind,
}

impl WrittenViewTarget {
    /// Whether an existing BIMCraft item's `(view, ceiling)` already points to this logical view.
    pub fn matches_bimc_view(&self, cur_view_guid: &str, cur_ceiling: bool) -> bool {
        if self.frame == ViewFrameKind::Section {
            return same_guid(cur_view_guid, &self.bimc_view_guid);
        }
        if cur_ceiling != self.ceiling {
            return false;
        }
        same_guid(cur_view_guid, &self.bimc_view_guid)
            || self
                .alt_bimc_view_guid
                .as_deref()
                .is_some_and(|alt| same_guid(cur_view_guid, alt))
    }
}

/// Level metadata extracted from BIMCraft `elements` for view export.
#[derive(Clone, Debug)]
pub struct LevelMeta {
    pub guid: String,
    pub name: String,
    pub crop: Option<[[f64; 2]; 2]>,
    pub crop_visible: bool,
    pub scale: Option<f64>,
}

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

fn read_crop2(val: Option<&Value>) -> Option<[[f64; 2]; 2]> {
    let arr = val?.as_array()?;
    if arr.len() != 2 {
        return None;
    }
    Some([read_p2(Some(&arr[0]))?, read_p2(Some(&arr[1]))?])
}

fn read_graphics_scale(el: &Value) -> Option<f64> {
    el.get("graphics")
        .and_then(|g| g.get("scale"))
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0)
}

fn read_crop_visible(el: &Value) -> bool {
    el.get("crop_visible").and_then(Value::as_bool).unwrap_or(true)
}

fn shift_crop_for_export(crop: [[f64; 2]; 2], origin_shift: [f64; 3]) -> [[f64; 2]; 2] {
    [
        [crop[0][0] - origin_shift[0], crop[0][1] - origin_shift[1]],
        [crop[1][0] - origin_shift[0], crop[1][1] - origin_shift[1]],
    ]
}

fn crop2_approx_eq(a: [[f64; 2]; 2], b: [[f64; 2]; 2], tol_mm: f64) -> bool {
    pts2_close_mm(a[0], b[0], tol_mm) && pts2_close_mm(a[1], b[1], tol_mm)
}

/// Export result for Phase 1 views (`floor_plan`, `ceiling_plan`, `section`).
pub struct ViewExportOutput {
    pub views: Vec<Value>,
    /// Lookup by `(normalized_guid_hex, ceiling)` -> exported view target.
    pub by_guid_and_ceiling: HashMap<(String, bool), ExportedViewTarget>,
    /// Lookup by `normalized_guid_hex` (for sections & explicit planviews).
    pub by_guid: HashMap<String, ExportedViewTarget>,
    /// True if any PlanView or Section record was skipped/degraded during export (forces `complete = false`).
    pub skipped_any: bool,
}

impl ViewExportOutput {
    pub fn resolve_item_view(&self, view_guid: &str, ceiling: bool) -> Option<&ExportedViewTarget> {
        let hex = normalize_guid_hex(view_guid)?;
        self.by_guid_and_ceiling
            .get(&(hex.clone(), ceiling))
            .or_else(|| self.by_guid.get(&hex))
    }
}

/// Extract Phase 1 views (`floor_plan`, `ceiling_plan`, `section`) from a BIMCraft project.
///
/// `used_plan_levels` holds `(level_guid_hex, ceiling)` pairs referenced by included Phase 1 items;
/// `required_view_guids` holds explicit `PlanView` or `Section` GUIDs referenced by included items
/// (so `--only-ids` always pulls in the owning view and its parent chain).
#[allow(clippy::too_many_arguments)]
pub fn extract_views(
    sorted_entries: &[(&String, &Value)],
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

    // Transitively expand required view GUIDs across non-primary PlanView `parent` chains
    // so `--only-ids` on a child dependent view or an item inside it always pulls its ancestor views.
    let mut effective_required_views: HashSet<String> = required_view_guids.clone();
    let mut pv_parent_map: HashMap<String, String> = HashMap::new();
    for (id_str, el) in sorted_entries {
        if el.get("category").and_then(Value::as_str) != Some("planview") {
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
            pv_parent_map.insert(gh, phex);
        }
    }
    if only_ids.is_some() {
        let mut frontier: Vec<String> = effective_required_views.iter().cloned().collect();
        while let Some(cur) = frontier.pop() {
            if let Some(parent) = pv_parent_map.get(&cur) {
                if effective_required_views.insert(parent.clone()) {
                    frontier.push(parent.clone());
                }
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

    // Any level primary plan referenced as a parent of a dependent PlanView must also be emitted
    let mut needed_primary_plans: HashSet<(String, bool)> = used_plan_levels.clone();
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

    // 3. Emit Section views (`category == "section"`)
    for (id_str, el) in sorted_entries {
        if el.get("category").and_then(Value::as_str) != Some("section") {
            continue;
        }
        let raw_guid = el.get("guid").and_then(Value::as_str);
        let guid_hex = raw_guid.and_then(normalize_guid_hex);
        let included = only_ids.is_none_or(|f| f.contains(*id_str))
            || guid_hex.as_ref().is_some_and(|h| required_view_guids.contains(h));
        if !included {
            continue;
        }

        let label = format!("section id={id_str}");
        let (sync_key, revit_uid) = resolve_export_identity("section", raw_guid, &label, sidecar)?;
        let Some(gh) = raw_guid.and_then(normalize_guid_hex) else {
            continue;
        };

        let (Some(start), Some(end)) = (read_p2(el.get("start")), read_p2(el.get("end"))) else {
            skipped_any = true;
            diagnostics.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": "BIMCRAFT_DRAWING_SKIPPED",
                "message": format!("Skipped BIMCraft section (id={id_str}) with missing start/end."),
                "metrics": { "bimcraft_id": id_str, "category": "section" }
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
        let z_range = read_p2(el.get("crop")).map(|[z0, z1]| [z0 - origin_shift[2], z1 - origin_shift[2]]);
        let scale = read_graphics_scale(el);
        let crop_visible = read_crop_visible(el);

        let mut obj = Map::new();
        obj.insert("sync_key".to_string(), json!(sync_key));
        obj.insert("kind".to_string(), json!("section"));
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

    Ok(ViewExportOutput {
        views: views_out,
        by_guid_and_ceiling,
        by_guid,
        skipped_any,
    })
}

/// Helper to allocate a fresh numeric element ID not colliding with `elements` or `library`.
pub fn alloc_fresh_element_id(project: &Map<String, Value>, next_id: &mut u64) -> String {
    loop {
        let id_s = next_id.to_string();
        let in_el = project
            .get("elements")
            .and_then(Value::as_object)
            .is_some_and(|m| m.contains_key(&id_s));
        let in_lib = project
            .get("library")
            .and_then(Value::as_object)
            .is_some_and(|m| m.contains_key(&id_s));
        if !in_el && !in_lib {
            break;
        }
        *next_id += 1;
    }
    let id_s = next_id.to_string();
    *next_id += 1;
    id_s
}

/// Find an existing element ID in `project.elements` matching `guid` (normalized UUID comparison).
pub fn find_element_id_by_guid(project: &Map<String, Value>, guid: &str) -> Option<String> {
    let elems = project.get("elements").and_then(Value::as_object)?;
    for (id_s, el) in elems {
        if let Some(g) = el.get("guid").and_then(Value::as_str) {
            if same_guid(g, guid) {
                return Some(id_s.clone());
            }
        }
    }
    None
}

fn find_primary_planview_id(
    project: &Map<String, Value>,
    level_guid: &str,
    ceiling: bool,
) -> Option<(String, String)> {
    let elems = project.get("elements").and_then(Value::as_object)?;
    for (id_s, el) in elems {
        if el.get("category").and_then(Value::as_str) != Some("planview") {
            continue;
        }
        if el.get("primary").and_then(Value::as_bool) != Some(true) {
            continue;
        }
        if el.get("ceiling").and_then(Value::as_bool).unwrap_or(false) != ceiling {
            continue;
        }
        let lvl = el.get("level").and_then(Value::as_str).unwrap_or("");
        if same_guid(lvl, level_guid) {
            let g = el.get("guid").and_then(Value::as_str).unwrap_or("").to_string();
            return Some((id_s.clone(), g));
        }
    }
    None
}

fn patch_graphics_scale(rec: &mut Map<String, Value>, incoming: Option<&Value>) {
    match incoming {
        None => {}
        Some(Value::Null) => {
            if let Some(g) = rec.get_mut("graphics").and_then(Value::as_object_mut) {
                g.remove("scale");
                if g.is_empty() {
                    rec.remove("graphics");
                }
            }
        }
        Some(v) => {
            if let Some(s) = v.as_f64().filter(|x| x.is_finite() && *x > 0.0) {
                let cur = rec
                    .get("graphics")
                    .and_then(|g| g.get("scale"))
                    .and_then(Value::as_f64);
                if cur.is_none_or(|c| (c - s).abs() > 1e-6) {
                    object_mut(rec, "graphics").insert("scale".to_string(), json!(s));
                }
            }
        }
    }
}

fn untransform_plan_crop(
    crop: [[f64; 2]; 2],
    xform: &CoordXform,
    unit_scale: f64,
) -> [[f64; 2]; 2] {
    let corners = [
        [crop[0][0] * unit_scale, crop[0][1] * unit_scale],
        [crop[1][0] * unit_scale, crop[0][1] * unit_scale],
        [crop[1][0] * unit_scale, crop[1][1] * unit_scale],
        [crop[0][0] * unit_scale, crop[1][1] * unit_scale],
    ];
    let mut mn = [f64::INFINITY, f64::INFINITY];
    let mut mx = [f64::NEG_INFINITY, f64::NEG_INFINITY];
    for c in corners {
        let p = xform.untransform_plan_p2(c);
        mn[0] = mn[0].min(p[0]);
        mn[1] = mn[1].min(p[1]);
        mx[0] = mx[0].max(p[0]);
        mx[1] = mx[1].max(p[1]);
    }
    [mn, mx]
}

/// Output from applying IR v0.4 `drawings.views[]` to a BIMCraft project.
pub struct AppliedViews {
    pub by_sync_key: HashMap<String, WrittenViewTarget>,
    pub written: usize,
    pub updated: usize,
    pub touched_keys: HashSet<String>,
    /// True if any view failed, was skipped, or was an unsupported Phase 2 kind (blocks `--prune-drawings`).
    pub had_failure: bool,
}

/// Resolve an existing BIMCraft record ID for a drawing object using Spec §4 match order:
/// 1. `bimcraft/<kind>/<32hex>` embedded GUID
/// 2. Sidecar entry by `sync_key`
/// 3. Sidecar entry by `revit.unique_id`
/// 4. Deterministic GUID from `(source_id, sync_key)` (recovers cleanly if sidecar was lost)
pub fn resolve_drawing_slot(
    project: &Map<String, Value>,
    sync_key: &str,
    revit_uid: Option<&str>,
    source_id: &str,
    base_sidecar: Option<&DrawingSidecar>,
    guid_index: &GuidIndex,
) -> (Option<String>, String) {
    // 1. Embedded GUID from bimcraft/ key
    if let Some((_, uuid)) = parse_bimcraft_drawing_key(sync_key) {
        if let Some(id_s) = find_element_id_by_guid(project, &uuid) {
            return (Some(id_s), uuid);
        }
        // Not in base; keep its exact UUID if unclaimed
        let g = if guid_index.claim(&uuid) {
            uuid
        } else {
            guid_index.claim_generated("drawing", &format!("{source_id}:{sync_key}"))
        };
        return (None, g);
    }

    // 2. Sidecar by sync_key
    if let Some(entry) = base_sidecar.and_then(|sc| sc.get_by_sync_key(sync_key)) {
        if let Some(id_s) = find_element_id_by_guid(project, &entry.bimc_guid) {
            return (Some(id_s), entry.bimc_guid.clone());
        }
    }

    // 3. Sidecar by revit.unique_id
    if let Some(uid) = revit_uid {
        if let Some((_, entry)) = base_sidecar.and_then(|sc| sc.find_by_revit_uid(uid)) {
            if let Some(id_s) = find_element_id_by_guid(project, &entry.bimc_guid) {
                return (Some(id_s), entry.bimc_guid.clone());
            }
        }
    }

    // 4. Deterministic GUID fallback
    let det = deterministic_drawing_guid(source_id, sync_key);
    if let Some(id_s) = find_element_id_by_guid(project, &det) {
        return (Some(id_s), det);
    }

    let g = if guid_index.claim(&det) {
        det
    } else {
        guid_index.claim_generated("drawing", &format!("{source_id}:{sync_key}"))
    };
    (None, g)
}

fn resolve_level_guid_for_view(
    project: &Map<String, Value>,
    level_guid_by_name: &HashMap<String, (String, f64)>,
    level_guid_by_sync_key: &HashMap<String, String>,
    view: &Map<String, Value>,
    sync_key: &str,
) -> Option<String> {
    if let Some((_, uuid)) = parse_bimcraft_drawing_key(sync_key) {
        if find_element_id_by_guid(project, &uuid).is_some_and(|id| {
            project
                .get("elements")
                .and_then(|e| e.get(&id))
                .and_then(|v| v.get("category"))
                .and_then(Value::as_str)
                == Some("level")
        }) {
            return Some(uuid);
        }
    }
    if let Some(lvl_ref) = view.get("level").and_then(Value::as_str) {
        if let Some((g, _)) = level_guid_by_name.get(lvl_ref) {
            return Some(g.clone());
        }
        if let Some(g) = level_guid_by_sync_key.get(lvl_ref) {
            return Some(g.clone());
        }
    }
    None
}

/// BIMCraft element categories whose `name` shares the global `view_names` uniqueness namespace
/// enforced by `Model::check()`.
const BIMC_NAMED_VIEW_CATEGORIES: &[&str] = &[
    "planview",
    "section",
    "elevation",
    "detail",
    "view3d",
    "schedule",
    "panelschedule",
    "rebardetail",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ViewNameKind {
    PrimaryFloor,
    PrimaryCeiling,
    NonPrimaryPlan,
    Section,
}

fn collect_existing_names(project: &Map<String, Value>) -> (HashSet<String>, HashMap<String, String>) {
    let mut level_names: HashSet<String> = HashSet::new();
    let mut used_view_names: HashMap<String, String> = HashMap::new();
    if let Some(elems) = project.get("elements").and_then(Value::as_object) {
        for (id_s, el) in elems {
            let cat = el.get("category").and_then(Value::as_str).unwrap_or("");
            let Some(name) = el.get("name").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) else {
                continue;
            };
            if cat == "level" {
                level_names.insert(name.to_string());
            } else if BIMC_NAMED_VIEW_CATEGORIES.contains(&cat) {
                used_view_names
                    .entry(name.to_string())
                    .or_insert_with(|| id_s.clone());
            }
        }
    }
    (level_names, used_view_names)
}

/// Resolve a BIMCraft-valid view name that satisfies `Model::check()`:
/// - Non-empty after trimming.
/// - Unique across all named views in `project.elements` (`view_names`).
/// - Does not collide with any `Level` name unless this is a primary `PlanView` taking its own level's name.
///
/// Returns `(resolved_name, was_renamed)`.
fn resolve_unique_view_name(
    desired: &str,
    name_kind: ViewNameKind,
    own_level_name: Option<&str>,
    self_id: Option<&str>,
    level_names: &HashSet<String>,
    used_view_names: &HashMap<String, String>,
) -> (String, bool) {
    let is_available = |candidate: &str| -> bool {
        if candidate.trim().is_empty() {
            return false;
        }
        let owned_by_other = used_view_names
            .get(candidate)
            .is_some_and(|owner| self_id.is_none_or(|sid| owner != sid));
        if owned_by_other {
            return false;
        }
        if level_names.contains(candidate) && own_level_name != Some(candidate) {
            return false;
        }
        true
    };

    if is_available(desired) {
        return (desired.to_string(), false);
    }

    if name_kind == ViewNameKind::PrimaryCeiling {
        let ceiling_candidate = format!("{desired} (Ceiling)");
        if is_available(&ceiling_candidate) {
            return (ceiling_candidate, true);
        }
    }

    let mut suffix = 2usize;
    loop {
        let candidate = format!("{desired} ({suffix})");
        if is_available(&candidate) {
            return (candidate, true);
        }
        suffix += 1;
    }
}

fn register_view_name(
    used_view_names: &mut HashMap<String, String>,
    id_str: &str,
    old_name: Option<&str>,
    new_name: &str,
) {
    if let Some(old) = old_name {
        if old != new_name
            && used_view_names
                .get(old)
                .is_some_and(|owner| owner == id_str)
        {
            used_view_names.remove(old);
        }
    }
    used_view_names.insert(new_name.to_string(), id_str.to_string());
}

fn emit_view_renamed_diagnostic(
    diagnostics: &mut Vec<Value>,
    sync_key: &str,
    kind: &str,
    original_name: &str,
    resolved_name: &str,
) {
    diagnostics.push(json!({
        "filter": "bimmux-bimcraft",
        "level": "warn",
        "code": "BIMCRAFT_DRAWING_VIEW_RENAMED",
        "message": format!(
            "Renamed view '{sync_key}' from '{original_name}' to '{resolved_name}' to satisfy BIMCraft view name uniqueness."
        ),
        "metrics": {
            "sync_key": sync_key,
            "kind": kind,
            "original_name": original_name,
            "resolved_name": resolved_name
        }
    }));
}

/// Apply IR v0.4 `drawings.views[]` to `project`, returning the view lookup table for items.
#[allow(clippy::too_many_arguments)]
pub fn apply_views(
    ir_views: &[Value],
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    level_guid_by_name: &HashMap<String, (String, f64)>,
    level_guid_by_sync_key: &HashMap<String, String>,
    source_id: &str,
    base_sidecar: Option<&DrawingSidecar>,
    out_sidecar: &mut DrawingSidecar,
    guid_index: &GuidIndex,
    xform: &CoordXform,
    unit_scale: f64,
    diagnostics: &mut Vec<Value>,
) -> Result<AppliedViews, CliError> {
    let mut by_sync_key: HashMap<String, WrittenViewTarget> = HashMap::new();
    let mut written = 0usize;
    let mut updated = 0usize;
    let mut touched_keys: HashSet<String> = HashSet::new();
    let mut had_failure = false;

    let (level_names, mut used_view_names) = collect_existing_names(project);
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
            "section" => {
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
                    if base_cat != "section" {
                        return Err(CliError::validation(
                            "DRAWING_KIND_CONFLICT",
                            format!("View '{sync_key}' is 'section' in IR, but matched base BIMCraft record is '{base_cat}'."),
                            "Use a distinct sync_key instead of reusing a record of a different category.",
                            Some(json!({ "sync_key": sync_key, "incoming_kind": "section", "base_kind": base_cat })),
                        ));
                    }
                }

                let line_obj = view.get("line").and_then(Value::as_object);
                let (Some(raw_s), Some(raw_e)) = (
                    read_p2(line_obj.and_then(|l| l.get("start"))),
                    read_p2(line_obj.and_then(|l| l.get("end"))),
                ) else {
                    had_failure = true;
                    diagnostics.push(json!({
                        "filter": "bimmux-bimcraft",
                        "level": "warn",
                        "code": "BIMCRAFT_DRAWING_SKIPPED",
                        "message": format!("Skipped section view '{sync_key}': missing line start/end."),
                        "metrics": { "sync_key": sync_key, "kind": "section" }
                    }));
                    continue;
                };
                let start_mm = xform.untransform_plan_p2([raw_s[0] * unit_scale, raw_s[1] * unit_scale]);
                let end_mm = xform.untransform_plan_p2([raw_e[0] * unit_scale, raw_e[1] * unit_scale]);
                let ir_name = view
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("Section");
                let (resolved_name, was_renamed) = resolve_unique_view_name(
                    ir_name,
                    ViewNameKind::Section,
                    None,
                    existing_id.as_deref(),
                    &level_names,
                    &used_view_names,
                );
                if was_renamed {
                    emit_view_renamed_diagnostic(
                        diagnostics,
                        sync_key,
                        "section",
                        ir_name,
                        &resolved_name,
                    );
                }
                let ir_near = view
                    .get("near")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite() && *v >= 0.0)
                    .map(|v| v * unit_scale);
                let ir_far = view
                    .get("far")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .map(|v| v * unit_scale);
                let ir_z_range = read_p2(view.get("z_range")).map(|[z0, z1]| {
                    [
                        xform.untransform_z(z0 * unit_scale),
                        xform.untransform_z(z1 * unit_scale),
                    ]
                });
                let ir_crop_vis = view.get("crop_visible").and_then(Value::as_bool);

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
                    match view.get("number") {
                        None => {}
                        Some(Value::Null) => {
                            rec.remove("number");
                        }
                        Some(v) => {
                            if let Some(s) = v.as_str().filter(|s| !s.trim().is_empty()) {
                                if base.get("number").and_then(Value::as_str) != Some(s) {
                                    rec.insert("number".to_string(), json!(s));
                                }
                            }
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
                    rec.insert("category".to_string(), json!("section"));
                    rec.insert("name".to_string(), json!(resolved_name));
                    if let Some(num) = view
                        .get("number")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                    {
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
                        level_guid: None,
                        is_explicit_planview: false,
                        ceiling: false,
                        frame: ViewFrameKind::Section,
                    },
                );
                if !sync_key.starts_with("bimcraft/") || revit_uid.is_some() {
                    out_sidecar.upsert(
                        sync_key.to_string(),
                        "section".to_string(),
                        guid,
                        revit_uid,
                        None,
                    );
                }
                touched_keys.insert(sync_key.to_string());
            }
            "elevation" | "detail" | "drafting" | "sheet" => {
                had_failure = true;
                diagnostics.push(json!({
                    "filter": "bimmux-bimcraft",
                    "level": "warn",
                    "code": "BIMCRAFT_DRAWING_UNSUPPORTED",
                    "message": format!("View '{sync_key}' (kind='{kind}') is not supported in Phase 1 BIMCraft write; skipped."),
                    "metrics": { "sync_key": sync_key, "kind": kind }
                }));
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

    Ok(AppliedViews {
        by_sync_key,
        written,
        updated,
        touched_keys,
        had_failure,
    })
}
