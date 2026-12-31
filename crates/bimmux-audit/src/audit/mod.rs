//! Deterministic 3D spatial & topology sanity checker (`bimmux audit`).
//!
//! Pure-Rust replacement for `filters/bimmux_audit.py` (1,265 LOC) with zero numpy/shapely
//! dependencies, 100% parity on both `standard` and `bim-ready` profiles, and single-source
//! defaults from `bimmux_ir::defaults::geometry_defaults()`.

mod bim_ready;
mod geometry;
mod spatial;

#[cfg(test)]
mod tests;

use bimmux_ir::defaults::{geometry_defaults, GeometryDefaults};
use geometry::{
    as_pt3_m, curve_pts_m, round_n, v3_add, v3_norm, v3_scale, v3_sub,
};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};

pub const VALID_PROFILES: &[&str] = &["standard", "bim-ready"];

fn status_rgb(sev: &str) -> [u8; 3] {
    match sev {
        "fail" => [234, 67, 53],
        "warn" => [245, 166, 35],
        _ => [76, 183, 130],
    }
}

fn default_hint(code: &str, loop_gap_mm: f64) -> String {
    match code {
        "TINY_ELEMENT" => {
            "Verify wall segment length; merge or remove sliver walls below 100 mm.".to_string()
        }
        "FLOATING_ELEMENT" => "Snap element base elevation to its declared level or specify an intentional base_offset / support.".to_string(),
        "CLEAR_HEIGHT" => "Increase wall height or top_level elevation to meet the 2400 mm architectural clear height.".to_string(),
        "SLAB_GEOMETRY" => format!(
            "Ensure slab boundary and opening loops are closed (< {} mm gap), non-self-intersecting, and openings lie strictly inside the parent boundary.",
            loop_gap_mm
        ),
        "Z_GAP_TO_SLAB" => "Bind wall top_level to the overhead slab level or extend wall height to close the vertical Z-gap.".to_string(),
        "CLASH_3D" => "Trim wall top or bind top_level to the overhead slab so it does not protrude through the slab.".to_string(),
        "DUPLICATE_OVERLAP" => "Remove duplicate or overlapping element definitions sharing the same footprint.".to_string(),
        "WALL_CORNER_GAP" => "Extend or trim wall centerlines so endpoints meet cleanly axis-to-axis at corners and T-junctions.".to_string(),
        "ROOM_UNENCLOSED" => "Verify surrounding walls/curtain walls form a closed loop with room_bounding enabled, or add room separator lines.".to_string(),
        "AREA_SCHEME_OVERLAP" => "Trim or split overlapping area boundaries so zones in the same (level, area_scheme) do not double-count floor area.".to_string(),
        "ROOM_NO_FLOOR_BELOW" => "Move the room placement point onto a floor slab on its level, or verify the floor boundary/openings on this level.".to_string(),
        _ => String::new(),
    }
}

fn levels_map_m(elements: &[Value], scale: f64) -> HashMap<String, f64> {
    let mut out = HashMap::new();
    for el in elements {
        if el.get("kind").and_then(Value::as_str) == Some("level") {
            let z = el.get("elevation").and_then(Value::as_f64).unwrap_or(0.0) * scale;
            if let Some(n) = el.get("name").and_then(Value::as_str) {
                if !n.is_empty() {
                    out.insert(n.to_lowercase(), z);
                }
            }
            if let Some(sk) = el.get("sync_key").and_then(Value::as_str) {
                if !sk.is_empty() {
                    out.insert(sk.to_lowercase(), z);
                }
            }
        }
    }
    out
}

