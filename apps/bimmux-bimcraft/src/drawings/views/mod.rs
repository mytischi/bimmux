//! BIMCraft `PlanView` / `Level` primary plans / `Section` / `Elevation` / `DetailView` / `Sheet`
//! <-> IR v0.4 `drawings.views[]`.
//!
//! - Primary floor and ceiling plans ALWAYS use the level's GUID:
//!   `bimcraft/floor_plan/<level_32hex>` / `bimcraft/ceiling_plan/<level_32hex>`.
//! - Non-primary `PlanView` records use their own GUID.
//! - `Section` and `Elevation` records map to `kind: "section"` / `kind: "elevation"` with Spec §3 coordinates.
//! - `DetailView` records map to `kind: "detail"` in their parent view's frame (`Plan` or `Section`).
//! - `Sheet` records map to `kind: "sheet"` in paper mm (`ViewFrameKind::Sheet`, never shifted/rotated).
//! - `DraftingView` records (`category: "drafting"`) map to `kind: "drafting"` in 1:1 view-local mm
//!   (`ViewFrameKind::Drafting`, never shifted/rotated by `coord_system`).

mod apply;
mod apply_non_plan;
mod export;

pub use apply::apply_views;
pub use export::extract_views;

use crate::drawings::identity::{
    deterministic_drawing_guid, normalize_guid_hex, parse_bimcraft_drawing_key, same_guid,
    DrawingSidecar,
};
use crate::drawings::{pts2_close_mm, CoordXform};
use crate::guids::GuidIndex;
use crate::json_mut::object_mut;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};

/// Coordinate frame class of a drawing view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewFrameKind {
    Plan,
    Section,
    Drafting,
    Sheet,
}

/// Exported view lookup target used by drawing items.
#[derive(Clone, Debug)]
pub struct ExportedViewTarget {
    pub sync_key: String,
    pub frame: ViewFrameKind,
}

/// Resolved BIMCraft view target after writing `drawings.views[]`, used by drawing items.
#[derive(Clone, Debug)]
pub struct WrittenViewTarget {
    /// Primary GUID written into `item.view` (Level GUID for implicit primary plan, PlanView GUID,
    /// Section/Elevation GUID, DetailView GUID, or Sheet GUID).
    pub bimc_view_guid: String,
    /// Optional alternate GUID that refers to the same logical view (e.g. Level GUID when a primary PlanView exists).
    pub alt_bimc_view_guid: Option<String>,
    /// Owning Level GUID for Plan views (primary, non-primary, or plan-detail); `None` for Section/Elevation/Sheet views.
    pub level_guid: Option<String>,
    /// True when `bimc_view_guid` refers to an explicit `PlanView` or `DetailView` record rather than an implicit `Level`.
    pub is_explicit_planview: bool,
    /// True when this target is a `DetailView` (cannot be parent of another `DetailView` in BIMCraft).
    pub is_detail: bool,
    pub ceiling: bool,
    pub frame: ViewFrameKind,
}

