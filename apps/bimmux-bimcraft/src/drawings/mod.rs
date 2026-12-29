//! BIMCraft <-> Scene/BIM IR v0.4 2D drawings & annotation types adapter (ARC-214b-1, ARC-215a, ARC-216a).
//!
//! Covers:
//! - Phase 1 views: `floor_plan`, `ceiling_plan`, `section`
//! - Phase 1 items: `text_note`, `detail_line`, `revision_cloud`, `filled_region`
//! - Phase 2a items: `tag`, `spot` (`elevation`/`coordinate`/`slope`), linear/aligned `dimension`
//! - Phase 2b views & items: `elevation`, `detail`, `drafting`, `sheet` + title blocks,
//!   `viewport`, `annotation_symbol`, and sheet-hosted 2D items in paper mm
//! - Top-level `annotation_types[]`: `text`, `line_pattern`, `line_style`, `fill_pattern`, `filled_region`
//! - F2 `coord_system` un-shifting (model elements + model drawings together; sheets/viewports invariant in paper mm)
//! - Full-GUID deterministic keys, sibling sidecar `<project>.bimc.bimmux.json`, surgical `--base` patching,
//!   and safe pruning of sidecar-tracked records.

pub mod dimensions;
pub mod identity;
pub mod lines;
pub mod notes;
pub mod refs;
pub mod regions;
pub mod sheets;
pub mod spots;
pub mod symbols;
pub mod tags;
pub mod types;
pub mod views;

use crate::guids::GuidIndex;
use crate::json_mut::object_mut;
use bimmux_ir::errors::CliError;
use dimensions::{apply_dimension, extract_dimension};
use identity::{normalize_guid_hex, DrawingSidecar};
use lines::{apply_detail_line_or_cloud, extract_detail_line_or_cloud, LineExportOutcome};
use notes::{apply_text_note, extract_text_note};
use refs::{ExportRefIndex, WriteTargetIndex};
use regions::{apply_filled_region, extract_filled_region};
use serde_json::{json, Map, Value};
use sheets::{
    apply_viewport, collect_title_block_annotations, extract_viewport, ViewportPlacementTracker,
};
use spots::{apply_spot, extract_spot};
use std::collections::{HashMap, HashSet};
use symbols::{apply_annotation_symbol, extract_annotation_symbol};
use tags::{apply_tag, extract_tag};
use types::{extract_annotation_types, merge_annotation_types_into_bimc, TypeRefUsage};
use views::{
    alloc_fresh_element_id, apply_views, extract_views, find_element_id_by_guid,
    resolve_drawing_slot, ViewFrameKind,
};

/// Positional comparison tolerance for surgical `--base` patching (Spec §4).
pub const COORD_TOL_MM: f64 = 0.5;
/// Angular comparison tolerance for surgical `--base` patching (Spec §4).
pub const ANGLE_TOL_DEG: f64 = 0.01;

pub fn pts2_close_mm(a: [f64; 2], b: [f64; 2], tol_mm: f64) -> bool {
    (a[0] - b[0]).hypot(a[1] - b[1]) <= tol_mm
}

pub fn angles_close_deg(a: f64, b: f64) -> bool {
    let mut d = (a - b).rem_euclid(360.0);
    if d > 180.0 {
        d -= 360.0;
    }
    d.abs() <= ANGLE_TOL_DEG
}

pub fn normalize_newlines(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n")
}

// ---------------------------------------------------------------------------
// F2: Rigid coordinate un-shift (`coord_system` -> BIMCraft internal mm)
// ---------------------------------------------------------------------------

/// Rigid transform from IR coordinates (after `* unit_scale` -> mm) back into BIMCraft internal mm.
///
/// Matches Spec §3:
/// - Plan / 3D XY: `P_bimc.xy = origin_mm.xy + R(rotation_deg) * P_ir_mm.xy`
/// - Z / Section Y: `z_bimc = origin_mm.z + z_ir_mm`
/// - Section X: unchanged (`x_bimc = x_ir_mm`)
#[derive(Clone, Copy, Debug)]
pub struct CoordXform {
    pub origin_mm: [f64; 3],
    pub rotation_deg: f64,
    cos_r: f64,
    sin_r: f64,
}

impl Default for CoordXform {
    fn default() -> Self {
        Self {
            origin_mm: [0.0, 0.0, 0.0],
            rotation_deg: 0.0,
            cos_r: 1.0,
            sin_r: 0.0,
        }
    }
}

impl CoordXform {
    /// Resolve the IR -> BIMCraft internal mm transform from `ir.coord_system` and the project's
    /// `coordinates` (falling back to `ir.extensions.bimcraft_coordinates` when `--base` has none).
    pub fn from_ir_and_project(
        ir_obj: &Map<String, Value>,
        project: &Map<String, Value>,
        unit_scale: f64,
    ) -> Self {
        let Some(cs) = ir_obj.get("coord_system").and_then(Value::as_object) else {
            return Self::default();
        };
        let origin_mode = cs
            .get("origin")
            .and_then(Value::as_str)
            .unwrap_or("internal");

        let read_pt3 = |val: Option<&Value>| -> Option<[f64; 3]> {
            let arr = val?.as_array()?;
            if arr.len() < 3 {
                return None;
            }
            let x = arr[0].as_f64()?;
            let y = arr[1].as_f64()?;
            let z = arr[2].as_f64()?;
            if x.is_finite() && y.is_finite() && z.is_finite() {
                Some([x, y, z])
            } else {
                None
            }
        };

        let coords_src = project.get("coordinates").or_else(|| {
            ir_obj
                .get("extensions")
                .and_then(|x| x.get("bimcraft_coordinates"))
        });

        let base_mm = if origin_mode.eq_ignore_ascii_case("project_base") {
            read_pt3(coords_src.and_then(|c| c.get("base"))).unwrap_or([0.0, 0.0, 0.0])
        } else if origin_mode.eq_ignore_ascii_case("survey") {
            read_pt3(coords_src.and_then(|c| c.get("survey"))).unwrap_or([0.0, 0.0, 0.0])
        } else {
            [0.0, 0.0, 0.0]
        };

        let offset_mm = read_pt3(cs.get("offset"))
            .map(|o| [o[0] * unit_scale, o[1] * unit_scale, o[2] * unit_scale])
            .unwrap_or([0.0, 0.0, 0.0]);

        let rotation_deg = cs
            .get("rotation_deg")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
            .unwrap_or(0.0);

        let (sin_r, cos_r) = if rotation_deg.abs() > 1e-9 {
            rotation_deg.to_radians().sin_cos()
        } else {
            (0.0, 1.0)
        };

        Self {
            origin_mm: [
                base_mm[0] + offset_mm[0],
                base_mm[1] + offset_mm[1],
                base_mm[2] + offset_mm[2],
            ],
            rotation_deg,
            cos_r,
            sin_r,
        }
    }