fn element_bbox_m(
    el: &Value,
    levels_z: &HashMap<String, f64>,
    scale: f64,
    units: &str,
) -> Option<([f64; 3], [f64; 3])> {
    let defs = geometry_defaults();
    let kind = el.get("kind").and_then(Value::as_str)?.to_lowercase();

    let minmax = |pts: &[[f64; 3]]| -> Option<([f64; 3], [f64; 3])> {
        if pts.is_empty() {
            return None;
        }
        let mut mn = [f64::INFINITY; 3];
        let mut mx = [f64::NEG_INFINITY; 3];
        for p in pts {
            for k in 0..3 {
                mn[k] = mn[k].min(p[k]);
                mx[k] = mx[k].max(p[k]);
            }
        }
        Some((mn, mx))
    };

    match kind.as_str() {
        "wall" => {
            let cpts = curve_pts_m(el.get("curve")?, scale);
            if cpts.len() < 2 {
                return None;
            }
            let z_curve = cpts[0][2];
            let lvl_key = el
                .get("level")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_lowercase();
            let mut z0 = levels_z.get(&lvl_key).copied().unwrap_or(z_curve);
            if (z_curve - z0).abs() > 0.005 && el.get("base_offset").is_none() {
                z0 = z_curve;
            }
            z0 += el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
            let tk = el
                .get("top_level")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_lowercase();
            let z1 = if let Some(&tz) = levels_z.get(&tk) {
                tz + el.get("top_offset").and_then(Value::as_f64).unwrap_or(0.0) * scale
            } else {
                let def_h = if units == "mm" {
                    defs.wall_default_height_mm
                } else {
                    defs.wall_default_height_mm / 1000.0
                };
                z0 + el.get("height").and_then(Value::as_f64).unwrap_or(def_h) * scale
            };
            let hw = (defs.wall_thickness_mm / 1000.0) * 0.5;
            let mut pts = Vec::with_capacity(cpts.len() * 2);
            for p in cpts {
                pts.push([p[0] - hw, p[1] - hw, z0]);
                pts.push([p[0] + hw, p[1] + hw, z1]);
            }
            minmax(&pts)
        }
        "floor" | "roof" | "ceiling" => {
            let mut pts = Vec::new();
            if let Some(bnd) = el.get("boundary").and_then(Value::as_array) {
                for seg in bnd {
                    pts.extend(curve_pts_m(seg, scale));
                }
            }
            if pts.is_empty() {
                return None;
            }
            let lvl_key = el
                .get("level")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_lowercase();
            let z_lvl = levels_z.get(&lvl_key).copied().unwrap_or(pts[0][2])
                + el.get("offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
            let thick_m = match kind.as_str() {
                "roof" => defs.roof_thickness_mm / 1000.0,
                "ceiling" => defs.ceiling_thickness_mm / 1000.0,
                _ => defs.floor_thickness_mm / 1000.0,
            };
            let (mn, mx) = minmax(&pts)?;
            Some(([mn[0], mn[1], z_lvl - thick_m], [mx[0], mx[1], z_lvl]))
        }
        "column" => {
            let p0 = as_pt3_m(el.get("base_point").or_else(|| el.get("base")), scale)?;
            let tk = el
                .get("top_level")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_lowercase();
            let p1 = if let Some(tp) = as_pt3_m(el.get("top_point").or_else(|| el.get("top")), scale)
            {
                tp
            } else if let Some(&tz) = levels_z.get(&tk) {
                let top_off = el.get("top_offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
                [p0[0], p0[1], tz + top_off]
            } else {
                let def_h = if units == "mm" {
                    defs.column_default_height_mm
                } else {
                    defs.column_default_height_mm / 1000.0
                };
                [
                    p0[0],
                    p0[1],
                    p0[2] + el.get("height").and_then(Value::as_f64).unwrap_or(def_h) * scale,
                ]
            };
            let hw = (defs.column_width_mm / 1000.0) * 0.5;
            let hd = (defs.column_depth_mm / 1000.0) * 0.5;
            Some((
                [p0[0].min(p1[0]) - hw, p0[1].min(p1[1]) - hd, p0[2].min(p1[2])],
                [p0[0].max(p1[0]) + hw, p0[1].max(p1[1]) + hd, p0[2].max(p1[2])],
            ))
        }
        "beam" => {
            let cpts = curve_pts_m(el.get("curve")?, scale);
            if cpts.len() < 2 {
                return None;
            }
            let (mn, mx) = minmax(&cpts)?;
            let hw = (defs.beam_width_mm / 1000.0) * 0.5;
            let bh = defs.beam_height_mm / 1000.0;
            Some(([mn[0] - hw, mn[1] - hw, mn[2] - bh], [mx[0] + hw, mx[1] + hw, mx[2]]))
        }
        "stair" | "ramp" | "railing" => {
            let scale_mm = scale * 1000.0;
            let lvl_z_mm: HashMap<String, f64> = levels_z
                .iter()
                .map(|(k, &v)| (k.clone(), v * 1000.0))
                .collect();
            let mesh = match kind.as_str() {
                "stair" => bimmux_geom::build_stair_mesh(el, scale_mm, &lvl_z_mm),
                "ramp" => bimmux_geom::build_ramp_mesh(el, scale_mm, &lvl_z_mm),
                _ => bimmux_geom::build_railing_mesh(el, scale_mm, &lvl_z_mm, None),
            }?;
            let pts_m: Vec<[f64; 3]> = mesh
                .0
                .into_iter()
                .map(|v| [v[0] * 0.001, v[1] * 0.001, v[2] * 0.001])
                .collect();
            minmax(&pts_m)
        }
        "pipe" | "duct" | "cable_tray" | "conduit" => {
            let mut cpts = el
                .get("curve")
                .map(|c| curve_pts_m(c, scale))
                .unwrap_or_default();
            if cpts.len() < 2 {
                if let (Some(p0), Some(p1)) = (
                    as_pt3_m(el.get("start"), scale),
                    as_pt3_m(el.get("end"), scale),
                ) {
                    cpts = vec![p0, p1];
                }
            }
            if cpts.len() < 2 {
                return None;
            }
            let (mn, mx) = minmax(&cpts)?;
            let insul_m = el.get("insulation_mm").and_then(Value::as_f64).unwrap_or(0.0) / 1000.0;
            let pad = match kind.as_str() {
                "pipe" => {
                    let r = el
                        .get("diameter_mm")
                        .and_then(Value::as_f64)
                        .unwrap_or(defs.pipe_diameter_mm)
                        / 2000.0
                        + insul_m;
                    [r, r, r]
                }
                "conduit" => {
                    let r = el
                        .get("diameter_mm")
                        .and_then(Value::as_f64)
                        .unwrap_or(defs.conduit_diameter_mm)
                        / 2000.0;
                    [r, r, r]
                }
                "duct" => {
                    let shape = el
                        .get("shape")
                        .and_then(Value::as_str)
                        .unwrap_or("rectangular")
                        .to_lowercase();
                    if shape == "round" {
                        let r = el
                            .get("diameter_mm")
                            .and_then(Value::as_f64)
                            .unwrap_or(defs.duct_diameter_mm)
                            / 2000.0
                            + insul_m;
                        [r, r, r]
                    } else {
                        let hw = el
                            .get("width_mm")
                            .and_then(Value::as_f64)
                            .unwrap_or(defs.duct_width_mm)
                            / 2000.0
                            + insul_m;
                        let hh = el
                            .get("height_mm")
                            .and_then(Value::as_f64)
                            .unwrap_or(defs.duct_height_mm)
                            / 2000.0
                            + insul_m;
                        [hw, hw, hh]
                    }
                }
                _ => {
                    let hw = el
                        .get("width_mm")
                        .and_then(Value::as_f64)
                        .unwrap_or(defs.cable_tray_width_mm)
                        / 2000.0;
                    let hh = el
                        .get("height_mm")
                        .and_then(Value::as_f64)
                        .unwrap_or(defs.cable_tray_height_mm)
                        / 2000.0;
                    [hw, hw, hh]
                }
            };
            Some((
                [mn[0] - pad[0], mn[1] - pad[1], mn[2] - pad[2]],
                [mx[0] + pad[0], mx[1] + pad[1], mx[2] + pad[2]],
            ))
        }
        "mep_equipment" => {
            let p = as_pt3_m(el.get("location"), scale)?;
            let w_m = el
                .get("width_mm")
                .and_then(Value::as_f64)
                .unwrap_or(defs.mep_equipment_size_mm[0])
                / 1000.0;
            let d_m = el
                .get("depth_mm")
                .and_then(Value::as_f64)
                .unwrap_or(defs.mep_equipment_size_mm[1])
                / 1000.0;
            let h_m = el
                .get("height_mm")
                .and_then(Value::as_f64)
                .unwrap_or(defs.mep_equipment_size_mm[2])
                / 1000.0;
            Some((
                [p[0] - w_m * 0.5, p[1] - d_m * 0.5, p[2]],
                [p[0] + w_m * 0.5, p[1] + d_m * 0.5, p[2] + h_m],
            ))
        }
        "direct_shape" => {
            let mesh = el.get("mesh").or_else(|| {
                el.get("geometry_ref").and_then(|g| g.get("fallback_mesh"))
            })?;
            let verts = mesh.get("vertices")?.as_array()?;
            let pts: Vec<[f64; 3]> = verts
                .iter()
                .filter_map(|v| as_pt3_m(Some(v), scale))
                .collect();
            minmax(&pts)
        }
        "family_instance" => {
            if let Some(apts) = el.get("adaptive_points").and_then(Value::as_array) {
                let pts: Vec<[f64; 3]> = apts
                    .iter()
                    .filter_map(|p| as_pt3_m(Some(p), scale))
                    .collect();
                if !pts.is_empty() {
                    return minmax(&pts);
                }
            }
            let p = as_pt3_m(el.get("location"), scale)?;
            Some(([p[0] - 0.25, p[1] - 0.25, p[2] - 0.25], [p[0] + 0.25, p[1] + 0.25, p[2] + 0.25]))
        }
        _ => None,
    }
}

struct PendingDefect {
    el_idx: usize,
    item: Value,
    annotation: Value,
}

pub(super) struct AuditContext<'a> {
    pub(super) elements: &'a [Value],
    pub(super) levels_z: &'a HashMap<String, f64>,
    pub(super) sys_thick_mm: &'a HashMap<(String, String), f64>,
    pub(super) defs: &'static GeometryDefaults,
    pub(super) units: &'a str,
    pub(super) scale: f64,
    pub(super) scale_mm: f64,
    pub(super) loop_gap_m: f64,
    pub(super) max_origin_m: f64,
    pub(super) min_seg_mm: f64,
    pub(super) min_seg_m: f64,
}

pub(super) struct DefectRecorder<'a> {
    elements: &'a [Value],
    bboxes: &'a HashMap<String, ([f64; 3], [f64; 3])>,
    scale: f64,
    inv_scale: f64,
    loop_gap_mm: f64,
    pending: Vec<PendingDefect>,
}

