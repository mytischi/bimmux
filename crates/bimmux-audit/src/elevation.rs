//! Elevation, building-envelope, and host-wall insert anomaly analyzer for Scene/BIM IR and IFC.
//!
//! Shared by `bimmux audit` and `bimmux import inspect`. Zero `.unwrap()` / `.expect()` in
//! production code.

use bimmux_geom::{
    extract_system_type_thicknesses_mm, resolve_beam_dims_mm, resolve_column_dims_mm,
    resolve_slab_thickness_with_source, resolve_wall_thickness_with_source, PrebuiltMeshMap,
};
use bimmux_ir::defaults::geometry_defaults;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};

/// Default vertical tolerance (mm) around each level band and building envelope top.
pub const DEFAULT_LEVEL_TOLERANCE_MM: f64 = 1000.0;

/// Clearance tolerance (mm) around a host wall's 3D AABB for wall-hosted inserts (doors, windows,
/// openings, curtain panels) to account for window frames, sills, and wall-face trim protrusions.
pub const DEFAULT_INSERT_HOST_CLEARANCE_MM: f64 = 100.0;

const FALLBACK_STOREY_HEIGHT_MM: f64 = 4000.0;
const MIN_STOREY_GAP_MM: f64 = 1500.0;
const LEVEL_DEDUP_EPS_MM: f64 = 5.0;
const SHIFT_QUANTIZE_MM: f64 = 10.0;
const MAX_SAMPLE_KEYS: usize = 5;

pub const CODE_OUTSIDE_LEVEL_BAND: &str = "ELEMENT_OUTSIDE_LEVEL_BAND";
pub const CODE_ABOVE_BUILDING: &str = "ELEMENT_ABOVE_BUILDING";
pub const CODE_INSERT_OUTSIDE_HOST_WALL: &str = "INSERT_OUTSIDE_HOST_WALL";

#[derive(Debug, Clone, Copy)]
struct Aabb3 {
    min: [f64; 3],
    max: [f64; 3],
}

impl Aabb3 {
    fn from_points(pts: &[[f64; 3]]) -> Option<Self> {
        let mut mn = [f64::INFINITY; 3];
        let mut mx = [f64::NEG_INFINITY; 3];
        let mut any = false;
        for p in pts {
            if !p[0].is_finite() || !p[1].is_finite() || !p[2].is_finite() {
                continue;
            }
            any = true;
            for k in 0..3 {
                mn[k] = mn[k].min(p[k]);
                mx[k] = mx[k].max(p[k]);
            }
        }
        any.then_some(Self { min: mn, max: mx })
    }

    fn center(self) -> [f64; 3] {
        [
            0.5 * (self.min[0] + self.max[0]),
            0.5 * (self.min[1] + self.max[1]),
            0.5 * (self.min[2] + self.max[2]),
        ]
    }
}