    pub fn is_identity(&self) -> bool {
        self.origin_mm[0].abs() <= 1e-9
            && self.origin_mm[1].abs() <= 1e-9
            && self.origin_mm[2].abs() <= 1e-9
            && self.rotation_deg.abs() <= 1e-9
    }

    pub fn untransform_plan_p2(&self, p_mm: [f64; 2]) -> [f64; 2] {
        if self.is_identity() {
            return p_mm;
        }
        let rx = p_mm[0] * self.cos_r - p_mm[1] * self.sin_r;
        let ry = p_mm[0] * self.sin_r + p_mm[1] * self.cos_r;
        [self.origin_mm[0] + rx, self.origin_mm[1] + ry]
    }

    pub fn untransform_z(&self, z_mm: f64) -> f64 {
        z_mm + self.origin_mm[2]
    }

    pub fn untransform_p3(&self, p_mm: [f64; 3]) -> [f64; 3] {
        let xy = self.untransform_plan_p2([p_mm[0], p_mm[1]]);
        [xy[0], xy[1], self.untransform_z(p_mm[2])]
    }

    pub fn untransform_view_p2(&self, p_mm: [f64; 2], frame: ViewFrameKind) -> [f64; 2] {
        match frame {
            ViewFrameKind::Plan => self.untransform_plan_p2(p_mm),
            ViewFrameKind::Section => [p_mm[0], self.untransform_z(p_mm[1])],
            ViewFrameKind::Drafting | ViewFrameKind::Sheet => p_mm,
        }
    }

    pub fn rotate_dir2(&self, v: [f64; 2]) -> [f64; 2] {
        if self.rotation_deg.abs() <= 1e-9 {
            return v;
        }
        [
            v[0] * self.cos_r - v[1] * self.sin_r,
            v[0] * self.sin_r + v[1] * self.cos_r,
        ]
    }

    /// Inverse of `rotate_dir2`: maps a BIMCraft-frame direction vector back into the unrotated IR frame.
    pub fn unrotate_dir2(&self, v: [f64; 2]) -> [f64; 2] {
        if self.rotation_deg.abs() <= 1e-9 {
            return v;
        }
        [
            v[0] * self.cos_r + v[1] * self.sin_r,
            -v[0] * self.sin_r + v[1] * self.cos_r,
        ]
    }

    pub fn untransform_view_angle(&self, angle_deg: f64, frame: ViewFrameKind) -> f64 {
        match frame {
            ViewFrameKind::Plan => angle_deg + self.rotation_deg,
            ViewFrameKind::Section | ViewFrameKind::Drafting | ViewFrameKind::Sheet => angle_deg,
        }
    }
}