impl<'a> DefectRecorder<'a> {
    fn new(
        elements: &'a [Value],
        bboxes: &'a HashMap<String, ([f64; 3], [f64; 3])>,
        scale: f64,
        inv_scale: f64,
        loop_gap_mm: f64,
    ) -> Self {
        Self {
            elements,
            bboxes,
            scale,
            inv_scale,
            loop_gap_mm,
            pending: Vec::new(),
        }
    }

    fn to_doc_pt(&self, pt_m: [f64; 3]) -> Value {
        json!([
            round_n(pt_m[0] * self.inv_scale, 2),
            round_n(pt_m[1] * self.inv_scale, 2),
            round_n(pt_m[2] * self.inv_scale, 2),
        ])
    }

    fn default_loc_m(&self, el: &Value) -> Option<[f64; 3]> {
        let sk = el.get("sync_key").and_then(Value::as_str).unwrap_or("");
        if let Some((mn, mx)) = self.bboxes.get(sk) {
            return Some(v3_scale(v3_add(*mn, *mx), 0.5));
        }
        for field in ["location", "base_point", "base", "start", "center"] {
            if let Some(pt) = as_pt3_m(el.get(field), self.scale) {
                return Some(pt);
            }
        }
        if let Some(c) = el.get("curve") {
            if let Some(pt) = as_pt3_m(c.get("start"), self.scale) {
                return Some(pt);
            }
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn record(
        &mut self,
        el_idx: usize,
        code: &str,
        severity: &str,
        loc_m: Option<[f64; 3]>,
        message: String,
        metrics: Value,
        path_override: Option<String>,
        hint_override: Option<String>,
    ) {
        let el = &self.elements[el_idx];
        let sk = el.get("sync_key").and_then(Value::as_str).unwrap_or("");
        let kind = el.get("kind").and_then(Value::as_str).unwrap_or("");
        let resolved_path = path_override.unwrap_or_else(|| format!("$.elements[{}]", el_idx));
        let resolved_hint =
            hint_override.unwrap_or_else(|| default_hint(code, self.loop_gap_mm));
        let resolved_loc = loc_m.or_else(|| self.default_loc_m(el));
        let loc_doc = resolved_loc.map(|pt| self.to_doc_pt(pt));

        let item = json!({
            "sync_key": sk,
            "kind": kind,
            "code": code,
            "status": severity,
            "path": resolved_path,
            "hint": resolved_hint,
            "location": loc_doc,
            "message": message,
            "metrics": metrics,
        });
        let mut vis = json!({
            "defect_code": code,
            "label_text": code,
        });
        if let Some(ref l) = loc_doc {
            vis["location"] = l.clone();
            vis["label_point"] = l.clone();
        }
        let ann = json!({
            "filter": "bimmux-audit",
            "domain": "clash",
            "status": severity,
            "code": code,
            "path": resolved_path,
            "hint": resolved_hint,
            "metrics": metrics,
            "message": format!("[{}] {}", code, message),
            "color_rgb": status_rgb(severity),
            "visualization": vis,
        });
        self.pending.push(PendingDefect {
            el_idx,
            item,
            annotation: ann,
        });
    }
}

/// Configurable thresholds for [`audit_scene_with_config`].
#[derive(Debug, Clone, Copy)]
pub struct AuditConfig {
    /// Vertical tolerance (mm) around each level band and building top before flagging
    /// elevation anomalies (default: `1000.0`).
    pub level_tolerance_mm: f64,
}

impl Default for AuditConfig {
    fn default() -> Self {
        Self {
            level_tolerance_mm: crate::elevation::DEFAULT_LEVEL_TOLERANCE_MM,
        }
    }
}

/// Run deterministic 3D spatial & topology audit on `doc` with default [`AuditConfig`]
/// (mutating `elements[].annotations[]` and returning the structured audit report JSON).
pub fn audit_scene(
    doc: &mut Value,
    prev_doc: Option<&Value>,
    profile: &str,
) -> Result<Value, String> {
    audit_scene_with_config(doc, prev_doc, profile, &AuditConfig::default())
}

/// Run deterministic 3D spatial, topology, elevation & host-insert audit on `doc`
/// (mutating `elements[].annotations[]` and returning the structured audit report JSON).
pub fn audit_scene_with_config(
    doc: &mut Value,
    prev_doc: Option<&Value>,
    profile: &str,
    config: &AuditConfig,
) -> Result<Value, String> {
    if !VALID_PROFILES.contains(&profile) {
        return Err(format!(
            "Unsupported profile '{}'; expected one of {:?}.",
            profile, VALID_PROFILES
        ));
    }
    if !config.level_tolerance_mm.is_finite() || config.level_tolerance_mm < 0.0 {
        return Err(format!(
            "Invalid level_tolerance_mm '{}'; expected a finite value >= 0.",
            config.level_tolerance_mm
        ));
    }

    let elev_analysis = crate::elevation::analyze_elevations(doc, None, config.level_tolerance_mm);

    let defs = geometry_defaults();
    let max_origin_m = defs.large_coord_max_m;
    let min_seg_mm = defs.short_segment_min_mm;
    let min_seg_m = min_seg_mm / 1000.0;
    let loop_gap_mm = defs.loop_closure_max_gap_mm;
    let loop_gap_m = loop_gap_mm / 1000.0;

    let units = doc
        .get("units")
        .and_then(Value::as_str)
        .unwrap_or("mm")
        .to_lowercase();
    let scale = if units == "m" { 1.0 } else { 0.001 };
    let inv_scale = 1.0 / scale;

    let elements: Vec<Value> = doc
        .get("elements")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let levels_z = levels_map_m(&elements, scale);
    let sys_thick_mm = bimmux_geom::extract_system_type_thicknesses_mm(doc);
    let scale_mm = scale * 1000.0;
    let mut unique_lvl_zs: Vec<i64> = levels_z
        .values()
        .map(|z| (z * 1_000_000.0).round() as i64)
        .collect();
    unique_lvl_zs.sort();
    unique_lvl_zs.dedup();

    let to_doc_pt = |pt_m: [f64; 3]| -> Value {
        json!([
            round_n(pt_m[0] * inv_scale, 2),
            round_n(pt_m[1] * inv_scale, 2),
            round_n(pt_m[2] * inv_scale, 2),
        ])
    };

    let mut bboxes: HashMap<String, ([f64; 3], [f64; 3])> = HashMap::new();
    for el in &elements {
        let sk = el.get("sync_key").and_then(Value::as_str).unwrap_or("");
        if let Some(bb) = element_bbox_m(el, &levels_z, scale, &units) {
            bboxes.insert(sk.to_string(), bb);
        }
    }

    let ctx = AuditContext {
        elements: &elements,
        levels_z: &levels_z,
        sys_thick_mm: &sys_thick_mm,
        defs,
        units: &units,
        scale,
        scale_mm,
        loop_gap_m,
        max_origin_m,
        min_seg_mm,
        min_seg_m,
    };
    let mut recorder = DefectRecorder::new(&elements, &bboxes, scale, inv_scale, loop_gap_mm);

    let scene = spatial::collect_spatial_scene(&ctx, &mut recorder);
    spatial::check_spatial_topology(&scene, &ctx, &mut recorder);
    if profile == "bim-ready" {
        bim_ready::check_bim_ready_profile(&ctx, &mut recorder);
    }

    let total_wall_len_m = scene.total_wall_len_m;
    let total_floor_area_m2 = scene.total_floor_area_m2;
    let pending = recorder.pending;

    // Attach annotations to mutated `doc`
    if let Some(els_mut) = doc.get_mut("elements").and_then(Value::as_array_mut) {
        for p in &pending {
            if let Some(obj) = els_mut.get_mut(p.el_idx).and_then(Value::as_object_mut) {
                if !obj.get("annotations").is_some_and(Value::is_array) {
                    obj.insert("annotations".into(), Value::Array(Vec::new()));
                }
                if let Some(anns) = obj.get_mut("annotations").and_then(Value::as_array_mut) {
                    anns.push(p.annotation.clone());
                }
            }
        }
        for item in &elev_analysis.items {
            if let Some(obj) = els_mut.get_mut(item.el_idx).and_then(Value::as_object_mut) {
                if !obj.get("annotations").is_some_and(Value::is_array) {
                    obj.insert("annotations".into(), Value::Array(Vec::new()));
                }
                let loc_doc = to_doc_pt([
                    item.location_mm[0] * 0.001,
                    item.location_mm[1] * 0.001,
                    item.location_mm[2] * 0.001,
                ]);
                let ann = json!({
                    "filter": "bimmux-audit",
                    "domain": "clash",
                    "status": item.status,
                    "code": item.code,
                    "path": format!("$.elements[{}]", item.el_idx),
                    "metrics": {
                        "delta_z_mm": item.delta_z_mm,
                        "dist_mm": item.dist_mm,
                        "level": item.level,
                        "host_sync_key": item.host_sync_key,
                    },
                    "message": format!("[{}] {}", item.code, item.message),
                    "color_rgb": status_rgb(&item.status),
                    "visualization": {
                        "defect_code": item.code,
                        "label_text": item.code,
                        "location": loc_doc,
                        "label_point": loc_doc,
                    },
                });
                if let Some(anns) = obj.get_mut("annotations").and_then(Value::as_array_mut) {
                    anns.push(ann);
                }
            }
        }
    }

    // Global bounding box
    let scene_bbox_m = if bboxes.is_empty() {
        Value::Null
    } else {
        let mut mn = [f64::INFINITY; 3];
        let mut mx = [f64::NEG_INFINITY; 3];
        for (lo, hi) in bboxes.values() {
            for k in 0..3 {
                mn[k] = mn[k].min(lo[k]);
                mx[k] = mx[k].max(hi[k]);
            }
        }
        json!({
            "min": [round_n(mn[0], 3), round_n(mn[1], 3), round_n(mn[2], 3)],
            "max": [round_n(mx[0], 3), round_n(mx[1], 3), round_n(mx[2], 3)],
            "size": [round_n(mx[0] - mn[0], 3), round_n(mx[1] - mn[1], 3), round_n(mx[2] - mn[2], 3)],
        })
    };

    // Optional geometric delta against --prev IR
    let diff_summary = if let Some(prev) = prev_doc {
        let prev_units = prev
            .get("units")
            .and_then(Value::as_str)
            .unwrap_or("mm")
            .to_lowercase();
        let prev_scale = if prev_units == "m" { 1.0 } else { 0.001 };
        let prev_els = prev
            .get("elements")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let prev_lvls = levels_map_m(prev_els, prev_scale);
        let mut prev_bboxes: HashMap<String, ([f64; 3], [f64; 3])> = HashMap::new();
        let mut prev_keys: BTreeSet<String> = BTreeSet::new();
        for pel in prev_els {
            let psk = pel
                .get("sync_key")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if let Some(pbb) = element_bbox_m(pel, &prev_lvls, prev_scale, &prev_units) {
                prev_bboxes.insert(psk.clone(), pbb);
            }
            prev_keys.insert(psk);
        }
        let cur_keys: BTreeSet<String> = elements
            .iter()
            .map(|e| {
                e.get("sync_key")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string()
            })
            .collect();
        let added: Vec<String> = cur_keys.difference(&prev_keys).cloned().collect();
        let removed: Vec<String> = prev_keys.difference(&cur_keys).cloned().collect();
        let mut moved: Vec<Value> = Vec::new();
        for k in cur_keys.intersection(&prev_keys) {
            if let (Some((c0, c1)), Some((p0, p1))) = (bboxes.get(k), prev_bboxes.get(k)) {
                let c_cur = v3_scale(v3_add(*c0, *c1), 0.5);
                let c_prev = v3_scale(v3_add(*p0, *p1), 0.5);
                let delta_mm = v3_scale(v3_sub(c_cur, c_prev), 1000.0);
                let sz_cur = v3_sub(*c1, *c0);
                let sz_prev = v3_sub(*p1, *p0);
                let d_size_mm = v3_norm(v3_sub(sz_cur, sz_prev)) * 1000.0;
                if v3_norm(delta_mm) > 5.0 || d_size_mm > 5.0 {
                    moved.push(json!({
                        "sync_key": k,
                        "centroid_shift_mm": [
                            round_n(delta_mm[0], 1),
                            round_n(delta_mm[1], 1),
                            round_n(delta_mm[2], 1),
                        ]
                    }));
                }
            }
        }
        json!({ "added": added, "removed": removed, "moved": moved })
    } else {
        Value::Null
    };

    let mut fails = 0usize;
    let mut warns = 0usize;
    let mut by_code: BTreeMap<String, usize> = BTreeMap::new();
    let mut defects: Vec<Value> = Vec::with_capacity(pending.len());
    for p in pending {
        match p.item.get("status").and_then(Value::as_str) {
            Some("fail") => fails += 1,
            Some("warn") => warns += 1,
            _ => {}
        }
        if let Some(c) = p.item.get("code").and_then(Value::as_str) {
            *by_code.entry(c.to_string()).or_insert(0) += 1;
        }
        defects.push(p.item);
    }

    // Grouped elevation, building-envelope, and host-wall insert anomalies (ARC-192).
    for group in &elev_analysis.groups {
        let item = crate::elevation::grouped_anomaly_to_defect_json(group, &units);
        match item.get("status").and_then(Value::as_str) {
            Some("fail") => fails += 1,
            Some("warn") => warns += 1,
            _ => {}
        }
        if let Some(c) = item.get("code").and_then(Value::as_str) {
            *by_code.entry(c.to_string()).or_insert(0) += 1;
        }
        defects.push(item);
    }

    // Pure-geometry 2D drawing layout & annotation checks (IR v0.4 `drawings` only).
    if doc.get("drawings").is_some_and(Value::is_object) {
        for item in crate::drawings::audit_drawings(doc) {
            match item.get("status").and_then(Value::as_str) {
                Some("fail") => fails += 1,
                Some("warn") => warns += 1,
                _ => {}
            }
            if let Some(c) = item.get("code").and_then(Value::as_str) {
                *by_code.entry(c.to_string()).or_insert(0) += 1;
            }
            defects.push(item);
        }
    }

    let elev_anomalies_json = serde_json::to_value(&elev_analysis).unwrap_or(Value::Null);

    let by_code_val = Value::Object(
        by_code
            .iter()
            .map(|(k, v)| (k.clone(), json!(v)))
            .collect::<Map<String, Value>>(),
    );

    let total_wall_len_r = round_n(total_wall_len_m, 2);
    let total_floor_area_r = round_n(total_floor_area_m2, 2);

    // Append AUDIT_3D_SUMMARY diagnostic onto `doc`
    if let Some(root) = doc.as_object_mut() {
        if !root.get("diagnostics").is_some_and(Value::is_array) {
            root.insert("diagnostics".into(), Value::Array(Vec::new()));
        }
        let diag_level = if fails > 0 {
            "error"
        } else if warns > 0 {
            "warn"
        } else {
            "info"
        };
        if let Some(diags) = root.get_mut("diagnostics").and_then(Value::as_array_mut) {
            diags.push(json!({
                "filter": "bimmux-audit",
                "level": diag_level,
                "code": "AUDIT_3D_SUMMARY",
                "message": format!(
                    "3D audit [{}] ({} elements): {} fail, {} warn {}",
                    profile, elements.len(), fails, warns, by_code_val
                ),
                "metrics": {
                    "profile": profile,
                    "fail": fails,
                    "warn": warns,
                    "total_wall_length_m": total_wall_len_r,
                    "total_floor_area_m2": total_floor_area_r,
                }
            }));
        }
    }

    Ok(json!({
        "ok": fails == 0,
        "profile": profile,
        "summary": {
            "profile": profile,
            "elements_checked": elements.len(),
            "fail": fails,
            "warn": warns,
            "by_code": by_code_val,
            "total_wall_length_m": total_wall_len_r,
            "total_floor_area_m2": total_floor_area_r,
            "scene_bbox_m": scene_bbox_m,
            "level_count": unique_lvl_zs.len(),
        },
        "diff": diff_summary,
        "elevation_anomalies": elev_anomalies_json,
        "defects": defects,
    }))
}