#[derive(Debug, Clone, Copy)]
struct HostWallGeom {
    bbox: Aabb3,
    /// Unit horizontal axis along the wall length, if known.
    dir_xy: [f64; 2],
    /// Unit horizontal normal perpendicular to the wall length.
    normal_xy: [f64; 2],
    thickness_mm: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ElevationAnomalyItem {
    pub el_idx: usize,
    pub sync_key: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_sync_key: Option<String>,
    pub code: String,
    pub status: String,
    pub delta_z_mm: f64,
    pub dist_mm: f64,
    pub z_min_mm: f64,
    pub z_max_mm: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_z_min_mm: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_z_max_mm: Option<f64>,
    pub location_mm: [f64; 3],
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupedElevationAnomaly {
    pub code: String,
    pub status: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level: Option<String>,
    pub count: usize,
    pub delta_z_mm: f64,
    pub dist_mm: f64,
    pub z_min_mm: f64,
    pub z_max_mm: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_z_min_mm: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_z_max_mm: Option<f64>,
    pub sample_keys: Vec<String>,
    pub location_mm: [f64; 3],
    pub summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ElevationAnalysis {
    pub level_tolerance_mm: f64,
    pub level_count: usize,
    pub typical_storey_height_mm: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub building_z_min_mm: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub building_z_max_mm: Option<f64>,
    pub total_anomalies: usize,
    pub groups: Vec<GroupedElevationAnomaly>,
    #[serde(skip_serializing)]
    pub items: Vec<ElevationAnomalyItem>,
}

fn round_n(v: f64, decimals: i32) -> f64 {
    let f = 10f64.powi(decimals);
    let r = (v * f).round() / f;
    if r == 0.0 {
        0.0
    } else {
        r
    }
}

fn as_finite_f64(val: Option<&Value>) -> Option<f64> {
    let v = val?;
    if v.is_boolean() {
        return None;
    }
    let n = v.as_f64()?;
    n.is_finite().then_some(n)
}

fn as_pt_mm(val: Option<&Value>, to_mm: f64) -> Option<([f64; 3], bool)> {
    let arr = val?.as_array()?;
    if arr.len() != 2 && arr.len() != 3 {
        return None;
    }
    let x = as_finite_f64(arr.first())? * to_mm;
    let y = as_finite_f64(arr.get(1))? * to_mm;
    let (z, has_z) = if let Some(zv) = arr.get(2) {
        (as_finite_f64(Some(zv))? * to_mm, true)
    } else {
        (0.0, false)
    };
    Some(([x, y, z], has_z))
}

fn curve_pts_mm(curve: &Value, to_mm: f64) -> (Vec<[f64; 3]>, bool) {
    let Some(obj) = curve.as_object() else {
        return (Vec::new(), false);
    };
    let ct = obj
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    let mut out = Vec::new();
    let mut any_z = false;
    match ct.as_str() {
        "line" => {
            if let (Some((p0, z0)), Some((p1, z1))) = (
                as_pt_mm(obj.get("start"), to_mm),
                as_pt_mm(obj.get("end"), to_mm),
            ) {
                any_z = z0 || z1;
                out.push(p0);
                out.push(p1);
            }
        }
        "arc" => {
            if let (Some((p0, z0)), Some((pm, zm)), Some((p1, z1))) = (
                as_pt_mm(obj.get("start"), to_mm),
                as_pt_mm(obj.get("mid"), to_mm),
                as_pt_mm(obj.get("end"), to_mm),
            ) {
                any_z = z0 || zm || z1;
                out.push(p0);
                out.push(pm);
                out.push(p1);
            }
        }
        "nurbs" => {
            if let Some(arr) = obj.get("control_points").and_then(Value::as_array) {
                for p in arr {
                    if let Some((pt, hz)) = as_pt_mm(Some(p), to_mm) {
                        any_z |= hz;
                        out.push(pt);
                    }
                }
            }
        }
        _ => {}
    }
    (out, any_z)
}

fn ifc_class_str(el: &Value) -> Option<&str> {
    el.get("extensions")
        .and_then(|e| e.get("ifc"))
        .and_then(|i| i.get("class"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn effective_kind(el: &Value) -> String {
    let raw_kind = el
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if matches!(raw_kind.as_str(), "direct_shape" | "component_family" | "") {
        if let Some(cls) = ifc_class_str(el) {
            return cls.to_string();
        }
    }
    raw_kind
}

fn is_datum_or_non_3d(el: &Value) -> bool {
    let kind = el
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if matches!(
        kind.as_str(),
        "level"
            | "grid"
            | "property_line"
            | "room_separator"
            | "annotation"
            | "tag"
            | "dimension"
            | "text_note"
            | "detail_line"
            | "filled_region"
            | "symbol_2d"
            | "viewport"
            | "sheet"
            | "view"
            | "area"
            | "room"
            | "toposolid"
    ) {
        return true;
    }
    if let Some(cls) = ifc_class_str(el) {
        if matches!(
            cls,
            "IfcBuildingStorey"
                | "IfcGrid"
                | "IfcAnnotation"
                | "IfcSpace"
                | "IfcSite"
                | "IfcProject"
                | "IfcBuilding"
        ) {
            return true;
        }
    }
    false
}

fn is_primary_structural_element(el: &Value) -> bool {
    let kind = el
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if matches!(
        kind.as_str(),
        "wall" | "curtain_wall" | "floor" | "roof" | "ceiling" | "column" | "beam" | "stair" | "ramp"
    ) {
        return true;
    }
    if let Some(cls) = ifc_class_str(el) {
        if matches!(
            cls,
            "IfcWall"
                | "IfcWallStandardCase"
                | "IfcCurtainWall"
                | "IfcSlab"
                | "IfcRoof"
                | "IfcColumn"
                | "IfcBeam"
                | "IfcStair"
                | "IfcStairFlight"
                | "IfcRamp"
                | "IfcCovering"
        ) {
            return true;
        }
    }
    if let Some(cat) = el.get("category").and_then(Value::as_str) {
        let low = cat.trim().to_ascii_lowercase();
        if matches!(
            low.as_str(),
            "ost_walls"
                | "ost_floors"
                | "ost_roofs"
                | "ost_ceilings"
                | "ost_columns"
                | "ost_structuralcolumns"
                | "ost_structuralframing"
                | "ost_stairs"
                | "ost_ramps"
        ) {
            return true;
        }
    }
    false
}

fn is_host_wall_element(el: &Value) -> bool {
    let kind = el
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if matches!(kind.as_str(), "wall" | "curtain_wall") {
        return true;
    }
    if let Some(cls) = ifc_class_str(el) {
        if matches!(cls, "IfcWall" | "IfcWallStandardCase" | "IfcCurtainWall") {
            return true;
        }
    }
    if matches!(kind.as_str(), "direct_shape" | "component_family") {
        if let Some(cat) = el.get("category").and_then(Value::as_str) {
            if cat.trim().eq_ignore_ascii_case("ost_walls") {
                return true;
            }
        }
    }
    false
}

fn host_key_of(el: &Value) -> Option<&str> {
    el.get("host_sync_key")
        .or_else(|| el.get("host"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn is_wall_insert_candidate(el: &Value) -> bool {
    let kind = el
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if matches!(
        kind.as_str(),
        "door" | "window" | "opening" | "curtain_panel"
    ) {
        return true;
    }
    if let Some(cls) = ifc_class_str(el) {
        if matches!(cls, "IfcDoor" | "IfcWindow" | "IfcOpeningElement") {
            return true;
        }
    }
    if let Some(cat) = el.get("category").and_then(Value::as_str) {
        let low = cat.trim().to_ascii_lowercase();
        if matches!(
            low.as_str(),
            "ost_doors" | "ost_windows" | "ost_curtainwallpanels" | "doors" | "windows"
        ) {
            return true;
        }
    }
    if kind == "family_instance" {
        if el.get("cell").is_some() {
            return true;
        }
        for field in [
            el.get("family_name"),
            el.get("type_name"),
            el.get("sync_key"),
            el.get("name"),
        ] {
            if let Some(s) = field.and_then(Value::as_str) {
                let low = s.to_lowercase();
                if low.contains("door")
                    || low.contains("window")
                    || low.contains("opening")
                    || low.contains("panel")
                    || low.contains("двер")
                    || low.contains("окн")
                    || low.contains("окон")
                    || low.contains("витраж")
                {
                    return true;
                }
            }
        }
    }
    false
}

fn level_name_of(el: &Value) -> Option<String> {
    el.get("level")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
}

/// Build lowercase level-name -> elevation_mm map and sorted unique level elevations (in mm)
/// from both top-level `doc.levels[]` and `doc.elements[]` (`kind == "level"`).
fn extract_levels_mm(doc: &Value, to_mm: f64) -> (HashMap<String, f64>, Vec<f64>) {
    let mut map: HashMap<String, f64> = HashMap::new();
    let mut raw_elevs: Vec<f64> = Vec::new();

    let mut register_level = |obj: &serde_json::Map<String, Value>| {
        let elev_mm = as_finite_f64(obj.get("elevation_mm"))
            .or_else(|| as_finite_f64(obj.get("elevation")).map(|e| e * to_mm))
            .unwrap_or(0.0);
        raw_elevs.push(elev_mm);
        for cand in [
            obj.get("name"),
            obj.get("sync_key"),
            obj.get("parameters").and_then(|p| p.get("name")),
            obj.get("params").and_then(|p| p.get("name")),
        ] {
            if let Some(s) = cand.and_then(Value::as_str) {
                let t = s.trim();
                if !t.is_empty() {
                    map.insert(t.to_lowercase(), elev_mm);
                }
            }
        }
    };

    if let Some(lvls) = doc.get("levels").and_then(Value::as_array) {
        for item in lvls {
            if let Some(obj) = item.as_object() {
                register_level(obj);
            }
        }
    }

    if let Some(els) = doc.get("elements").and_then(Value::as_array) {
        for el in els {
            if el
                .get("kind")
                .and_then(Value::as_str)
                .is_some_and(|k| k.eq_ignore_ascii_case("level"))
            {
                if let Some(obj) = el.as_object() {
                    register_level(obj);
                }
            }
        }
    }

    raw_elevs.sort_by(f64::total_cmp);
    let mut unique_elevs: Vec<f64> = Vec::with_capacity(raw_elevs.len());
    for z in raw_elevs {
        if unique_elevs
            .last()
            .is_none_or(|&prev| (z - prev).abs() > LEVEL_DEDUP_EPS_MM)
        {
            unique_elevs.push(z);
        }
    }

    (map, unique_elevs)
}

fn compute_typical_storey_height_mm(unique_elevs: &[f64]) -> f64 {
    if unique_elevs.len() < 2 {
        return FALLBACK_STOREY_HEIGHT_MM;
    }
    let mut storey_gaps: Vec<f64> = Vec::new();
    let mut small_gaps: Vec<f64> = Vec::new();
    for w in unique_elevs.windows(2) {
        let diff = w[1] - w[0];
        if diff >= MIN_STOREY_GAP_MM {
            storey_gaps.push(diff);
        } else if diff > 100.0 {
            small_gaps.push(diff);
        }
    }
    let chosen = if !storey_gaps.is_empty() {
        &mut storey_gaps
    } else if !small_gaps.is_empty() {
        &mut small_gaps
    } else {
        return FALLBACK_STOREY_HEIGHT_MM;
    };
    chosen.sort_by(f64::total_cmp);
    let mid = chosen.len() / 2;
    if chosen.len() % 2 == 1 {
        chosen[mid]
    } else {
        0.5 * (chosen[mid - 1] + chosen[mid])
    }
}

fn level_band_mm(elev_mm: f64, unique_elevs: &[f64], typical_storey_height_mm: f64) -> (f64, f64) {
    // Skip sub-storey gaps (e.g. dual SSL/FFL or plinth/entry levels < 1500 mm apart) so a lower
    // datum on the same storey still spans the full storey height up to the next real storey.
    for &e in unique_elevs {
        if e - elev_mm >= MIN_STOREY_GAP_MM {
            return (elev_mm, e);
        }
    }
    (elev_mm, elev_mm + typical_storey_height_mm)
}

fn extract_explicit_mesh_or_bbox_mm(
    el: &Value,
    prebuilt: Option<&PrebuiltMeshMap>,
    to_mm: f64,
) -> Option<Aabb3> {
    if let Some(pmap) = prebuilt {
        if let Some(sk) = el.get("sync_key").and_then(Value::as_str) {
            if let Some(pg) = pmap.get(sk) {
                let mn = pg.summary.bbox_min_m;
                let mx = pg.summary.bbox_max_m;
                if mn.iter().all(|v| v.is_finite()) && mx.iter().all(|v| v.is_finite()) {
                    return Some(Aabb3 {
                        min: [mn[0] * 1000.0, mn[1] * 1000.0, mn[2] * 1000.0],
                        max: [mx[0] * 1000.0, mx[1] * 1000.0, mx[2] * 1000.0],
                    });
                }
            }
        }
    }

    if let Some(bb) = el.get("bbox") {
        if let Some(bb_obj) = bb.as_object() {
            if let (Some((mn, _)), Some((mx, _))) = (
                as_pt_mm(bb_obj.get("min"), to_mm),
                as_pt_mm(bb_obj.get("max"), to_mm),
            ) {
                return Aabb3::from_points(&[mn, mx]);
            }
        } else if let Some(bb_arr) = bb.as_array() {
            if bb_arr.len() == 2 {
                if let (Some((mn, _)), Some((mx, _))) = (
                    as_pt_mm(bb_arr.first(), to_mm),
                    as_pt_mm(bb_arr.get(1), to_mm),
                ) {
                    return Aabb3::from_points(&[mn, mx]);
                }
            }
        }
    }

    let mut verts: Vec<[f64; 3]> = Vec::new();
    for mesh_opt in [
        el.get("mesh"),
        el.get("geometry_ref").and_then(|g| g.get("fallback_mesh")),
    ] {
        if let Some(v_arr) = mesh_opt
            .and_then(|m| m.get("vertices"))
            .and_then(Value::as_array)
        {
            for v in v_arr {
                if let Some((pt, _)) = as_pt_mm(Some(v), to_mm) {
                    verts.push(pt);
                }
            }
        }
    }
    if let Some(parts) = el.get("mesh_parts").and_then(Value::as_array) {
        for part in parts {
            if let Some(v_arr) = part.get("vertices").and_then(Value::as_array) {
                for v in v_arr {
                    if let Some((pt, _)) = as_pt_mm(Some(v), to_mm) {
                        verts.push(pt);
                    }
                }
            }
        }
    }
    if !verts.is_empty() {
        return Aabb3::from_points(&verts);
    }
    None
}

/// Resolve an element's world Z (mm) from an optional explicit Z coordinate, its assigned level
/// elevation, and an optional vertical offset (`offset` / `base_offset`), matching `audit.rs`,
/// `bimmux-geom`, `bimmux_py`, and Revit conventions:
/// - `bimmux_py` pads 2D sketches to `[x, y, 0.0]` and sets `offset: 0.0` / `base_offset: 0.0`,
///   so `explicit_z == Some(0.0)` on a non-zero level resolves to `level_z + offset`.
/// - A non-zero `offset` / `base_offset` applies relative to `level_z` when a level is known.
/// - Genuinely non-zero explicit Z coordinates (e.g. `12900.0`) without an overriding offset are
///   preserved so shifted elements are still detected.
fn resolve_z_with_offset(
    explicit_z: Option<f64>,
    level_z: Option<f64>,
    offset_mm: Option<f64>,
) -> f64 {
    let off = offset_mm.unwrap_or(0.0);
    match level_z {
        Some(lz) => {
            if off.abs() > 1e-6 {
                lz + off
            } else if let Some(zc) = explicit_z {
                if zc.abs() <= 1e-3 {
                    lz
                } else {
                    zc
                }
            } else {
                lz
            }
        }
        None => explicit_z.unwrap_or(0.0) + off,
    }
}

fn param_length_mm(el: &Value, keys: &[&str], mm_keys: &[&str], to_mm: f64) -> Option<f64> {
    for &k in mm_keys {
        if let Some(v) = as_finite_f64(el.get(k)) {
            if v > 0.0 {
                return Some(v);
            }
        }
    }
    for &k in keys {
        if let Some(v) = as_finite_f64(el.get(k)) {
            if v > 0.0 {
                return Some(v * to_mm);
            }
        }
    }
    for container in ["parameters", "params"] {
        if let Some(obj) = el.get(container).and_then(Value::as_object) {
            for &k in mm_keys {
                if let Some(v) = as_finite_f64(obj.get(k)) {
                    if v > 0.0 {
                        return Some(v);
                    }
                }
            }
            for &k in keys {
                if let Some(v) = as_finite_f64(obj.get(k)) {
                    if v > 0.0 {
                        return Some(v * to_mm);
                    }
                }
            }
        }
    }
    None
}

fn extract_wall_geom_mm(
    el: &Value,
    levels_mm: &HashMap<String, f64>,
    sys_thick_mm: &HashMap<(String, String), f64>,
    prebuilt: Option<&PrebuiltMeshMap>,
    to_mm: f64,
) -> Option<HostWallGeom> {
    let defs = geometry_defaults();
    let explicit = extract_explicit_mesh_or_bbox_mm(el, prebuilt, to_mm);

    let mut cpts: Vec<[f64; 3]> = Vec::new();
    let mut has_z = false;
    if let Some(c) = el.get("curve") {
        let (pts, hz) = curve_pts_mm(c, to_mm);
        cpts = pts;
        has_z = hz;
    } else if let (Some((p0, z0)), Some((p1, z1))) = (
        as_pt_mm(el.get("start"), to_mm),
        as_pt_mm(el.get("end"), to_mm),
    ) {
        cpts = vec![p0, p1];
        has_z = z0 || z1;
    }

    if let Some(bb) = explicit {
        let (dir_xy, normal_xy, thickness_mm) = if cpts.len() >= 2 {
            let p0 = cpts[0];
            let p1 = cpts[cpts.len() - 1];
            let dx = p1[0] - p0[0];
            let dy = p1[1] - p0[1];
            let len = dx.hypot(dy);
            let dir = if len > 1e-6 {
                [dx / len, dy / len]
            } else {
                [1.0, 0.0]
            };
            let thick =
                resolve_wall_thickness_with_source(el, to_mm, Some(sys_thick_mm), None).mm;
            (dir, [-dir[1], dir[0]], thick)
        } else {
            let dx = bb.max[0] - bb.min[0];
            let dy = bb.max[1] - bb.min[1];
            if dx >= dy {
                ([1.0, 0.0], [0.0, 1.0], dy.max(defs.wall_thickness_mm))
            } else {
                ([0.0, 1.0], [-1.0, 0.0], dx.max(defs.wall_thickness_mm))
            }
        };
        return Some(HostWallGeom {
            bbox: bb,
            dir_xy,
            normal_xy,
            thickness_mm,
        });
    }

    if cpts.len() < 2 {
        return None;
    }
    let lvl_z = level_name_of(el).and_then(|l| levels_mm.get(&l.to_lowercase()).copied());
    let base_off = as_finite_f64(el.get("base_offset")).map(|v| v * to_mm);
    let z0 = resolve_z_with_offset(has_z.then_some(cpts[0][2]), lvl_z, base_off);

    let top_lvl_z = el
        .get("top_level")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|t| levels_mm.get(&t.to_lowercase()).copied());
    let top_off = as_finite_f64(el.get("top_offset")).unwrap_or(0.0) * to_mm;
    let height_mm = param_length_mm(el, &["height"], &["height_mm"], to_mm)
        .unwrap_or(defs.wall_default_height_mm);
    let z1 = match top_lvl_z {
        Some(tz) if tz + top_off > z0 + 1.0 => tz + top_off,
        _ => z0 + height_mm,
    };

    let thick = resolve_wall_thickness_with_source(el, to_mm, Some(sys_thick_mm), None).mm;
    let hw = 0.5 * thick;
    let p_first = cpts[0];
    let p_last = cpts[cpts.len() - 1];
    let dx = p_last[0] - p_first[0];
    let dy = p_last[1] - p_first[1];
    let len = dx.hypot(dy);
    let dir_xy = if len > 1e-6 {
        [dx / len, dy / len]
    } else {
        [1.0, 0.0]
    };
    let normal_xy = [-dir_xy[1], dir_xy[0]];

    let mut corners = Vec::with_capacity(cpts.len() * 4);
    for p in &cpts {
        let nx = normal_xy[0] * hw;
        let ny = normal_xy[1] * hw;
        corners.push([p[0] + nx, p[1] + ny, z0]);
        corners.push([p[0] - nx, p[1] - ny, z0]);
        corners.push([p[0] + nx, p[1] + ny, z1]);
        corners.push([p[0] - nx, p[1] - ny, z1]);
    }
    let bbox = Aabb3::from_points(&corners)?;
    Some(HostWallGeom {
        bbox,
        dir_xy,
        normal_xy,
        thickness_mm: thick,
    })
}

fn extract_element_aabb_mm(
    el: &Value,
    levels_mm: &HashMap<String, f64>,
    sys_thick_mm: &HashMap<(String, String), f64>,
    host_walls: &HashMap<String, HostWallGeom>,
    prebuilt: Option<&PrebuiltMeshMap>,
    to_mm: f64,
) -> Option<(Aabb3, bool)> {
    // 1. Explicit geometry (prebuilt IFC mesh, bbox, inline mesh, mesh_parts) takes precedence.
    if let Some(bb) = extract_explicit_mesh_or_bbox_mm(el, prebuilt, to_mm) {
        return Some((bb, true));
    }

    let defs = geometry_defaults();
    let kind = el
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let lvl_z = level_name_of(el).and_then(|l| levels_mm.get(&l.to_lowercase()).copied());

    match kind.as_str() {
        "wall" | "curtain_wall" => {
            let wg = extract_wall_geom_mm(el, levels_mm, sys_thick_mm, prebuilt, to_mm)?;
            Some((wg.bbox, false))
        }
        "floor" | "roof" | "ceiling" => {
            let mut pts: Vec<[f64; 3]> = Vec::new();
            let mut any_z = false;
            if let Some(bnd) = el.get("boundary").and_then(Value::as_array) {
                for seg in bnd {
                    if seg.is_object() {
                        let (spts, hz) = curve_pts_mm(seg, to_mm);
                        any_z |= hz;
                        pts.extend(spts);
                    } else if let Some((pt, hz)) = as_pt_mm(Some(seg), to_mm) {
                        any_z |= hz;
                        pts.push(pt);
                    }
                }
            }
            if pts.is_empty() {
                return None;
            }
            let off = as_finite_f64(el.get("offset")).map(|v| v * to_mm);
            let z_ref = resolve_z_with_offset(any_z.then_some(pts[0][2]), lvl_z, off);
            let thick =
                resolve_slab_thickness_with_source(el, &kind, to_mm, Some(sys_thick_mm), None).mm;
            let (z0, z1) = if kind == "roof" {
                (z_ref, z_ref + thick)
            } else {
                (z_ref - thick, z_ref)
            };
            let base_bb = Aabb3::from_points(&pts)?;
            Some((
                Aabb3 {
                    min: [base_bb.min[0], base_bb.min[1], z0],
                    max: [base_bb.max[0], base_bb.max[1], z1],
                },
                false,
            ))
        }
        "column" => {
            let (p0, has_z) = as_pt_mm(
                el.get("base_point")
                    .or_else(|| el.get("base"))
                    .or_else(|| el.get("location")),
                to_mm,
            )?;
            let base_off = as_finite_f64(el.get("base_offset")).map(|v| v * to_mm);
            let z0 = resolve_z_with_offset(has_z.then_some(p0[2]), lvl_z, base_off);
            let top_lvl_z = el
                .get("top_level")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .and_then(|t| levels_mm.get(&t.to_lowercase()).copied());
            let top_off = as_finite_f64(el.get("top_offset")).unwrap_or(0.0) * to_mm;
            let p1 = if let Some((tp, _)) =
                as_pt_mm(el.get("top_point").or_else(|| el.get("top")), to_mm)
            {
                tp
            } else if let Some(tz) = top_lvl_z {
                [p0[0], p0[1], tz + top_off]
            } else {
                let h = param_length_mm(el, &["height"], &["height_mm"], to_mm)
                    .unwrap_or(defs.column_default_height_mm);
                [p0[0], p0[1], z0 + h]
            };
            let (cw, cd) = resolve_column_dims_mm(el, to_mm, None);
            let hw = 0.5 * cw;
            let hd = 0.5 * cd;
            Some((
                Aabb3 {
                    min: [p0[0].min(p1[0]) - hw, p0[1].min(p1[1]) - hd, z0.min(p1[2])],
                    max: [p0[0].max(p1[0]) + hw, p0[1].max(p1[1]) + hd, z0.max(p1[2])],
                },
                false,
            ))
        }
        "beam" => {
            let mut cpts: Vec<[f64; 3]> = Vec::new();
            let mut has_z = false;
            if let Some(c) = el.get("curve") {
                let (pts, hz) = curve_pts_mm(c, to_mm);
                cpts = pts;
                has_z = hz;
            } else if let (Some((p0, z0)), Some((p1, z1))) = (
                as_pt_mm(el.get("start"), to_mm),
                as_pt_mm(el.get("end"), to_mm),
            ) {
                cpts = vec![p0, p1];
                has_z = z0 || z1;
            }
            if cpts.len() < 2 {
                return None;
            }
            if !has_z || (lvl_z.is_some() && cpts.iter().all(|p| p[2].abs() <= 1e-3)) {
                let z = lvl_z.unwrap_or(0.0);
                for p in &mut cpts {
                    p[2] = z;
                }
            }
            let bb = Aabb3::from_points(&cpts)?;
            let (bw, bh) = resolve_beam_dims_mm(el, to_mm, None);
            let hw = 0.5 * bw;
            Some((
                Aabb3 {
                    min: [bb.min[0] - hw, bb.min[1] - hw, bb.min[2] - bh],
                    max: [bb.max[0] + hw, bb.max[1] + hw, bb.max[2]],
                },
                false,
            ))
        }
        "stair" | "ramp" | "railing" => {
            let mesh = match kind.as_str() {
                "stair" => bimmux_geom::build_stair_mesh(el, to_mm, levels_mm),
                "ramp" => bimmux_geom::build_ramp_mesh(el, to_mm, levels_mm),
                _ => bimmux_geom::build_railing_mesh(el, to_mm, levels_mm, None),
            }?;
            let bb = Aabb3::from_points(&mesh.0)?;
            Some((bb, false))
        }
        "pipe" | "duct" | "cable_tray" | "conduit" => {
            let mut cpts: Vec<[f64; 3]> = Vec::new();
            if let Some(c) = el.get("curve") {
                cpts = curve_pts_mm(c, to_mm).0;
            }
            if cpts.len() < 2 {
                if let (Some((p0, _)), Some((p1, _))) = (
                    as_pt_mm(el.get("start"), to_mm),
                    as_pt_mm(el.get("end"), to_mm),
                ) {
                    cpts = vec![p0, p1];
                }
            }
            if cpts.len() < 2 {
                return None;
            }
            let bb = Aabb3::from_points(&cpts)?;
            let pad = 100.0;
            Some((
                Aabb3 {
                    min: [bb.min[0] - pad, bb.min[1] - pad, bb.min[2] - pad],
                    max: [bb.max[0] + pad, bb.max[1] + pad, bb.max[2] + pad],
                },
                false,
            ))
        }
        "mep_equipment" => {
            let (p, has_z) = as_pt_mm(el.get("location"), to_mm)?;
            let off = as_finite_f64(el.get("offset")).map(|v| v * to_mm);
            let z0 = resolve_z_with_offset(has_z.then_some(p[2]), lvl_z, off);
            let w = as_finite_f64(el.get("width_mm")).unwrap_or(defs.mep_equipment_size_mm[0]);
            let d = as_finite_f64(el.get("depth_mm")).unwrap_or(defs.mep_equipment_size_mm[1]);
            let h = as_finite_f64(el.get("height_mm")).unwrap_or(defs.mep_equipment_size_mm[2]);
            Some((
                Aabb3 {
                    min: [p[0] - 0.5 * w, p[1] - 0.5 * d, z0],
                    max: [p[0] + 0.5 * w, p[1] + 0.5 * d, z0 + h],
                },
                false,
            ))
        }
        "door" | "window" | "opening" | "curtain_panel" | "family_instance" => {
            // Curtain-wall cell-hosted inserts without explicit geometry derive their world position
            // from the curtain wall grid, not a placeholder `[0, 0, 0]` location.
            if el.get("cell").is_some() {
                return None;
            }
            if let Some(apts) = el.get("adaptive_points").and_then(Value::as_array) {
                let pts: Vec<[f64; 3]> = apts
                    .iter()
                    .filter_map(|p| as_pt_mm(Some(p), to_mm).map(|(pt, _)| pt))
                    .collect();
                if let Some(bb) = Aabb3::from_points(&pts) {
                    return Some((bb, false));
                }
            }
            let (loc, has_z) = as_pt_mm(
                el.get("location")
                    .or_else(|| el.get("base_point"))
                    .or_else(|| el.get("base"))
                    .or_else(|| el.get("center")),
                to_mm,
            )?;

            let sill_opt = as_finite_f64(el.get("sill_height_mm"))
                .or_else(|| as_finite_f64(el.get("sill_height")).map(|v| v * to_mm));
            let z_base = if let Some(sill_mm) = sill_opt {
                if let Some(lz) = lvl_z {
                    lz + sill_mm
                } else if let Some(hw) = host_key_of(el).and_then(|hk| host_walls.get(hk)) {
                    hw.bbox.min[2] + sill_mm
                } else {
                    loc[2] + sill_mm
                }
            } else {
                let off = as_finite_f64(el.get("offset")).map(|v| v * to_mm);
                resolve_z_with_offset(has_z.then_some(loc[2]), lvl_z, off)
            };

            let default_h = match kind.as_str() {
                "door" | "opening" => 2100.0,
                "window" => 1200.0,
                "curtain_panel" => 1500.0,
                _ => 500.0,
            };
            let h_mm = param_length_mm(
                el,
                &["height", "Height", "Rough Height"],
                &["height_mm"],
                to_mm,
            )
            .unwrap_or(default_h);

            // If hosted on a known wall, orient parametric width along the wall axis and depth
            // across the wall thickness so perpendicular walls never cause false XY overhang.
            if let Some(hw) = host_key_of(el).and_then(|hk| host_walls.get(hk)) {
                let w_mm = param_length_mm(
                    el,
                    &["width", "Width", "Rough Width"],
                    &["width_mm"],
                    to_mm,
                )
                .unwrap_or(match kind.as_str() {
                    "door" => 900.0,
                    "window" => 1200.0,
                    "opening" | "curtain_panel" => 1000.0,
                    _ => 200.0,
                });
                let d_mm = param_length_mm(el, &["depth", "thickness"], &["depth_mm", "thickness_mm"], to_mm)
                    .unwrap_or(hw.thickness_mm.min(300.0));
                let half_w = 0.5 * w_mm;
                let half_d = 0.5 * d_mm;
                let mut corners = Vec::with_capacity(8);
                for &sw in &[-1.0, 1.0] {
                    for &sd in &[-1.0, 1.0] {
                        let x = loc[0] + sw * half_w * hw.dir_xy[0] + sd * half_d * hw.normal_xy[0];
                        let y = loc[1] + sw * half_w * hw.dir_xy[1] + sd * half_d * hw.normal_xy[1];
                        corners.push([x, y, z_base]);
                        corners.push([x, y, z_base + h_mm]);
                    }
                }
                return Aabb3::from_points(&corners).map(|bb| (bb, false));
            }

            let half_xy = 0.5
                * param_length_mm(el, &["width", "Width"], &["width_mm"], to_mm).unwrap_or(500.0);
            Some((
                Aabb3 {
                    min: [loc[0] - half_xy, loc[1] - half_xy, z_base],
                    max: [loc[0] + half_xy, loc[1] + half_xy, z_base + h_mm],
                },
                false,
            ))
        }
        _ => None,
    }
}

/// Compute robust building Z envelope `[bldg_z_min, bldg_z_max]` (mm) from primary structural /
/// architectural elements, ignoring disconnected extreme vertical outliers.
fn compute_building_z_envelope_mm(
    primary_z_spans: &[(f64, f64)],
    unique_elevs: &[f64],
    typical_storey_height_mm: f64,
    tol_mm: f64,
) -> Option<(f64, f64)> {
    let top_level_cap = unique_elevs
        .last()
        .map(|&top_z| top_z + typical_storey_height_mm + tol_mm);

    let mut filtered: Vec<(f64, f64)> = primary_z_spans
        .iter()
        .copied()
        .filter(|&(z0, z1)| {
            z0.is_finite()
                && z1.is_finite()
                && top_level_cap.is_none_or(|cap| z0 <= cap)
        })
        .collect();

    if filtered.is_empty() {
        // Fallback to level envelope if levels are declared
        let first = *unique_elevs.first()?;
        let last = *unique_elevs.last()?;
        return Some((first, last + typical_storey_height_mm));
    }

    filtered.sort_by(|a, b| a.0.total_cmp(&b.0));

    // Merge into vertical continuity clusters; pick the largest cluster (tie-break: lowest Z)
    // so an isolated rogue wall/slab floating tens of meters up cannot mask floating anomalies.
    let bridge_gap_mm = typical_storey_height_mm.max(FALLBACK_STOREY_HEIGHT_MM) + tol_mm;
    let mut clusters: Vec<(usize, f64, f64)> = Vec::new();
    for (z0, z1) in filtered {
        if let Some(last) = clusters.last_mut() {
            if z0 <= last.2 + bridge_gap_mm {
                last.0 += 1;
                last.1 = last.1.min(z0);
                last.2 = last.2.max(z1);
                continue;
            }
        }
        clusters.push((1, z0, z1));
    }

    let best = clusters.into_iter().max_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| b.1.total_cmp(&a.1))
    })?;
    Some((best.1, best.2))
}

fn format_signed_mm(v: f64) -> String {
    let r = round_n(v, 0);
    if r >= 0.0 {
        format!("+{:.0}mm", r)
    } else {
        format!("{:.0}mm", r)
    }
}

fn code_sort_rank(code: &str) -> u8 {
    match code {
        CODE_ABOVE_BUILDING => 0,
        CODE_INSERT_OUTSIDE_HOST_WALL => 1,
        CODE_OUTSIDE_LEVEL_BAND => 2,
        _ => 3,
    }
}

fn group_anomalies(items: &[ElevationAnomalyItem]) -> Vec<GroupedElevationAnomaly> {
    // Grouping key: (code, kind, level, quantized delta_z_mm to 10mm)
    #[derive(PartialEq, Eq, PartialOrd, Ord)]
    struct GroupKey {
        rank: u8,
        code: String,
        kind: String,
        level: Option<String>,
        quantized_dz_mm: i64,
    }

    let mut buckets: BTreeMap<GroupKey, Vec<&ElevationAnomalyItem>> = BTreeMap::new();
    for item in items {
        let q = (item.delta_z_mm / SHIFT_QUANTIZE_MM).round() as i64 * (SHIFT_QUANTIZE_MM as i64);
        let key = GroupKey {
            rank: code_sort_rank(&item.code),
            code: item.code.clone(),
            kind: item.kind.clone(),
            level: item.level.clone(),
            quantized_dz_mm: q,
        };
        buckets.entry(key).or_default().push(item);
    }

    let mut groups: Vec<GroupedElevationAnomaly> = Vec::with_capacity(buckets.len());
    for (_, grp) in buckets {
        let Some(first) = grp.first() else {
            continue;
        };
        let count = grp.len();
        let n = count as f64;
        let mean_dz = round_n(grp.iter().map(|i| i.delta_z_mm).sum::<f64>() / n, 1);
        let mean_dist = round_n(grp.iter().map(|i| i.dist_mm).sum::<f64>() / n, 1);
        let z_min = round_n(
            grp.iter().map(|i| i.z_min_mm).fold(f64::INFINITY, f64::min),
            1,
        );
        let z_max = round_n(
            grp.iter()
                .map(|i| i.z_max_mm)
                .fold(f64::NEG_INFINITY, f64::max),
            1,
        );
        let loc = [
            round_n(grp.iter().map(|i| i.location_mm[0]).sum::<f64>() / n, 1),
            round_n(grp.iter().map(|i| i.location_mm[1]).sum::<f64>() / n, 1),
            round_n(grp.iter().map(|i| i.location_mm[2]).sum::<f64>() / n, 1),
        ];

        let mut keys: Vec<String> = grp.iter().map(|i| i.sync_key.clone()).collect();
        keys.sort();
        keys.dedup();
        let sample_keys: Vec<String> = keys.into_iter().take(MAX_SAMPLE_KEYS).collect();
        let sample_str = if count == 1 {
            sample_keys
                .first()
                .cloned()
                .unwrap_or_else(|| first.sync_key.clone())
        } else if count > sample_keys.len() {
            format!(
                "{}, ... (+{} more)",
                sample_keys.join(", "),
                count - sample_keys.len()
            )
        } else {
            sample_keys.join(", ")
        };

        let noun = if count == 1 { "element" } else { "elements" };
        let level_label = first
            .level
            .as_deref()
            .map(|l| format!(" on level '{}'", l))
            .unwrap_or_default();

        let summary = match first.code.as_str() {
            CODE_OUTSIDE_LEVEL_BAND => {
                let band_str = match (first.expected_z_min_mm, first.expected_z_max_mm) {
                    (Some(b0), Some(b1)) => format!("[{:.0}..{:.0}mm]", b0, b1),
                    _ => "level band".to_string(),
                };
                format!(
                    "{} {} {}{} shifted {} outside level band {} (actual Z=[{:.0}..{:.0}mm]; {})",
                    count,
                    first.kind,
                    noun,
                    level_label,
                    format_signed_mm(mean_dz),
                    band_str,
                    z_min,
                    z_max,
                    sample_str
                )
            }
            CODE_ABOVE_BUILDING => {
                let bldg_top = first.expected_z_max_mm.unwrap_or(0.0);
                let verb = if count == 1 { "floats" } else { "float" };
                format!(
                    "{} {} {}{} {} {} above building top Z={:.0}mm (actual Z=[{:.0}..{:.0}mm]; {})",
                    count,
                    first.kind,
                    noun,
                    level_label,
                    verb,
                    format_signed_mm(mean_dz),
                    bldg_top,
                    z_min,
                    z_max,
                    sample_str
                )
            }
            CODE_INSERT_OUTSIDE_HOST_WALL => {
                let insert_noun = if count == 1 { "insert" } else { "inserts" };
                let verb = if count == 1 { "lies" } else { "lie" };
                format!(
                    "{} {} {}{} {} outside host wall bounding box (delta_z={}, dist={:.0}mm; {})",
                    count,
                    first.kind,
                    insert_noun,
                    level_label,
                    verb,
                    format_signed_mm(mean_dz),
                    mean_dist,
                    sample_str
                )
            }
            _ => first.message.clone(),
        };

        groups.push(GroupedElevationAnomaly {
            code: first.code.clone(),
            status: first.status.clone(),
            kind: first.kind.clone(),
            level: first.level.clone(),
            count,
            delta_z_mm: mean_dz,
            dist_mm: mean_dist,
            z_min_mm: z_min,
            z_max_mm: z_max,
            expected_z_min_mm: first.expected_z_min_mm.map(|v| round_n(v, 1)),
            expected_z_max_mm: first.expected_z_max_mm.map(|v| round_n(v, 1)),
            sample_keys,
            location_mm: loc,
            summary,
        });
    }

    groups.sort_by(|a, b| {
        code_sort_rank(&a.code)
            .cmp(&code_sort_rank(&b.code))
            .then_with(|| b.count.cmp(&a.count))
            .then_with(|| a.level.cmp(&b.level))
            .then_with(|| a.kind.cmp(&b.kind))
            .then_with(|| a.delta_z_mm.total_cmp(&b.delta_z_mm))
    });

    groups
}

/// Analyze a Scene/BIM IR document (optionally backed by `prebuilt_meshes` from `bimmux-import`)
/// for:
/// 1. `ELEMENT_OUTSIDE_LEVEL_BAND` — 3D elements whose Z range lies completely outside their
///    assigned level's nominal storey band `[elev_i - tol, elev_{i+1} + tol]`.
/// 2. `ELEMENT_ABOVE_BUILDING` — 3D elements floating above the building's primary Z envelope top
///    plus `level_tolerance_mm`.
/// 3. `INSERT_OUTSIDE_HOST_WALL` — hosted doors/windows/openings/curtain panels whose 3D AABB
///    extends outside their host wall's 3D AABB beyond `100.0 mm` clearance.
pub fn analyze_elevations(
    doc: &Value,
    prebuilt: Option<&PrebuiltMeshMap>,
    level_tolerance_mm: f64,
) -> ElevationAnalysis {
    let tol_mm = if level_tolerance_mm.is_finite() && level_tolerance_mm >= 0.0 {
        level_tolerance_mm
    } else {
        DEFAULT_LEVEL_TOLERANCE_MM
    };
    let units = doc
        .get("units")
        .and_then(Value::as_str)
        .unwrap_or("mm")
        .trim()
        .to_ascii_lowercase();
    let to_mm = if units == "m" { 1000.0 } else { 1.0 };

    let (levels_mm, unique_elevs) = extract_levels_mm(doc, to_mm);
    let typical_storey_height_mm = compute_typical_storey_height_mm(&unique_elevs);
    let sys_thick_mm = extract_system_type_thicknesses_mm(doc);

    let elements = doc
        .get("elements")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    // Pass 1: Extract host wall geometries so hosted inserts can orient parametric boxes accurately
    // and be checked against their host wall's 3D AABB.
    let mut host_walls: HashMap<String, HostWallGeom> = HashMap::new();
    for el in elements {
        if !is_host_wall_element(el) {
            continue;
        }
        let Some(sk) = el.get("sync_key").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        if sk.is_empty() {
            continue;
        }
        if let Some(wg) = extract_wall_geom_mm(el, &levels_mm, &sys_thick_mm, prebuilt, to_mm) {
            host_walls.insert(sk.to_string(), wg);
        }
    }

    // Pass 2: Extract 3D AABBs for all non-datum elements and collect primary structural Z spans.
    let mut elem_aabbs: Vec<Option<(Aabb3, bool)>> = Vec::with_capacity(elements.len());
    let mut primary_z_spans: Vec<(f64, f64)> = Vec::new();
    for el in elements {
        if is_datum_or_non_3d(el) {
            elem_aabbs.push(None);
            continue;
        }
        let bb_opt = extract_element_aabb_mm(
            el,
            &levels_mm,
            &sys_thick_mm,
            &host_walls,
            prebuilt,
            to_mm,
        );
        if let Some((bb, _)) = bb_opt {
            if is_primary_structural_element(el) {
                primary_z_spans.push((bb.min[2], bb.max[2]));
            }
        }
        elem_aabbs.push(bb_opt);
    }

    let bldg_z =
        compute_building_z_envelope_mm(&primary_z_spans, &unique_elevs, typical_storey_height_mm, tol_mm);

    // Pass 3: Run elevation, building-envelope, and host-wall insert checks.
    let mut items: Vec<ElevationAnomalyItem> = Vec::new();
    for (idx, el) in elements.iter().enumerate() {
        let Some((bb, _explicit_geom)) = elem_aabbs.get(idx).and_then(|o| *o) else {
            continue;
        };
        let sync_key = el
            .get("sync_key")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let kind = effective_kind(el);
        let level_opt = level_name_of(el);
        let center = bb.center();

        // Check 1a: ELEMENT_OUTSIDE_LEVEL_BAND
        if let Some(ref lvl_name) = level_opt {
            if let Some(&elev_mm) = levels_mm.get(&lvl_name.to_lowercase()) {
                let (band_min, band_max) =
                    level_band_mm(elev_mm, &unique_elevs, typical_storey_height_mm);
                let delta_z = if bb.min[2] > band_max + tol_mm {
                    Some(bb.min[2] - band_max)
                } else if bb.max[2] < band_min - tol_mm {
                    Some(bb.max[2] - band_min)
                } else {
                    None
                };
                if let Some(dz) = delta_z {
                    let msg = format!(
                        "Element '{}' ({}) on level '{}' has Z=[{:.0}..{:.0}mm], {} outside level band [{:.0}..{:.0}mm].",
                        sync_key,
                        kind,
                        lvl_name,
                        bb.min[2],
                        bb.max[2],
                        format_signed_mm(dz),
                        band_min,
                        band_max
                    );
                    items.push(ElevationAnomalyItem {
                        el_idx: idx,
                        sync_key: sync_key.clone(),
                        kind: kind.clone(),
                        level: Some(lvl_name.clone()),
                        host_sync_key: host_key_of(el).map(String::from),
                        code: CODE_OUTSIDE_LEVEL_BAND.to_string(),
                        status: "warn".to_string(),
                        delta_z_mm: round_n(dz, 1),
                        dist_mm: round_n(dz.abs(), 1),
                        z_min_mm: round_n(bb.min[2], 1),
                        z_max_mm: round_n(bb.max[2], 1),
                        expected_z_min_mm: Some(round_n(band_min, 1)),
                        expected_z_max_mm: Some(round_n(band_max, 1)),
                        location_mm: [round_n(center[0], 1), round_n(center[1], 1), round_n(center[2], 1)],
                        message: msg,
                    });
                }
            }
        }

        // Check 1b: ELEMENT_ABOVE_BUILDING
        if let Some((bldg_min, bldg_max)) = bldg_z {
            if bb.min[2] > bldg_max + tol_mm {
                let dz = bb.min[2] - bldg_max;
                let msg = format!(
                    "Element '{}' ({}) floats {} above building top Z={:.0}mm (actual Z=[{:.0}..{:.0}mm]).",
                    sync_key,
                    kind,
                    format_signed_mm(dz),
                    bldg_max,
                    bb.min[2],
                    bb.max[2]
                );
                items.push(ElevationAnomalyItem {
                    el_idx: idx,
                    sync_key: sync_key.clone(),
                    kind: kind.clone(),
                    level: level_opt.clone(),
                    host_sync_key: host_key_of(el).map(String::from),
                    code: CODE_ABOVE_BUILDING.to_string(),
                    status: "fail".to_string(),
                    delta_z_mm: round_n(dz, 1),
                    dist_mm: round_n(dz.abs(), 1),
                    z_min_mm: round_n(bb.min[2], 1),
                    z_max_mm: round_n(bb.max[2], 1),
                    expected_z_min_mm: Some(round_n(bldg_min, 1)),
                    expected_z_max_mm: Some(round_n(bldg_max, 1)),
                    location_mm: [round_n(center[0], 1), round_n(center[1], 1), round_n(center[2], 1)],
                    message: msg,
                });
            }
        }

        // Check 2: INSERT_OUTSIDE_HOST_WALL
        if is_wall_insert_candidate(el) {
            if let Some(hk) = host_key_of(el) {
                if let Some(hw) = host_walls.get(hk) {
                    let c = DEFAULT_INSERT_HOST_CLEARANCE_MM;
                    let h = hw.bbox;
                    let dx_lo = (h.min[0] - c - bb.min[0]).max(0.0);
                    let dx_hi = (bb.max[0] - (h.max[0] + c)).max(0.0);
                    let dx_out = dx_lo.max(dx_hi);

                    let dy_lo = (h.min[1] - c - bb.min[1]).max(0.0);
                    let dy_hi = (bb.max[1] - (h.max[1] + c)).max(0.0);
                    let dy_out = dy_lo.max(dy_hi);

                    let dz_signed = if bb.min[2] > h.max[2] + c {
                        bb.min[2] - h.max[2]
                    } else if bb.max[2] < h.min[2] - c {
                        bb.max[2] - h.min[2]
                    } else if bb.max[2] > h.max[2] + c {
                        bb.max[2] - h.max[2]
                    } else if bb.min[2] < h.min[2] - c {
                        bb.min[2] - h.min[2]
                    } else {
                        0.0
                    };

                    if dx_out > 0.0 || dy_out > 0.0 || dz_signed.abs() > 0.0 {
                        let dist_mm = (dx_out * dx_out + dy_out * dy_out + dz_signed * dz_signed).sqrt();
                        let msg = format!(
                            "Insert '{}' ({}) lies outside host wall '{}' bounding box (delta_z={}, dist={:.0}mm; insert Z=[{:.0}..{:.0}mm], host Z=[{:.0}..{:.0}mm]).",
                            sync_key,
                            kind,
                            hk,
                            format_signed_mm(dz_signed),
                            dist_mm,
                            bb.min[2],
                            bb.max[2],
                            h.min[2],
                            h.max[2]
                        );
                        items.push(ElevationAnomalyItem {
                            el_idx: idx,
                            sync_key: sync_key.clone(),
                            kind: kind.clone(),
                            level: level_opt.clone(),
                            host_sync_key: Some(hk.to_string()),
                            code: CODE_INSERT_OUTSIDE_HOST_WALL.to_string(),
                            status: "fail".to_string(),
                            delta_z_mm: round_n(dz_signed, 1),
                            dist_mm: round_n(dist_mm, 1),
                            z_min_mm: round_n(bb.min[2], 1),
                            z_max_mm: round_n(bb.max[2], 1),
                            expected_z_min_mm: Some(round_n(h.min[2], 1)),
                            expected_z_max_mm: Some(round_n(h.max[2], 1)),
                            location_mm: [round_n(center[0], 1), round_n(center[1], 1), round_n(center[2], 1)],
                            message: msg,
                        });
                    }
                }
            }
        }
    }

    let total_anomalies = items.len();
    let groups = group_anomalies(&items);

    ElevationAnalysis {
        level_tolerance_mm: round_n(tol_mm, 1),
        level_count: unique_elevs.len(),
        typical_storey_height_mm: round_n(typical_storey_height_mm, 1),
        building_z_min_mm: bldg_z.map(|(lo, _)| round_n(lo, 1)),
        building_z_max_mm: bldg_z.map(|(_, hi)| round_n(hi, 1)),
        total_anomalies,
        groups,
        items,
    }
}

/// Convert a [`GroupedElevationAnomaly`] into a standard `bimmux audit` defect JSON entry.
pub fn grouped_anomaly_to_defect_json(g: &GroupedElevationAnomaly, doc_units: &str) -> Value {
    let inv = if doc_units.eq_ignore_ascii_case("m") {
        0.001
    } else {
        1.0
    };
    let loc_doc = json!([
        round_n(g.location_mm[0] * inv, 2),
        round_n(g.location_mm[1] * inv, 2),
        round_n(g.location_mm[2] * inv, 2),
    ]);
    let first_key = g.sample_keys.first().map(String::as_str).unwrap_or("");
    let sync_key_label = if g.count <= 1 {
        first_key.to_string()
    } else {
        format!("{} (+{} more)", first_key, g.count - 1)
    };
    let hint = match g.code.as_str() {
        CODE_OUTSIDE_LEVEL_BAND => {
            "Reassign the element's level or remove unintended vertical offset so its Z range lies within its assigned storey band."
        }
        CODE_ABOVE_BUILDING => {
            "Inspect element Z coordinates and level offsets; move stray floating elements back onto their intended storey."
        }
        CODE_INSERT_OUTSIDE_HOST_WALL => {
            "Verify the insert's sill_height/location and host_sync_key so the door/window sits within its host wall bounding box."
        }
        _ => "",
    };

    json!({
        "sync_key": sync_key_label,
        "kind": g.kind,
        "code": g.code,
        "status": g.status,
        "path": "$.elements",
        "hint": hint,
        "location": loc_doc,
        "count": g.count,
        "delta_z_mm": g.delta_z_mm,
        "sample_keys": g.sample_keys,
        "message": g.summary,
        "metrics": {
            "count": g.count,
            "level": g.level,
            "delta_z_mm": g.delta_z_mm,
            "dist_mm": g.dist_mm,
            "z_min_mm": g.z_min_mm,
            "z_max_mm": g.z_max_mm,
            "expected_z_min_mm": g.expected_z_min_mm,
            "expected_z_max_mm": g.expected_z_max_mm,
            "sample_keys": g.sample_keys,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect_loop(x0: f64, y0: f64, x1: f64, y1: f64, z: f64) -> Value {
        json!([
            { "type": "line", "start": [x0, y0, z], "end": [x1, y0, z] },
            { "type": "line", "start": [x1, y0, z], "end": [x1, y1, z] },
            { "type": "line", "start": [x1, y1, z], "end": [x0, y1, z] },
            { "type": "line", "start": [x0, y1, z], "end": [x0, y0, z] }
        ])
    }

    fn clean_two_storey_doc() -> Value {
        json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
                { "sync_key": "lvl/2", "kind": "level", "name": "Level 2", "elevation": 3000.0 },
                { "sync_key": "lvl/roof", "kind": "level", "name": "Roof", "elevation": 6000.0 },
                // L1 perimeter walls
                {
                    "sync_key": "wall/l1_south", "kind": "wall", "level": "Level 1", "top_level": "Level 2",
                    "thickness_mm": 200.0,
                    "curve": { "type": "line", "start": [0, 0, 0], "end": [10000, 0, 0] }
                },
                {
                    "sync_key": "wall/l1_east", "kind": "wall", "level": "Level 1", "top_level": "Level 2",
                    "thickness_mm": 200.0,
                    "curve": { "type": "line", "start": [10000, 0, 0], "end": [10000, 8000, 0] }
                },
                {
                    "sync_key": "wall/l1_north", "kind": "wall", "level": "Level 1", "top_level": "Level 2",
                    "thickness_mm": 200.0,
                    "curve": { "type": "line", "start": [10000, 8000, 0], "end": [0, 8000, 0] }
                },
                {
                    "sync_key": "wall/l1_west", "kind": "wall", "level": "Level 1", "top_level": "Level 2",
                    "thickness_mm": 200.0,
                    "curve": { "type": "line", "start": [0, 8000, 0], "end": [0, 0, 0] }
                },
                // L2 perimeter walls
                {
                    "sync_key": "wall/l2_south", "kind": "wall", "level": "Level 2", "top_level": "Roof",
                    "thickness_mm": 200.0,
                    "curve": { "type": "line", "start": [0, 0, 3000], "end": [10000, 0, 3000] }
                },
                {
                    "sync_key": "wall/l2_east", "kind": "wall", "level": "Level 2", "top_level": "Roof",
                    "thickness_mm": 200.0,
                    "curve": { "type": "line", "start": [10000, 0, 3000], "end": [10000, 8000, 3000] }
                },
                {
                    "sync_key": "wall/l2_north", "kind": "wall", "level": "Level 2", "top_level": "Roof",
                    "thickness_mm": 200.0,
                    "curve": { "type": "line", "start": [10000, 8000, 3000], "end": [0, 8000, 3000] }
                },
                {
                    "sync_key": "wall/l2_west", "kind": "wall", "level": "Level 2", "top_level": "Roof",
                    "thickness_mm": 200.0,
                    "curve": { "type": "line", "start": [0, 8000, 3000], "end": [0, 0, 3000] }
                },
                // Slabs and roof
                {
                    "sync_key": "floor/l1", "kind": "floor", "level": "Level 1",
                    "thickness_mm": 200.0, "boundary": rect_loop(0.0, 0.0, 10000.0, 8000.0, 0.0)
                },
                {
                    "sync_key": "floor/l2", "kind": "floor", "level": "Level 2",
                    "thickness_mm": 200.0, "boundary": rect_loop(0.0, 0.0, 10000.0, 8000.0, 3000.0)
                },
                {
                    "sync_key": "roof/main", "kind": "roof", "level": "Roof",
                    "thickness_mm": 300.0, "boundary": rect_loop(0.0, 0.0, 10000.0, 8000.0, 6000.0)
                },
                // Multi-storey column spanning Level 1 -> Roof (valid!)
                {
                    "sync_key": "col/multi", "kind": "column",
                    "level": "Level 1", "top_level": "Roof",
                    "base_point": [5000.0, 4000.0, 0.0]
                },
                // Properly hosted door and windows (including on Y-aligned east wall)
                {
                    "sync_key": "door/d1", "kind": "door",
                    "level": "Level 1", "host_sync_key": "wall/l1_south",
                    "location": [2500.0, 0.0, 0.0], "width": 900.0, "height": 2100.0
                },
                {
                    "sync_key": "win/w1", "kind": "window",
                    "level": "Level 1", "host_sync_key": "wall/l1_east",
                    "location": [10000.0, 4000.0, 900.0], "width": 1200.0, "height": 1400.0
                },
                {
                    "sync_key": "win/w2", "kind": "window",
                    "level": "Level 2", "host_sync_key": "wall/l2_south",
                    "location": [5000.0, 0.0, 3900.0], "width": 1200.0, "height": 1400.0
                }
            ]
        })
    }

    #[test]
    fn clean_two_storey_model_has_zero_elevation_and_insert_anomalies() {
        let doc = clean_two_storey_doc();
        let res = analyze_elevations(&doc, None, DEFAULT_LEVEL_TOLERANCE_MM);
        assert_eq!(res.level_count, 3);
        assert!((res.typical_storey_height_mm - 3000.0).abs() < 1e-3);
        assert_eq!(res.building_z_min_mm, Some(-200.0));
        assert_eq!(res.building_z_max_mm, Some(6300.0));
        assert_eq!(res.total_anomalies, 0, "expected 0 anomalies, got {:?}", res.groups);
        assert!(res.groups.is_empty());
    }

    #[test]
    fn five_shifted_windows_collapse_into_grouped_findings_with_exact_count_and_delta() {
        let mut doc = clean_two_storey_doc();
        let els = doc["elements"].as_array_mut().unwrap();
        for i in 1..=5 {
            els.push(json!({
                "sync_key": format!("win/shifted_{}", i),
                "kind": "window",
                "level": "Level 1",
                "host_sync_key": "wall/l1_south",
                "location": [1000.0 * (i as f64), 0.0, 12900.0],
                "width": 1000.0,
                "height": 1200.0
            }));
        }

        let res = analyze_elevations(&doc, None, DEFAULT_LEVEL_TOLERANCE_MM);

        // 1. ELEMENT_OUTSIDE_LEVEL_BAND: Level 1 band [0..3000], window Z=[12900..14100] -> delta_z=+9900mm
        let lvl_groups: Vec<&GroupedElevationAnomaly> = res
            .groups
            .iter()
            .filter(|g| g.code == CODE_OUTSIDE_LEVEL_BAND)
            .collect();
        assert_eq!(lvl_groups.len(), 1, "expected 1 grouped level anomaly: {:?}", res.groups);
        assert_eq!(lvl_groups[0].count, 5);
        assert_eq!(lvl_groups[0].kind, "window");
        assert_eq!(lvl_groups[0].level.as_deref(), Some("Level 1"));
        assert!((lvl_groups[0].delta_z_mm - 9900.0).abs() < 1.0);
        assert_eq!(lvl_groups[0].sample_keys.len(), 5);

        // 2. ELEMENT_ABOVE_BUILDING: building top 6300mm, window z_min=12900 -> delta_z=+6600mm
        let above_groups: Vec<&GroupedElevationAnomaly> = res
            .groups
            .iter()
            .filter(|g| g.code == CODE_ABOVE_BUILDING)
            .collect();
        assert_eq!(above_groups.len(), 1, "expected 1 grouped above-building anomaly: {:?}", res.groups);
        assert_eq!(above_groups[0].count, 5);
        assert!((above_groups[0].delta_z_mm - 6600.0).abs() < 1.0);

        // 3. INSERT_OUTSIDE_HOST_WALL: host wall Z=[0..3000], window z_min=12900 -> delta_z=+9900mm
        let insert_groups: Vec<&GroupedElevationAnomaly> = res
            .groups
            .iter()
            .filter(|g| g.code == CODE_INSERT_OUTSIDE_HOST_WALL)
            .collect();
        assert_eq!(insert_groups.len(), 1, "expected 1 grouped insert anomaly: {:?}", res.groups);
        assert_eq!(insert_groups[0].count, 5);
        assert!((insert_groups[0].delta_z_mm - 9900.0).abs() < 1.0);
    }

    #[test]
    fn configurable_level_tolerance_changes_detection_threshold() {
        let mut doc = clean_two_storey_doc();
        // Window assigned to Level 1 ([0..3000]) placed at Z=[4500..5700] -> +1500mm above Level 1 band,
        // still inside building top (6300mm).
        doc["elements"].as_array_mut().unwrap().push(json!({
            "sync_key": "furn/mid_shift",
            "kind": "family_instance",
            "level": "Level 1",
            "location": [4000.0, 4000.0, 4500.0],
            "height": 800.0
        }));

        // Default tolerance (1000mm): 1500mm > 1000mm -> flagged
        let res_1000 = analyze_elevations(&doc, None, 1000.0);
        assert!(
            res_1000
                .groups
                .iter()
                .any(|g| g.code == CODE_OUTSIDE_LEVEL_BAND && g.sample_keys.contains(&"furn/mid_shift".to_string())),
            "expected ELEMENT_OUTSIDE_LEVEL_BAND at tol=1000mm, got {:?}",
            res_1000.groups
        );

        // Relaxed tolerance (2000mm): 1500mm <= 2000mm -> not flagged
        let res_2000 = analyze_elevations(&doc, None, 2000.0);
        assert!(
            res_2000.groups.is_empty(),
            "expected 0 anomalies at tol=2000mm, got {:?}",
            res_2000.groups
        );
    }

    #[test]
    fn supports_top_level_levels_array_and_meters_units() {
        let doc = json!({
            "schema_version": "0.3",
            "units": "m",
            "levels": [
                { "name": "L1", "elevation": 0.0 },
                { "name": "L2", "elevation": 3.0 }
            ],
            "elements": [
                {
                    "sync_key": "wall/1", "kind": "wall", "level": "L1", "top_level": "L2",
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [6.0, 0.0, 0.0] }
                },
                {
                    "sync_key": "box/floating", "kind": "direct_shape", "level": "L1",
                    "bbox": { "min": [1.0, 1.0, 15.0], "max": [2.0, 2.0, 16.0] }
                }
            ]
        });

        let res = analyze_elevations(&doc, None, DEFAULT_LEVEL_TOLERANCE_MM);
        assert_eq!(res.level_count, 2);
        assert!(res.groups.iter().any(|g| g.code == CODE_OUTSIDE_LEVEL_BAND && (g.delta_z_mm - 12000.0).abs() < 1.0));
        assert!(res.groups.iter().any(|g| g.code == CODE_ABOVE_BUILDING && (g.delta_z_mm - 12000.0).abs() < 1.0));
    }

    #[test]
    fn ifc_window_frame_protrusion_passes_while_detached_ifc_window_fails_host_check() {
        let doc = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
                { "sync_key": "lvl/2", "kind": "level", "name": "Level 2", "elevation": 3000.0 },
                {
                    "sync_key": "ifc:IfcWall/w1",
                    "kind": "direct_shape",
                    "level": "Level 1",
                    "category": "OST_Walls",
                    "extensions": { "ifc": { "class": "IfcWall" } },
                    "bbox": { "min": [0.0, -100.0, 0.0], "max": [6000.0, 100.0, 3000.0] }
                },
                // Valid window whose frame protrudes 60mm past wall faces (within 100mm clearance) -> OK
                {
                    "sync_key": "ifc:IfcWindow/ok",
                    "kind": "direct_shape",
                    "level": "Level 1",
                    "host_sync_key": "ifc:IfcWall/w1",
                    "category": "OST_Windows",
                    "extensions": { "ifc": { "class": "IfcWindow" } },
                    "bbox": { "min": [1000.0, -160.0, 900.0], "max": [2200.0, 160.0, 2100.0] }
                },
                // Detached window horizontally outside the wall end by 2000mm -> INSERT_OUTSIDE_HOST_WALL
                {
                    "sync_key": "ifc:IfcWindow/detached",
                    "kind": "direct_shape",
                    "level": "Level 1",
                    "host_sync_key": "ifc:IfcWall/w1",
                    "category": "OST_Windows",
                    "extensions": { "ifc": { "class": "IfcWindow" } },
                    "bbox": { "min": [7000.0, -100.0, 900.0], "max": [8200.0, 100.0, 2100.0] }
                },
                // Element assigned to top level Level 2 but floating 15m above the building -> ELEMENT_ABOVE_BUILDING
                {
                    "sync_key": "ifc:IfcWindow/roof_floater",
                    "kind": "direct_shape",
                    "level": "Level 2",
                    "category": "OST_Windows",
                    "extensions": { "ifc": { "class": "IfcWindow" } },
                    "bbox": { "min": [1000.0, -100.0, 18000.0], "max": [2000.0, 100.0, 19200.0] }
                }
            ]
        });

        let res = analyze_elevations(&doc, None, DEFAULT_LEVEL_TOLERANCE_MM);
        assert!(
            res.items.iter().all(|i| i.sync_key != "ifc:IfcWindow/ok"),
            "valid window with 60mm frame protrusion must not be flagged: {:?}",
            res.items
        );
        assert!(
            res.groups.iter().any(|g| {
                g.code == CODE_INSERT_OUTSIDE_HOST_WALL
                    && g.kind == "IfcWindow"
                    && g.sample_keys.contains(&"ifc:IfcWindow/detached".to_string())
            }),
            "detached IfcWindow must trigger INSERT_OUTSIDE_HOST_WALL: {:?}",
            res.groups
        );
        assert!(
            res.groups.iter().any(|g| {
                g.code == CODE_ABOVE_BUILDING
                    && g.kind == "IfcWindow"
                    && g.sample_keys.contains(&"ifc:IfcWindow/roof_floater".to_string())
            }),
            "floating element on top level must trigger ELEMENT_ABOVE_BUILDING: {:?}",
            res.groups
        );
    }

    #[test]
    fn dual_ssl_ffl_and_intermediate_entry_levels_produce_zero_false_positives() {
        let doc = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "sync_key": "lvl/l1_ssl", "kind": "level", "name": "L1 SSL", "elevation": -100.0 },
                { "sync_key": "lvl/l1_ffl", "kind": "level", "name": "L1 FFL", "elevation": 0.0 },
                { "sync_key": "lvl/entry", "kind": "level", "name": "Entry", "elevation": 450.0 },
                { "sync_key": "lvl/l2_ssl", "kind": "level", "name": "L2 SSL", "elevation": 2900.0 },
                { "sync_key": "lvl/l2_ffl", "kind": "level", "name": "L2 FFL", "elevation": 3000.0 },
                { "sync_key": "lvl/roof", "kind": "level", "name": "Roof", "elevation": 6000.0 },
                {
                    "sync_key": "wall/l1", "kind": "wall", "level": "L1 SSL", "top_level": "L2 SSL",
                    "thickness_mm": 200.0,
                    "curve": { "type": "line", "start": [0, 0, -100], "end": [8000, 0, -100] }
                },
                // High window on L1 SSL (Z=1200..2400) must sit inside L1 SSL band [-100..2900], not [-100..0]
                {
                    "sync_key": "win/l1_high", "kind": "window", "level": "L1 SSL",
                    "host_sync_key": "wall/l1", "location": [2000, 0, 1200], "width": 1200.0, "height": 1200.0
                },
                // Suspended ceiling on L1 FFL (Z=2600..2650) must sit inside L1 FFL band [0..2900], not [0..450]
                {
                    "sync_key": "ceil/l1", "kind": "ceiling", "level": "L1 FFL",
                    "offset": 2650.0, "thickness_mm": 50.0,
                    "boundary": rect_loop(0.0, 0.0, 8000.0, 6000.0, 0.0)
                },
                // Duct on L1 FFL at Z=2750 must sit inside L1 FFL band [0..2900]
                {
                    "sync_key": "duct/l1", "kind": "duct", "level": "L1 FFL",
                    "curve": { "type": "line", "start": [1000, 2000, 2750], "end": [7000, 2000, 2750] }
                },
                // Beam on L2 SSL at Z=2850 (2500..2850)
                {
                    "sync_key": "beam/l2", "kind": "beam", "level": "L2 SSL",
                    "curve": { "type": "line", "start": [0, 3000, 2850], "end": [8000, 3000, 2850] }
                }
            ]
        });

        let res = analyze_elevations(&doc, None, DEFAULT_LEVEL_TOLERANCE_MM);
        assert_eq!(
            res.total_anomalies, 0,
            "dual SSL/FFL and intermediate entry levels must not cause false positives: {:?}",
            res.groups
        );
    }

    #[test]
    fn upper_storey_zero_z_slabs_walls_and_sill_height_inserts_match_bimmux_py_conventions() {
        // Mirrors what `bimmux_py` emits: rect_loop(..., z=0.0), offset: 0.0, base_offset: 0.0,
        // and hosted Level 2 inserts with location=[x, y, 0.0] + explicit sill_height.
        let doc = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
                { "sync_key": "lvl/2", "kind": "level", "name": "Level 2", "elevation": 3000.0 },
                { "sync_key": "lvl/roof", "kind": "level", "name": "Roof", "elevation": 6000.0 },
                {
                    "sync_key": "wall/l1", "kind": "wall", "level": "Level 1", "top_level": "Level 2",
                    "base_offset": 0.0, "top_offset": 0.0, "thickness_mm": 200.0,
                    "curve": { "type": "line", "start": [0, 0, 0], "end": [10000, 0, 0] }
                },
                {
                    "sync_key": "wall/l2", "kind": "wall", "level": "Level 2", "top_level": "Roof",
                    "base_offset": 0.0, "top_offset": 0.0, "thickness_mm": 200.0,
                    "curve": { "type": "line", "start": [0, 0, 0], "end": [10000, 0, 0] }
                },
                {
                    "sync_key": "floor/l2", "kind": "floor", "level": "Level 2",
                    "offset": 0.0, "thickness_mm": 200.0,
                    "boundary": rect_loop(0.0, 0.0, 10000.0, 8000.0, 0.0)
                },
                {
                    "sync_key": "roof/1", "kind": "roof", "level": "Roof",
                    "offset": 0.0, "thickness_mm": 300.0,
                    "boundary": rect_loop(0.0, 0.0, 10000.0, 8000.0, 0.0)
                },
                {
                    "sync_key": "win/l2", "kind": "window", "level": "Level 2",
                    "host_sync_key": "wall/l2",
                    "location": [4000.0, 0.0, 0.0], "sill_height": 900.0,
                    "width": 1200.0, "height": 1400.0
                },
                {
                    "sync_key": "door/l2", "kind": "door", "level": "Level 2",
                    "host_sync_key": "wall/l2",
                    "location": [7000.0, 0.0, 0.0], "sill_height": 0.0,
                    "width": 900.0, "height": 2100.0
                }
            ]
        });

        let res = analyze_elevations(&doc, None, DEFAULT_LEVEL_TOLERANCE_MM);
        assert_eq!(res.building_z_max_mm, Some(6300.0));
        assert_eq!(
            res.total_anomalies, 0,
            "valid upper-storey bimmux_py model with z=0.0 sketches and sill_height must have 0 anomalies: {:?}",
            res.groups
        );
    }
}