/// F2: Un-shift all 3D model elements in `ir_elements` from `coord_system` back into
/// BIMCraft internal coordinates (still expressed in IR units so downstream `* unit_scale`
/// stays exact). When `xform.is_identity()`, returns elements unchanged.
pub fn untransform_ir_elements_for_write(
    elements: &[Value],
    unit_scale: f64,
    xform: &CoordXform,
) -> Vec<Value> {
    if xform.is_identity() {
        return elements.to_vec();
    }
    let inv = 1.0 / unit_scale.max(1e-12);
    let xform_pt3_val = |v: &mut Value| {
        if let Some(arr) = v.as_array_mut() {
            if arr.len() >= 3 {
                if let (Some(x), Some(y), Some(z)) =
                    (arr[0].as_f64(), arr[1].as_f64(), arr[2].as_f64())
                {
                    let p = xform.untransform_p3([x * unit_scale, y * unit_scale, z * unit_scale]);
                    arr[0] = json!(p[0] * inv);
                    arr[1] = json!(p[1] * inv);
                    arr[2] = json!(p[2] * inv);
                }
            } else if arr.len() == 2 {
                if let (Some(x), Some(y)) = (arr[0].as_f64(), arr[1].as_f64()) {
                    let p = xform.untransform_plan_p2([x * unit_scale, y * unit_scale]);
                    arr[0] = json!(p[0] * inv);
                    arr[1] = json!(p[1] * inv);
                }
            }
        }
    };
    let xform_curve = |v: &mut Value| {
        if let Some(co) = v.as_object_mut() {
            for k in ["start", "mid", "end"] {
                if let Some(pt) = co.get_mut(k) {
                    xform_pt3_val(pt);
                }
            }
            if let Some(cps) = co.get_mut("control_points").and_then(Value::as_array_mut) {
                for cp in cps {
                    xform_pt3_val(cp);
                }
            }
        }
    };
    let xform_loop = |v: &mut Value| {
        if let Some(arr) = v.as_array_mut() {
            for item in arr {
                if item.is_object() {
                    xform_curve(item);
                } else {
                    xform_pt3_val(item);
                }
            }
        }
    };

    let xform_dir_val = |v: &mut Value| {
        if xform.rotation_deg.abs() <= 1e-9 {
            return;
        }
        if let Some(arr) = v.as_array_mut() {
            if arr.len() >= 2 {
                if let (Some(dx), Some(dy)) = (arr[0].as_f64(), arr[1].as_f64()) {
                    let r = xform.rotate_dir2([dx, dy]);
                    arr[0] = json!(r[0]);
                    arr[1] = json!(r[1]);
                }
            }
        }
    };
    let xform_mesh_verts = |obj: &mut Map<String, Value>| {
        if let Some(verts) = obj
            .get_mut("mesh")
            .and_then(|m| m.get_mut("vertices"))
            .and_then(Value::as_array_mut)
        {
            for v in verts {
                xform_pt3_val(v);
            }
        }
        if let Some(verts) = obj
            .get_mut("geometry_ref")
            .and_then(|g| g.get_mut("fallback_mesh"))
            .and_then(|m| m.get_mut("vertices"))
            .and_then(Value::as_array_mut)
        {
            for v in verts {
                xform_pt3_val(v);
            }
        }
    };
    let xform_split_line_item = |sl: &mut Value| {
        if sl.is_object() {
            xform_curve(sl);
        } else if let Some(pair) = sl.as_array_mut() {
            for pt in pair {
                xform_pt3_val(pt);
            }
        }
    };

    let mut out = elements.to_vec();
    for el in &mut out {
        let Some(obj) = el.as_object_mut() else {
            continue;
        };
        let kind = obj
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        match kind.as_str() {
            "level" => {
                if let Some(elev) = obj.get("elevation").and_then(Value::as_f64) {
                    obj.insert(
                        "elevation".to_string(),
                        json!(xform.untransform_z(elev * unit_scale) * inv),
                    );
                }
            }
            "grid" | "wall" | "beam" | "pipe" | "duct" | "cable_tray" | "conduit"
            | "room_separator" => {
                if let Some(c) = obj.get_mut("curve") {
                    xform_curve(c);
                }
                if let Some(p) = obj.get_mut("profile") {
                    xform_loop(p);
                }
            }
            "floor" | "roof" | "ceiling" | "toposolid" | "property_line" | "mass" | "opening" => {
                if let Some(b) = obj.get_mut("boundary") {
                    xform_loop(b);
                }
                if let Some(ops) = obj.get_mut("openings").and_then(Value::as_array_mut) {
                    for op in ops {
                        if op.is_array() {
                            xform_loop(op);
                        } else if let Some(b) = op.get_mut("boundary") {
                            xform_loop(b);
                        }
                    }
                }
                for key in ["shape_points", "points"] {
                    if let Some(pts) = obj.get_mut(key).and_then(Value::as_array_mut) {
                        for sp in pts {
                            if sp.is_array() {
                                xform_pt3_val(sp);
                            } else if let Some(p) = sp.get_mut("point") {
                                xform_pt3_val(p);
                            }
                        }
                    }
                }
                if let Some(sls) = obj.get_mut("split_lines").and_then(Value::as_array_mut) {
                    for sl in sls {
                        xform_split_line_item(sl);
                    }
                }
                if let Some(sls) = obj
                    .get_mut("extensions")
                    .and_then(|x| x.get_mut("bimcraft_split_lines"))
                    .and_then(Value::as_array_mut)
                {
                    for sl in sls {
                        xform_split_line_item(sl);
                    }
                }
            }
            "column" => {
                if let Some(bp) = obj.get_mut("base_point") {
                    xform_pt3_val(bp);
                }
                if let Some(tp) = obj.get_mut("top_point") {
                    xform_pt3_val(tp);
                }
                if xform.rotation_deg.abs() > 1e-9 {
                    let r = obj.get("rotation_deg").and_then(Value::as_f64).unwrap_or(0.0);
                    obj.insert("rotation_deg".to_string(), json!(r + xform.rotation_deg));
                }
            }
            "room" => {
                if let Some(loc) = obj.get_mut("location") {
                    xform_pt3_val(loc);
                }
                if let Some(pt) = obj.get_mut("point") {
                    xform_pt3_val(pt);
                }
                if let Some(b) = obj.get_mut("boundary") {
                    xform_loop(b);
                }
            }
            "family_instance" | "door" | "window" | "mep_equipment" => {
                if let Some(loc) = obj.get_mut("location") {
                    xform_pt3_val(loc);
                }
                if let Some(pts) = obj.get_mut("adaptive_points").and_then(Value::as_array_mut) {
                    for p in pts {
                        xform_pt3_val(p);
                    }
                }
                if let Some(f) = obj.get_mut("facing") {
                    xform_dir_val(f);
                }
                if let Some(h) = obj.get_mut("hand") {
                    xform_dir_val(h);
                }
                if let Some(hs) = obj
                    .get_mut("extensions")
                    .and_then(|x| x.get_mut("hinge_side"))
                {
                    xform_dir_val(hs);
                }
                if let Some(hf) = obj.get_mut("host_face").and_then(Value::as_object_mut) {
                    if let Some(p) = hf.get_mut("point") {
                        xform_pt3_val(p);
                    }
                    if let Some(n) = hf.get_mut("normal") {
                        xform_dir_val(n);
                    }
                }
                if xform.rotation_deg.abs() > 1e-9 {
                    let r = obj.get("rotation_deg").and_then(Value::as_f64).unwrap_or(0.0);
                    obj.insert("rotation_deg".to_string(), json!(r + xform.rotation_deg));
                }
            }
            "stair" | "ramp" => {
                for k in ["start", "end"] {
                    if let Some(p) = obj.get_mut(k) {
                        xform_pt3_val(p);
                    }
                }
                if let Some(c) = obj.get_mut("curve") {
                    xform_curve(c);
                }
                if xform.rotation_deg.abs() > 1e-9 {
                    if let Some(a) = obj.get("angle_deg").and_then(Value::as_f64) {
                        obj.insert("angle_deg".to_string(), json!(a + xform.rotation_deg));
                    }
                    if let Some(a) = obj.get("angle").and_then(Value::as_f64) {
                        obj.insert("angle".to_string(), json!(a + xform.rotation_deg));
                    }
                }
                if let Some(runs) = obj.get_mut("runs").and_then(Value::as_array_mut) {
                    for run in runs {
                        if let Some(ro) = run.as_object_mut() {
                            for k in ["start", "end"] {
                                if let Some(p) = ro.get_mut(k) {
                                    xform_pt3_val(p);
                                }
                            }
                            if let Some(c) = ro.get_mut("curve") {
                                xform_curve(c);
                            }
                            if let Some(path) = ro.get_mut("path") {
                                xform_loop(path);
                            }
                            if let Some(be) = ro.get("base_elevation").and_then(Value::as_f64) {
                                ro.insert(
                                    "base_elevation".to_string(),
                                    json!(xform.untransform_z(be * unit_scale) * inv),
                                );
                            }
                        }
                    }
                }
                if let Some(landings) = obj.get_mut("landings").and_then(Value::as_array_mut) {
                    for ld in landings {
                        if let Some(lo) = ld.as_object_mut() {
                            if let Some(b) = lo.get_mut("boundary") {
                                xform_loop(b);
                            }
                            if let Some(elev) = lo.get("elevation").and_then(Value::as_f64) {
                                lo.insert(
                                    "elevation".to_string(),
                                    json!(xform.untransform_z(elev * unit_scale) * inv),
                                );
                            }
                        }
                    }
                }
                if let Some(b) = obj.get_mut("boundary") {
                    xform_loop(b);
                }
            }
            "railing" => {
                if let Some(p) = obj.get_mut("path") {
                    xform_loop(p);
                }
            }
            "component_family" => {
                if let Some(loc) = obj.get_mut("location") {
                    xform_pt3_val(loc);
                }
                if xform.rotation_deg.abs() > 1e-9 {
                    let r = obj.get("rotation_deg").and_then(Value::as_f64).unwrap_or(0.0);
                    obj.insert("rotation_deg".to_string(), json!(r + xform.rotation_deg));
                }
                xform_mesh_verts(obj);
            }
            "direct_shape" => {
                xform_mesh_verts(obj);
            }
            _ => {}
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Export: BIMCraft -> IR v0.4 (`annotation_types[]` & `drawings`)
// ---------------------------------------------------------------------------

/// Categories in BIMCraft that are drawing objects not yet transferred in Phase 1 + 2a + 2b (or never transferred).
/// Seeing any of these during `--drawings` export emits a diagnostic and forces `drawings.complete = false`.
const UNSUPPORTED_DRAWING_CATEGORIES: &[&str] = &[
    "detailgroup",
    "repeatingdetail",
    "table",
    "northarrow",
    "schedule",
    "dimension3d",
    "panelschedule",
    "rebardetail",
    "image",
    "picture",
    "callout",
    "legend",
];

pub struct DrawingsExportResult {
    pub annotation_types: Vec<Value>,
    pub drawings_doc: Value,
    pub diagnostics: Vec<Value>,
}

fn resolve_bimc_item_view_guid(
    cat: &str,
    el: &Value,
    ref_index: &ExportRefIndex<'_>,
) -> Option<String> {
    match cat {
        "dimension" => el
            .get("view")
            .and_then(Value::as_str)
            .or_else(|| el.get("level").and_then(Value::as_str))
            .map(str::to_string),
        "tag" => el
            .get("view")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| {
                let host = el.get("host").and_then(Value::as_str)?;
                ref_index.host_level_guid(host)
            }),
        _ => el.get("view").and_then(Value::as_str).map(str::to_string),
    }
}

/// Extract IR v0.4 `annotation_types[]` and `drawings { complete, views[], items[] }`
/// from a BIMCraft project.
#[allow(clippy::too_many_arguments)]
pub fn extract_drawings_doc(
    root: &Map<String, Value>,
    sorted_entries: &[(&String, &Value)],
    exported_elements: &[Value],
    guid_to_name: &HashMap<String, String>,
    origin_shift: [f64; 3],
    only_ids: Option<&HashSet<String>>,
    sidecar: Option<&DrawingSidecar>,
) -> Result<DrawingsExportResult, CliError> {
    let mut diagnostics: Vec<Value> = Vec::new();
    let mut complete = only_ids.is_none();

    let mut ref_index = ExportRefIndex::build(root, sorted_entries, exported_elements, guid_to_name);

    // Collect levels for view lookup
    let mut level_guids: HashSet<String> = HashSet::new();
    for (_, el) in sorted_entries {
        if el.get("category").and_then(Value::as_str) == Some("level") {
            if let Some(hex) = el.get("guid").and_then(Value::as_str).and_then(normalize_guid_hex) {
                level_guids.insert(hex);
            }
        }
    }

    // Collect FORMAT 22 title-block annotations on sheets so `extract_sheet` reads them
    // and `extract_annotation_symbol` skips them (preventing duplicate annotation_symbol output).
    let (title_blocks_by_sheet, consumed_titleblock_ids) =
        collect_title_block_annotations(root, sorted_entries, guid_to_name);

    // Pre-scan included Phase 1 + 2a + 2b items to discover which primary level plans & explicit views they need
    let mut used_plan_levels: HashSet<(String, bool)> = HashSet::new();
    let mut required_view_guids: HashSet<String> = HashSet::new();

    for (id_str, el) in sorted_entries {
        let cat = el
            .get("category")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        let included = only_ids.is_none_or(|f| f.contains(*id_str));
        if !included {
            continue;
        }
        if matches!(
            cat.as_str(),
            "text" | "line" | "region" | "tag" | "spot" | "dimension" | "annotation"
        ) {
            if cat == "annotation" && consumed_titleblock_ids.contains(*id_str) {
                continue;
            }
            if let Some(vguid) = resolve_bimc_item_view_guid(&cat, el, &ref_index) {
                if let Some(vhex) = normalize_guid_hex(&vguid) {
                    let ceiling = el.get("ceiling").and_then(Value::as_bool).unwrap_or(false);
                    if level_guids.contains(&vhex) {
                        used_plan_levels.insert((vhex, ceiling));
                    } else {
                        required_view_guids.insert(vhex);
                    }
                }
            }
        } else if cat == "viewport" {
            if let Some(shex) = el
                .get("sheet")
                .and_then(Value::as_str)
                .and_then(normalize_guid_hex)
            {
                required_view_guids.insert(shex);
            }
            if let Some(vhex) = el
                .get("view")
                .and_then(Value::as_str)
                .and_then(normalize_guid_hex)
            {
                if level_guids.contains(&vhex) {
                    used_plan_levels.insert((vhex, false));
                } else {
                    required_view_guids.insert(vhex);
                }
            }
        } else if UNSUPPORTED_DRAWING_CATEGORIES.contains(&cat.as_str()) {
            complete = false;
            diagnostics.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "info",
                "code": "BIMCRAFT_DRAWING_UNSUPPORTED",
                "message": format!("Drawing record (id={id_str}, category='{cat}') is not transferred in IR v0.4 Phase 2b; drawings.complete set to false."),
                "metrics": { "bimcraft_id": id_str, "category": cat }
            }));
        }
    }

    // Extract views (`floor_plan`, `ceiling_plan`, `section`, `elevation`, `detail`, `sheet`)
    let view_export = extract_views(
        root,
        sorted_entries,
        guid_to_name,
        &title_blocks_by_sheet,
        only_ids,
        &used_plan_levels,
        &required_view_guids,
        origin_shift,
        sidecar,
        &mut diagnostics,
    )?;
    if view_export.skipped_any {
        complete = false;
    }

    // Determine fallback default type names from project (or standard English names)
    let default_text_type = root
        .get("text_types")
        .and_then(Value::as_object)
        .and_then(|m| {
            m.contains_key("2.5mm")
                .then(|| "2.5mm".to_string())
                .or_else(|| m.keys().next().cloned())
        })
        .unwrap_or_else(|| "2.5mm".to_string());
    let default_line_style = root
        .get("line_styles")
        .and_then(Value::as_object)
        .and_then(|m| {
            m.contains_key("Thin Lines")
                .then(|| "Thin Lines".to_string())
                .or_else(|| m.keys().next().cloned())
        })
        .unwrap_or_else(|| "Thin Lines".to_string());
    let default_region_type = root
        .get("region_types")
        .and_then(Value::as_object)
        .and_then(|m| {
            m.contains_key("Solid Black")
                .then(|| "Solid Black".to_string())
                .or_else(|| m.keys().next().cloned())
        })
        .unwrap_or_else(|| "Solid Black".to_string());

    let mut items_out: Vec<Value> = Vec::new();
    let mut usage = TypeRefUsage::default();

    // Pass 1: export unhosted items (`text`, `line`, `region`, `annotation`) and register `detail_line`s in `ref_index`
    for (id_str, el) in sorted_entries {
        if only_ids.is_some_and(|f| !f.contains(*id_str)) {
            continue;
        }
        let cat = el
            .get("category")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        if !matches!(cat.as_str(), "text" | "line" | "region" | "annotation") {
            continue;
        }
        if cat == "annotation" && consumed_titleblock_ids.contains(*id_str) {
            continue;
        }
        let view_guid = el.get("view").and_then(Value::as_str).unwrap_or("");
        let ceiling = el.get("ceiling").and_then(Value::as_bool).unwrap_or(false);
        let Some(view_target) = view_export.resolve_item_view(view_guid, ceiling) else {
            complete = false;
            diagnostics.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": "BIMCRAFT_DRAWING_UNSUPPORTED",
                "message": format!("Skipped BIMCraft '{cat}' (id={id_str}): owning view '{view_guid}' is not an exported view."),
                "metrics": { "bimcraft_id": id_str, "category": cat, "view": view_guid }
            }));
            continue;
        };

        match cat.as_str() {
            "text" => {
                match extract_text_note(
                    id_str,
                    el,
                    &view_target.sync_key,
                    view_target.frame,
                    origin_shift,
                    guid_to_name,
                    &default_text_type,
                    sidecar,
                    &mut usage,
                    &mut diagnostics,
                )? {
                    Some(v) => items_out.push(v),
                    None => complete = false,
                }
            }
            "line" => {
                match extract_detail_line_or_cloud(
                    id_str,
                    el,
                    &view_target.sync_key,
                    view_target.frame,
                    origin_shift,
                    guid_to_name,
                    &default_line_style,
                    sidecar,
                    &mut usage,
                    &mut diagnostics,
                )? {
                    LineExportOutcome::Item(v) => {
                        if v.get("kind").and_then(Value::as_str) == Some("detail_line") {
                            if let (Some(g), Some(sk)) = (
                                el.get("guid").and_then(Value::as_str),
                                v.get("sync_key").and_then(Value::as_str),
                            ) {
                                ref_index.register_detail_line(g, sk.to_string());
                            }
                        }
                        items_out.push(v);
                    }
                    LineExportOutcome::Skipped => complete = false,
                }
            }
            "region" => {
                match extract_filled_region(
                    id_str,
                    el,
                    &view_target.sync_key,
                    view_target.frame,
                    origin_shift,
                    guid_to_name,
                    &default_region_type,
                    sidecar,
                    &mut usage,
                    &mut diagnostics,
                )? {
                    Some(v) => items_out.push(v),
                    None => complete = false,
                }
            }
            "annotation" => {
                match extract_annotation_symbol(
                    id_str,
                    el,
                    &view_target.sync_key,
                    view_target.frame,
                    origin_shift,
                    guid_to_name,
                    sidecar,
                    &mut diagnostics,
                )? {
                    Some(v) => items_out.push(v),
                    None => complete = false,
                }
            }
            _ => {}
        }
    }

    // Pass 2: export associative items (`tag`, `spot`, `dimension`) using `ref_index`
    for (id_str, el) in sorted_entries {
        if only_ids.is_some_and(|f| !f.contains(*id_str)) {
            continue;
        }
        let cat = el
            .get("category")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        if !matches!(cat.as_str(), "tag" | "spot" | "dimension") {
            continue;
        }
        let ceiling = el.get("ceiling").and_then(Value::as_bool).unwrap_or(false);
        let eff_view_guid = resolve_bimc_item_view_guid(&cat, el, &ref_index).unwrap_or_default();
        let Some(view_target) = view_export.resolve_item_view(&eff_view_guid, ceiling) else {
            complete = false;
            diagnostics.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": "BIMCRAFT_DRAWING_UNSUPPORTED",
                "message": format!("Skipped BIMCraft '{cat}' (id={id_str}): owning view '{eff_view_guid}' is not an exported view."),
                "metrics": { "bimcraft_id": id_str, "category": cat, "view": eff_view_guid }
            }));
            continue;
        };

        let exported = match cat.as_str() {
            "tag" => extract_tag(
                id_str,
                el,
                &view_target.sync_key,
                view_target.frame,
                origin_shift,
                &ref_index,
                sidecar,
                &mut diagnostics,
            )?,
            "spot" => extract_spot(
                id_str,
                el,
                &view_target.sync_key,
                view_target.frame,
                origin_shift,
                &ref_index,
                sidecar,
                &mut diagnostics,
            )?,
            "dimension" => extract_dimension(
                id_str,
                el,
                &view_target.sync_key,
                &eff_view_guid,
                view_target.frame,
                origin_shift,
                &ref_index,
                sidecar,
                &mut diagnostics,
            )?,
            _ => None,
        };
        match exported {
            Some(v) => items_out.push(v),
            None => complete = false,
        }
    }

    // Pass 3: export viewports (`viewport`)
    for (id_str, el) in sorted_entries {
        if only_ids.is_some_and(|f| !f.contains(*id_str)) {
            continue;
        }
        let cat = el
            .get("category")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        if cat != "viewport" {
            continue;
        }
        match extract_viewport(id_str, el, &view_export, sidecar, &mut diagnostics)? {
            Some(v) => items_out.push(v),
            None => complete = false,
        }
    }

    let annotation_types = extract_annotation_types(root, guid_to_name, &usage, &mut diagnostics);

    let drawings_doc = json!({
        "complete": complete,
        "views": view_export.views,
        "items": items_out
    });

    Ok(DrawingsExportResult {
        annotation_types,
        drawings_doc,
        diagnostics,
    })
}