impl WrittenViewTarget {
    /// Whether an existing BIMCraft item's `(view, ceiling)` already points to this logical view.
    pub fn matches_bimc_view(&self, cur_view_guid: &str, cur_ceiling: bool) -> bool {
        if matches!(
            self.frame,
            ViewFrameKind::Section | ViewFrameKind::Drafting | ViewFrameKind::Sheet
        ) {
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

pub(super) fn read_p2(val: Option<&Value>) -> Option<[f64; 2]> {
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

pub(super) fn read_crop2(val: Option<&Value>) -> Option<[[f64; 2]; 2]> {
    let arr = val?.as_array()?;
    if arr.len() != 2 {
        return None;
    }
    Some([read_p2(Some(&arr[0]))?, read_p2(Some(&arr[1]))?])
}

pub(super) fn read_graphics_scale(el: &Value) -> Option<f64> {
    el.get("graphics")
        .and_then(|g| g.get("scale"))
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0)
}

pub(super) fn read_crop_visible(el: &Value) -> bool {
    el.get("crop_visible").and_then(Value::as_bool).unwrap_or(true)
}

pub(super) fn shift_crop_for_export(crop: [[f64; 2]; 2], origin_shift: [f64; 3]) -> [[f64; 2]; 2] {
    [
        [crop[0][0] - origin_shift[0], crop[0][1] - origin_shift[1]],
        [crop[1][0] - origin_shift[0], crop[1][1] - origin_shift[1]],
    ]
}

pub(super) fn crop2_approx_eq(a: [[f64; 2]; 2], b: [[f64; 2]; 2], tol_mm: f64) -> bool {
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

pub(super) fn find_primary_planview_id(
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

pub(super) fn patch_graphics_scale(rec: &mut Map<String, Value>, incoming: Option<&Value>) {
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

pub(super) fn untransform_plan_crop(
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
    /// Sync keys of views intentionally skipped as unsupported in BIMCraft,
    /// so items and viewports referencing them emit `BIMCRAFT_DRAWING_UNSUPPORTED`.
    pub unsupported_view_keys: HashSet<String>,
    /// Drafting view sync keys whose `crop` came explicitly from IR or a native `--base` BIMCraft
    /// record and must therefore NOT be replaced with an auto-computed content crop on viewport placement.
    pub explicit_crop_drafting_keys: HashSet<String>,
    pub written: usize,
    pub updated: usize,
    pub touched_keys: HashSet<String>,
    /// True if any view failed, was skipped, or was an unsupported kind (blocks `--prune-drawings`).
    pub had_failure: bool,
}

/// Materialize an explicit primary ceiling `PlanView` on demand when a viewport, detail, or
/// annotation symbol targets an implicit primary ceiling plan (since BIMCraft `Viewport`,
/// `DetailView`, and `Annotation` have no `ceiling` flag and require a distinct `PlanView` GUID).
pub fn materialize_primary_ceiling_planview(
    view_key: &str,
    target: &WrittenViewTarget,
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    source_id: &str,
    guid_index: &GuidIndex,
) -> Option<WrittenViewTarget> {
    let lvl_guid = target.level_guid.as_deref()?;
    if let Some((_, existing_pv_guid)) = find_primary_planview_id(project, lvl_guid, true) {
        return Some(WrittenViewTarget {
            bimc_view_guid: existing_pv_guid,
            alt_bimc_view_guid: Some(lvl_guid.to_string()),
            level_guid: Some(lvl_guid.to_string()),
            is_explicit_planview: true,
            is_detail: false,
            ceiling: true,
            frame: ViewFrameKind::Plan,
        });
    }
    let lvl_id = find_element_id_by_guid(project, lvl_guid)?;
    let lvl_name = project
        .get("elements")
        .and_then(|e| e.get(&lvl_id))
        .and_then(|l| l.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("Level 1")
        .to_string();
    let (level_names, used_view_names) = collect_existing_names(project);
    let desired = format!("{lvl_name} (Ceiling)");
    let (resolved_name, _) = resolve_unique_view_name(
        &desired,
        ViewNameKind::PrimaryCeiling,
        Some(lvl_name.as_str()),
        None,
        &level_names,
        &used_view_names,
    );
    let pv_guid =
        guid_index.claim_generated("planview", &format!("{source_id}:{view_key}:primary_ceiling"));
    let pv_id = alloc_fresh_element_id(project, next_id);
    let mut rec = Map::new();
    rec.insert("guid".to_string(), json!(pv_guid));
    rec.insert("category".to_string(), json!("planview"));
    rec.insert("level".to_string(), json!(lvl_guid));
    rec.insert("parent".to_string(), json!(lvl_guid));
    rec.insert("name".to_string(), json!(resolved_name));
    rec.insert("primary".to_string(), json!(true));
    rec.insert("ceiling".to_string(), json!(true));
    object_mut(project, "elements").insert(pv_id, Value::Object(rec));
    Some(WrittenViewTarget {
        bimc_view_guid: pv_guid,
        alt_bimc_view_guid: Some(lvl_guid.to_string()),
        level_guid: Some(lvl_guid.to_string()),
        is_explicit_planview: true,
        is_detail: false,
        ceiling: true,
        frame: ViewFrameKind::Plan,
    })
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

pub(super) fn resolve_level_guid_for_view(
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
    "drafting",
    "view3d",
    "schedule",
    "panelschedule",
    "rebardetail",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ViewNameKind {
    PrimaryFloor,
    PrimaryCeiling,
    NonPrimaryPlan,
    Section,
    Elevation,
    Detail,
    Drafting,
}

pub(super) fn collect_existing_names(project: &Map<String, Value>) -> (HashSet<String>, HashMap<String, String>) {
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
pub(super) fn resolve_unique_view_name(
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

pub(super) fn register_view_name(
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

/// Normalize an incoming IR view `number`, treating empty/whitespace strings and
/// Revit unplaced-view dash placeholders (`"-"`, `"---"`, etc.) as `None`.
pub(super) fn sanitize_view_number(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() || trimmed.chars().all(|c| c == '-' || c == '—' || c == '–') {
        return None;
    }
    Some(trimmed.to_string())
}

pub(super) fn collect_existing_section_and_elevation_numbers(
    project: &Map<String, Value>,
) -> (HashMap<String, String>, HashMap<String, String>) {
    let mut section_numbers: HashMap<String, String> = HashMap::new();
    let mut elevation_numbers: HashMap<String, String> = HashMap::new();
    if let Some(elems) = project.get("elements").and_then(Value::as_object) {
        for (id_s, el) in elems {
            let cat = el.get("category").and_then(Value::as_str).unwrap_or("");
            let Some(num) = el
                .get("number")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            if cat == "section" {
                section_numbers
                    .entry(num.to_string())
                    .or_insert_with(|| id_s.clone());
            } else if cat == "elevation" {
                elevation_numbers
                    .entry(num.to_string())
                    .or_insert_with(|| id_s.clone());
            }
        }
    }
    (section_numbers, elevation_numbers)
}

pub(super) fn register_view_number(
    used_numbers: &mut HashMap<String, String>,
    id_str: &str,
    old_number: Option<&str>,
    new_number: Option<&str>,
) {
    if let Some(old) = old_number {
        if new_number != Some(old)
            && used_numbers.get(old).is_some_and(|owner| owner == id_str)
        {
            used_numbers.remove(old);
        }
    }
    if let Some(new) = new_number {
        used_numbers.insert(new.to_string(), id_str.to_string());
    }
}

pub(super) fn emit_view_renamed_diagnostic(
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