// ---------------------------------------------------------------------------
// Import: IR v0.4 -> BIMCraft (`annotation_types[]` & `drawings` + sidecar + prune)
// ---------------------------------------------------------------------------

pub struct DrawingsWriteSummary {
    pub written: usize,
    pub updated: usize,
    pub pruned: usize,
    pub sidecar: Option<DrawingSidecar>,
}

/// Apply top-level IR v0.4 `annotation_types[]` and `drawings` onto `project`.
#[allow(clippy::too_many_arguments)]
pub fn apply_drawings_doc(
    ir_obj: &Map<String, Value>,
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    level_guid_by_name: &HashMap<String, (String, f64)>,
    level_guid_by_sync_key: &HashMap<String, String>,
    target_guid_by_sync_key: &HashMap<String, String>,
    base_guid_to_name: &HashMap<String, String>,
    base_sidecar: Option<&DrawingSidecar>,
    prune_drawings: bool,
    guid_index: &GuidIndex,
    xform: &CoordXform,
    unit_scale: f64,
    diagnostics: &mut Vec<Value>,
) -> Result<DrawingsWriteSummary, CliError> {
    let has_types = ir_obj.get("annotation_types").is_some();
    let has_drawings = ir_obj.get("drawings").is_some();
    if !has_types && !has_drawings {
        return Ok(DrawingsWriteSummary {
            written: 0,
            updated: 0,
            pruned: 0,
            sidecar: base_sidecar.cloned(),
        });
    }

    // 1. Merge annotation_types[] without wiping existing user styles
    let ir_types = ir_obj
        .get("annotation_types")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let mut type_guids = merge_annotation_types_into_bimc(ir_types, project, next_id);

    let Some(drawings_obj) = ir_obj.get("drawings").and_then(Value::as_object) else {
        return Ok(DrawingsWriteSummary {
            written: 0,
            updated: 0,
            pruned: 0,
            sidecar: base_sidecar.cloned(),
        });
    };

    let source_id = ir_obj
        .get("source")
        .and_then(|s| s.get("id"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let mut out_sidecar = base_sidecar
        .cloned()
        .unwrap_or_else(|| DrawingSidecar::new(source_id.clone()));
    if !source_id.is_empty() && out_sidecar.source_id.is_empty() {
        out_sidecar.source_id = source_id.clone();
    }

    let ir_views = drawings_obj
        .get("views")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let ir_items = drawings_obj
        .get("items")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let complete = drawings_obj
        .get("complete")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    // 2. Apply views (plans/sections/elevations -> non-primary plans -> details -> sheets)
    let mut applied_views = apply_views(
        ir_views,
        project,
        next_id,
        level_guid_by_name,
        level_guid_by_sync_key,
        base_guid_to_name,
        &source_id,
        base_sidecar,
        &mut out_sidecar,
        guid_index,
        xform,
        unit_scale,
        diagnostics,
    )?;

    let mut written = applied_views.written;
    let mut updated = applied_views.updated;
    let mut active_keys: HashSet<String> = std::mem::take(&mut applied_views.touched_keys);
    let mut had_any_failure = applied_views.had_failure;
    let mut write_targets = WriteTargetIndex::from_map(target_guid_by_sync_key);

    // Seed `write_targets` with existing non-cloud, non-insulation `detail_line` records already in
    // `project.elements` (both canonical `bimcraft/detail_line/<32hex>` keys and sidecar-tracked keys)
    // so partial `--base` writes updating/adding dimensions against unchanged detail lines resolve cleanly.
    if let Some(elems) = project.get("elements").and_then(Value::as_object) {
        for el in elems.values() {
            if el.get("category").and_then(Value::as_str) != Some("line") {
                continue;
            }
            if el.get("cloud").is_some_and(|v| !v.is_null())
                || el.get("insulation").is_some_and(|v| !v.is_null())
            {
                continue;
            }
            if let Some(g) = el.get("guid").and_then(Value::as_str) {
                if let Some(hex32) = normalize_guid_hex(g) {
                    write_targets.register(format!("bimcraft/detail_line/{hex32}"), g.to_string());
                }
            }
        }
    }
    if let Some(sc) = base_sidecar {
        for (sk, entry) in &sc.entries {
            if entry.kind != "detail_line" {
                continue;
            }
            if let Some(id_s) = find_element_id_by_guid(project, &entry.bimc_guid) {
                let is_valid_dline = project
                    .get("elements")
                    .and_then(|e| e.get(&id_s))
                    .is_some_and(|el| {
                        el.get("category").and_then(Value::as_str) == Some("line")
                            && el.get("cloud").is_none_or(Value::is_null)
                            && el.get("insulation").is_none_or(Value::is_null)
                    });
                if is_valid_dline {
                    write_targets.register(sk.clone(), entry.bimc_guid.clone());
                }
            }
        }
    }

    // 3a. Apply unhosted items & annotation symbols (`text_note`, `detail_line`, `revision_cloud`,
    //     `filled_region`, `annotation_symbol`) so written `detail_line` items register into
    //     `write_targets` before associative dimensions.
    for raw in ir_items {
        let Some(item) = raw.as_object() else {
            continue;
        };
        let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
        if matches!(kind, "tag" | "spot" | "dimension" | "viewport") {
            continue;
        }
        let sync_key = item.get("sync_key").and_then(Value::as_str).unwrap_or("");
        let view_key = item.get("view_key").and_then(Value::as_str).unwrap_or("");
        let revit_uid = item
            .get("revit")
            .and_then(|r| r.get("unique_id"))
            .and_then(Value::as_str);

        if !matches!(
            kind,
            "text_note" | "detail_line" | "revision_cloud" | "filled_region" | "annotation_symbol"
        ) {
            had_any_failure = true;
            diagnostics.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": "BIMCRAFT_DRAWING_UNSUPPORTED",
                "message": format!("Drawing item '{sync_key}' (kind='{kind}') is not supported in Phase 2b BIMCraft write; skipped."),
                "metrics": { "sync_key": sync_key, "kind": kind }
            }));
            continue;
        }

        if kind == "annotation_symbol" {
            let (existing_id, guid) = resolve_drawing_slot(
                project,
                sync_key,
                revit_uid,
                &source_id,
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
                if base_cat != "annotation" {
                    return Err(CliError::validation(
                        "DRAWING_KIND_CONFLICT",
                        format!(
                            "Drawing item '{sync_key}' (kind='annotation_symbol') matched base BIMCraft record of category '{base_cat}'."
                        ),
                        "Use a distinct sync_key instead of reusing a record of a different category.",
                        Some(json!({ "sync_key": sync_key, "incoming_kind": "annotation_symbol", "base_kind": base_cat })),
                    ));
                }
            }
            let Some(new_rec) = apply_annotation_symbol(
                item,
                view_key,
                &mut applied_views,
                &guid,
                existing_rec.as_ref(),
                base_guid_to_name,
                project,
                next_id,
                &source_id,
                guid_index,
                xform,
                unit_scale,
                diagnostics,
            )?
            else {
                had_any_failure = true;
                continue;
            };
            let is_upd = existing_id.is_some();
            let id_str = existing_id.unwrap_or_else(|| alloc_fresh_element_id(project, next_id));
            object_mut(project, "elements").insert(id_str, Value::Object(new_rec));
            written += 1;
            if is_upd {
                updated += 1;
            }
            active_keys.insert(sync_key.to_string());
            if !sync_key.starts_with("bimcraft/") || revit_uid.is_some() {
                out_sidecar.upsert(
                    sync_key.to_string(),
                    "annotation_symbol".to_string(),
                    guid,
                    revit_uid,
                    None,
                );
            }
            continue;
        }

        let Some(target_view) = applied_views.by_sync_key.get(view_key) else {
            had_any_failure = true;
            let code = if applied_views.unsupported_view_keys.contains(view_key) {
                "BIMCRAFT_DRAWING_UNSUPPORTED"
            } else {
                "BIMCRAFT_DRAWING_SKIPPED"
            };
            diagnostics.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": code,
                "message": format!("Drawing item '{sync_key}' references unmapped/unsupported view '{view_key}'; skipped."),
                "metrics": { "sync_key": sync_key, "kind": kind, "view_key": view_key }
            }));
            continue;
        };

        let (existing_id, guid) = resolve_drawing_slot(
            project,
            sync_key,
            revit_uid,
            &source_id,
            base_sidecar,
            guid_index,
        );
        let existing_rec = existing_id
            .as_deref()
            .and_then(|id| project.get("elements").and_then(|e| e.get(id)))
            .and_then(Value::as_object)
            .cloned();

        let expected_cat = match kind {
            "text_note" => "text",
            "detail_line" | "revision_cloud" => "line",
            "filled_region" => "region",
            _ => "",
        };
        if let Some(ref base) = existing_rec {
            let base_cat = base.get("category").and_then(Value::as_str).unwrap_or("");
            if base_cat != expected_cat {
                return Err(CliError::validation(
                    "DRAWING_KIND_CONFLICT",
                    format!(
                        "Drawing item '{sync_key}' (kind='{kind}') matched base BIMCraft record of category '{base_cat}'."
                    ),
                    "Use a distinct sync_key instead of reusing a record of a different category.",
                    Some(json!({ "sync_key": sync_key, "incoming_kind": kind, "base_kind": base_cat })),
                ));
            }
        }

        let new_rec = match kind {
            "text_note" => apply_text_note(
                item,
                target_view,
                &guid,
                existing_rec.as_ref(),
                base_guid_to_name,
                project,
                next_id,
                &mut type_guids,
                xform,
                unit_scale,
            )?,
            "detail_line" | "revision_cloud" => apply_detail_line_or_cloud(
                item,
                kind == "revision_cloud",
                target_view,
                &guid,
                existing_rec.as_ref(),
                base_guid_to_name,
                project,
                next_id,
                &mut type_guids,
                xform,
                unit_scale,
                diagnostics,
            )?,
            "filled_region" => apply_filled_region(
                item,
                target_view,
                &guid,
                existing_rec.as_ref(),
                base_guid_to_name,
                project,
                next_id,
                &mut type_guids,
                xform,
                unit_scale,
            )?,
            _ => continue,
        };

        let is_upd = existing_id.is_some();
        let id_str = existing_id.unwrap_or_else(|| alloc_fresh_element_id(project, next_id));
        object_mut(project, "elements").insert(id_str, Value::Object(new_rec));
        written += 1;
        if is_upd {
            updated += 1;
        }
        active_keys.insert(sync_key.to_string());
        if kind == "detail_line" {
            write_targets.register(sync_key.to_string(), guid.clone());
        }

        if !sync_key.starts_with("bimcraft/") || revit_uid.is_some() {
            out_sidecar.upsert(
                sync_key.to_string(),
                kind.to_string(),
                guid,
                revit_uid,
                None,
            );
        }
    }

    // 3b. Apply associative items (`tag`, `spot`, `dimension`) using `write_targets`
    for raw in ir_items {
        let Some(item) = raw.as_object() else {
            continue;
        };
        let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
        if !matches!(kind, "tag" | "spot" | "dimension") {
            continue;
        }
        let sync_key = item.get("sync_key").and_then(Value::as_str).unwrap_or("");
        let view_key = item.get("view_key").and_then(Value::as_str).unwrap_or("");
        let revit_uid = item
            .get("revit")
            .and_then(|r| r.get("unique_id"))
            .and_then(Value::as_str);

        let Some(target_view) = applied_views.by_sync_key.get(view_key) else {
            had_any_failure = true;
            let code = if applied_views.unsupported_view_keys.contains(view_key) {
                "BIMCRAFT_DRAWING_UNSUPPORTED"
            } else {
                "BIMCRAFT_DRAWING_SKIPPED"
            };
            diagnostics.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": code,
                "message": format!("Drawing item '{sync_key}' references unmapped/unsupported view '{view_key}'; skipped."),
                "metrics": { "sync_key": sync_key, "kind": kind, "view_key": view_key }
            }));
            continue;
        };

        let (existing_id, guid) = resolve_drawing_slot(
            project,
            sync_key,
            revit_uid,
            &source_id,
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
                    format!(
                        "Drawing item '{sync_key}' (kind='{kind}') matched base BIMCraft record of category '{base_cat}'."
                    ),
                    "Use a distinct sync_key instead of reusing a record of a different category.",
                    Some(json!({ "sync_key": sync_key, "incoming_kind": kind, "base_kind": base_cat })),
                ));
            }
        }

        let maybe_rec = match kind {
            "tag" => match apply_tag(
                item,
                target_view,
                &guid,
                existing_rec.as_ref(),
                &write_targets,
                project,
                xform,
                unit_scale,
                diagnostics,
            )? {
                crate::drawings::tags::TagApplyOutcome::Written(rec) => Some(rec),
                crate::drawings::tags::TagApplyOutcome::SuppressedRedundant => {
                    continue;
                }
                crate::drawings::tags::TagApplyOutcome::Skipped => None,
            },
            "spot" => apply_spot(
                item,
                target_view,
                &guid,
                existing_rec.as_ref(),
                base_guid_to_name,
                &write_targets,
                project,
                xform,
                unit_scale,
                diagnostics,
            )?,
            "dimension" => apply_dimension(
                item,
                target_view,
                &guid,
                existing_rec.as_ref(),
                base_guid_to_name,
                &write_targets,
                project,
                xform,
                unit_scale,
                diagnostics,
            )?,
            _ => None,
        };

        let Some(new_rec) = maybe_rec else {
            had_any_failure = true;
            continue;
        };

        let is_upd = existing_id.is_some();
        let id_str = existing_id.unwrap_or_else(|| alloc_fresh_element_id(project, next_id));
        object_mut(project, "elements").insert(id_str, Value::Object(new_rec));
        written += 1;
        if is_upd {
            updated += 1;
        }
        active_keys.insert(sync_key.to_string());

        if !sync_key.starts_with("bimcraft/") || revit_uid.is_some() {
            out_sidecar.upsert(
                sync_key.to_string(),
                kind.to_string(),
                guid,
                revit_uid,
                None,
            );
        }
    }

    // 3c. Apply Phase 2b viewports (`viewport`) after all views and items exist
    let mut vp_tracker = ViewportPlacementTracker::from_project(project);
    for raw in ir_items {
        let Some(item) = raw.as_object() else {
            continue;
        };
        if item.get("kind").and_then(Value::as_str) != Some("viewport") {
            continue;
        }
        let sync_key = item.get("sync_key").and_then(Value::as_str).unwrap_or("");
        let revit_uid = item
            .get("revit")
            .and_then(|r| r.get("unique_id"))
            .and_then(Value::as_str);

        let (existing_id, guid) = resolve_drawing_slot(
            project,
            sync_key,
            revit_uid,
            &source_id,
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
            if base_cat != "viewport" {
                return Err(CliError::validation(
                    "DRAWING_KIND_CONFLICT",
                    format!(
                        "Drawing item '{sync_key}' (kind='viewport') matched base BIMCraft record of category '{base_cat}'."
                    ),
                    "Use a distinct sync_key instead of reusing a record of a different category.",
                    Some(json!({ "sync_key": sync_key, "incoming_kind": "viewport", "base_kind": base_cat })),
                ));
            }
        }

        let Some((id_str, new_rec)) = apply_viewport(
            item,
            &mut applied_views,
            &mut vp_tracker,
            &guid,
            existing_id.as_deref(),
            existing_rec.as_ref(),
            base_guid_to_name,
            project,
            next_id,
            &source_id,
            guid_index,
            diagnostics,
        )?
        else {
            had_any_failure = true;
            continue;
        };

        let is_upd = existing_id.is_some();
        object_mut(project, "elements").insert(id_str, Value::Object(new_rec));
        written += 1;
        if is_upd {
            updated += 1;
        }
        active_keys.insert(sync_key.to_string());

        if !sync_key.starts_with("bimcraft/") || revit_uid.is_some() {
            out_sidecar.upsert(
                sync_key.to_string(),
                "viewport".to_string(),
                guid,
                revit_uid,
                None,
            );
        }
    }

    // 4. Prune safety (Spec §4): ONLY delete sidecar-tracked records when explicitly requested,
    //    drawings.complete == true, source.id matches sidecar source_id (non-empty), and no view/item failed.
    let mut pruned = 0usize;
    if prune_drawings
        && complete
        && !had_any_failure
        && !source_id.is_empty()
        && out_sidecar.source_id == source_id
    {
        let stale_keys: Vec<String> = out_sidecar
            .entries
            .keys()
            .filter(|k| !active_keys.contains(*k))
            .cloned()
            .collect();
        for sk in stale_keys {
            if let Some(entry) = out_sidecar.entries.remove(&sk) {
                // Never delete a Level record (primary plan sidecar entries store level GUID)
                if matches!(entry.kind.as_str(), "floor_plan" | "ceiling_plan") {
                    if let Some(id_s) = find_element_id_by_guid(project, &entry.bimc_guid) {
                        let is_level = project
                            .get("elements")
                            .and_then(|e| e.get(&id_s))
                            .and_then(|v| v.get("category"))
                            .and_then(Value::as_str)
                            == Some("level");
                        if is_level {
                            continue;
                        }
                    }
                }
                if let Some(id_s) = find_element_id_by_guid(project, &entry.bimc_guid) {
                    if let Some(elems) = project.get_mut("elements").and_then(Value::as_object_mut) {
                        if elems.remove(&id_s).is_some() {
                            pruned += 1;
                        }
                    }
                    // When pruning a sheet, also remove any FORMAT 22 title-block annotation hosted on it
                    // so BIMCraft `Model::check()` never sees a dangling annotation view reference.
                    if entry.kind == "sheet" {
                        let mut lib_names = base_guid_to_name.clone();
                        if let Some(lib) = project.get("library").and_then(Value::as_object) {
                            for le in lib.values() {
                                if let (Some(g), Some(n)) = (
                                    le.get("guid").and_then(Value::as_str),
                                    le.get("name").and_then(Value::as_str),
                                ) {
                                    lib_names.insert(g.to_string(), n.to_string());
                                }
                            }
                        }
                        let tb_ids: Vec<String> = project
                            .get("elements")
                            .and_then(Value::as_object)
                            .map(|elems| {
                                elems
                                    .iter()
                                    .filter(|(_, el)| {
                                        el.get("category").and_then(Value::as_str) == Some("annotation")
                                            && el
                                                .get("view")
                                                .and_then(Value::as_str)
                                                .is_some_and(|v| identity::same_guid(v, &entry.bimc_guid))
                                            && sheets::is_title_block_family(
                                                project,
                                                el.get("family").and_then(Value::as_str).unwrap_or(""),
                                                &lib_names,
                                            )
                                    })
                                    .map(|(k, _)| k.clone())
                                    .collect()
                            })
                            .unwrap_or_default();
                        if let Some(elems) =
                            project.get_mut("elements").and_then(Value::as_object_mut)
                        {
                            for tb_id in tb_ids {
                                elems.remove(&tb_id);
                            }
                        }
                    }
                }
            }
        }
    }

    let sidecar_out = if !out_sidecar.entries.is_empty() || base_sidecar.is_some() {
        Some(out_sidecar)
    } else {
        None
    };

    Ok(DrawingsWriteSummary {
        written,
        updated,
        pruned,
        sidecar: sidecar_out,
    })
}

#[cfg(test)]
mod tests;
