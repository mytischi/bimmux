//! Multithreaded 3D BIM clash detection engine powered by `parry3d-f64` + `rstar` + `rayon`.
//!
//! Supports:
//! - Offline Scene/BIM IR v0.1 files (single model or `--set-a` vs `--set-b`, including IFC/OBJ/GLB via `bimpipe-import`)
//! - Live Revit host + linked models (`RevitLinkInstance`) via read-only `pull_clash_geometry` cache
//! - Hard clashes (triangle-triangle pierce + full-volume 3-ray containment), Clearance (soft) clashes, and Duplicates
//! - YAML clash matrix rules, automatic `JoinGeometry` / `HostId` exclusion, and 3D spatial clustering

use crate::errors::{CliError, EXIT_INTERNAL};
use parry3d_f64::math::{Pose, Vector};
use parry3d_f64::query::{self, PointQuery, Ray, RayCast};
use parry3d_f64::shape::TriMesh;
use rayon::prelude::*;
use rstar::{RTree, RTreeObject, AABB};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::time::Instant;

#[derive(Debug, Clone)]
pub struct ClashBody {
    pub id: String,
    pub sync_key: String,
    pub element_id: Option<i64>,
    pub unique_id: String,
    pub ifc_guid: String,
    pub name: String,
    pub kind: String,
    pub category: String,
    pub level: String,
    pub source_set: String,
    pub link_name: String,
    pub host_id: Option<String>,
    pub joined_ids: HashSet<String>,
    pub mesh: TriMesh,
    pub aabb_min: [f64; 3],
    pub aabb_max: [f64; 3],
    pub centroid: [f64; 3],
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct SetFilter {
    #[serde(default)]
    pub kinds: Vec<String>,
    #[serde(default)]
    pub categories: Vec<String>,
    #[serde(default)]
    pub levels: Vec<String>,
    #[serde(default)]
    pub sources: Vec<String>,
    #[serde(default)]
    pub links: Vec<String>,
    #[serde(default)]
    pub name_contains: Vec<String>,
}

impl SetFilter {
    pub fn matches(&self, b: &ClashBody) -> bool {
        if !self.kinds.is_empty() && !matches_any_ci(&self.kinds, &b.kind) {
            // Allow matching via category if both kinds and categories are supplied in a rule
            if self.categories.is_empty() || !matches_any_ci(&self.categories, &b.category) {
                return false;
            }
        } else if !self.categories.is_empty()
            && self.kinds.is_empty()
            && !matches_any_ci(&self.categories, &b.category)
        {
            return false;
        }
        if !self.levels.is_empty() && !matches_any_ci(&self.levels, &b.level) {
            return false;
        }
        if !self.sources.is_empty() && !matches_any_ci(&self.sources, &b.source_set) {
            return false;
        }
        if !self.links.is_empty() && !matches_any_ci(&self.links, &b.link_name) {
            return false;
        }
        if !self.name_contains.is_empty() {
            let nl = b.name.to_lowercase();
            let skl = b.sync_key.to_lowercase();
            if !self
                .name_contains
                .iter()
                .any(|sub| nl.contains(&sub.to_lowercase()) || skl.contains(&sub.to_lowercase()))
            {
                return false;
            }
        }
        true
    }
}

fn matches_any_ci(allowed: &[String], val: &str) -> bool {
    let v = val.trim();
    allowed.iter().any(|a| {
        let a_t = a.trim();
        a_t == "*" || a_t.eq_ignore_ascii_case(v)
    })
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ClashRule {
    pub name: String,
    #[serde(default = "default_mode")]
    pub mode: String, // "hard", "clearance", "duplicate", "all"
    #[serde(default = "default_tol")]
    pub tolerance_mm: f64,
    #[serde(default)]
    pub clearance_mm: f64,
    #[serde(default)]
    pub set_a: SetFilter,
    #[serde(default)]
    pub set_b: SetFilter,
}

fn default_mode() -> String {
    "hard".to_string()
}

fn default_tol() -> f64 {
    5.0
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ClashMatrixConfig {
    #[serde(default = "default_cluster_radius")]
    pub cluster_radius_mm: f64,
    #[serde(default = "default_true")]
    pub ignore_joined: bool,
    #[serde(default = "default_true")]
    pub ignore_hosted: bool,
    #[serde(default)]
    pub rules: Vec<ClashRule>,
}

fn default_cluster_radius() -> f64 {
    1500.0
}

fn default_true() -> bool {
    true
}

impl Default for ClashMatrixConfig {
    fn default() -> Self {
        Self {
            cluster_radius_mm: 1500.0,
            ignore_joined: true,
            ignore_hosted: true,
            rules: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ClashElementRef {
    pub id: String,
    pub sync_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub element_id: Option<i64>,
    pub unique_id: String,
    pub ifc_guid: String,
    pub name: String,
    pub kind: String,
    pub category: String,
    pub level: String,
    pub source_set: String,
    pub link_name: String,
}

impl ClashElementRef {
    fn from_body(b: &ClashBody) -> Self {
        Self {
            id: b.id.clone(),
            sync_key: b.sync_key.clone(),
            element_id: b.element_id,
            unique_id: b.unique_id.clone(),
            ifc_guid: b.ifc_guid.clone(),
            name: b.name.clone(),
            kind: b.kind.clone(),
            category: b.category.clone(),
            level: b.level.clone(),
            source_set: b.source_set.clone(),
            link_name: b.link_name.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ClashFinding {
    pub id: String,
    pub cluster_id: String,
    pub rule: String,
    pub clash_type: String, // "hard", "containment", "clearance", "duplicate"
    pub severity: String,   // "critical", "major", "minor"
    pub penetration_mm: f64,
    pub clearance_mm: Option<f64>,
    pub required_clearance_mm: Option<f64>,
    pub location_mm: [f64; 3],
    pub bbox_min_mm: [f64; 3],
    pub bbox_max_mm: [f64; 3],
    pub element_a: ClashElementRef,
    pub element_b: ClashElementRef,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot_path: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ClashCluster {
    pub cluster_id: String,
    pub count: usize,
    pub worst_severity: String,
    pub level: String,
    pub center_mm: [f64; 3],
    pub bbox_min_mm: [f64; 3],
    pub bbox_max_mm: [f64; 3],
    pub clash_ids: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot_path: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ClashSummary {
    pub bodies_checked: usize,
    pub broad_phase_pairs: usize,
    pub total_clashes: usize,
    pub clusters: usize,
    pub by_type: HashMap<String, usize>,
    pub by_rule: HashMap<String, usize>,
    pub by_severity: HashMap<String, usize>,
    pub engine: String,
    pub elapsed_ms: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ClashReport {
    pub ok: bool,
    pub units: String,
    pub summary: ClashSummary,
    pub clusters: Vec<ClashCluster>,
    pub clashes: Vec<ClashFinding>,
}

// ---------------------------------------------------------------------------
// R*-Tree Spatial Index Entry
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct IndexedBody {
    index: usize,
    envelope: AABB<[f64; 3]>,
}

impl RTreeObject for IndexedBody {
    type Envelope = AABB<[f64; 3]>;
    fn envelope(&self) -> Self::Envelope {
        self.envelope
    }
}

// ---------------------------------------------------------------------------
// Matrix Loading
// ---------------------------------------------------------------------------

pub fn load_matrix_file(path: &Path) -> Result<ClashMatrixConfig, CliError> {
    let raw = fs::read_to_string(path).map_err(|e| {
        CliError::validation(
            "CLASH_MATRIX_READ_ERROR",
            format!("Failed reading clash matrix '{}': {}", path.display(), e),
            "Check that --matrix points to a valid YAML or JSON clash matrix file.",
            None,
        )
    })?;
    if path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.eq_ignore_ascii_case("json"))
        .unwrap_or(false)
    {
        serde_json::from_str(&raw).map_err(|e| {
            CliError::validation(
                "CLASH_MATRIX_PARSE_ERROR",
                format!("Invalid clash matrix JSON: {}", e),
                "See schema/examples/clash-matrix.example.yaml for valid schema.",
                None,
            )
        })
    } else {
        serde_yaml_ng::from_str(&raw).map_err(|e| {
            CliError::validation(
                "CLASH_MATRIX_PARSE_ERROR",
                format!("Invalid clash matrix YAML: {}", e),
                "See schema/examples/clash-matrix.example.yaml for valid schema.",
                None,
            )
        })
    }
}

// ---------------------------------------------------------------------------
// Geometry Builders: Scene/BIM IR v0.1 -> Closed f64 TriMesh (mm)
// ---------------------------------------------------------------------------

fn round2(v: f64) -> f64 {
    let r = (v * 100.0).round() / 100.0;
    if r == 0.0 {
        0.0
    } else {
        r
    }
}

type RawMesh = (Vec<[f64; 3]>, Vec<[u32; 3]>);

struct BuiltMesh {
    mesh: TriMesh,
    min: [f64; 3],
    max: [f64; 3],
    centroid: [f64; 3],
}

fn build_trimesh(verts: Vec<[f64; 3]>, indices: Vec<[u32; 3]>) -> Option<BuiltMesh> {
    if verts.len() < 3 || indices.is_empty() {
        return None;
    }
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    let mut pverts = Vec::with_capacity(verts.len());
    for v in &verts {
        if !v[0].is_finite() || !v[1].is_finite() || !v[2].is_finite() {
            return None;
        }
        for k in 0..3 {
            if v[k] < min[k] {
                min[k] = v[k];
            }
            if v[k] > max[k] {
                max[k] = v[k];
            }
        }
        pverts.push(Vector::new(v[0], v[1], v[2]));
    }
    let clean_idx: Vec<[u32; 3]> = indices
        .into_iter()
        .filter(|t| {
            let n = pverts.len() as u32;
            t[0] < n && t[1] < n && t[2] < n && t[0] != t[1] && t[1] != t[2] && t[0] != t[2]
        })
        .collect();
    if clean_idx.is_empty() {
        return None;
    }
    let mesh = TriMesh::new(pverts, clean_idx).ok()?;
    let centroid = [
        (min[0] + max[0]) * 0.5,
        (min[1] + max[1]) * 0.5,
        (min[2] + max[2]) * 0.5,
    ];
    Some(BuiltMesh {
        mesh,
        min,
        max,
        centroid,
    })
}

fn box_prism_along_segment(
    p0: [f64; 3],
    p1: [f64; 3],
    width: f64,
    z_bottom_rel: f64,
    z_top_rel: f64,
) -> Option<RawMesh> {
    let dx = p1[0] - p0[0];
    let dy = p1[1] - p0[1];
    let len_xy = (dx * dx + dy * dy).sqrt();
    if len_xy < 1e-3 {
        return None;
    }
    let nx = -dy / len_xy * (width * 0.5);
    let ny = dx / len_xy * (width * 0.5);
    let verts = vec![
        [p0[0] - nx, p0[1] - ny, p0[2] + z_bottom_rel],
        [p1[0] - nx, p1[1] - ny, p1[2] + z_bottom_rel],
        [p1[0] + nx, p1[1] + ny, p1[2] + z_bottom_rel],
        [p0[0] + nx, p0[1] + ny, p0[2] + z_bottom_rel],
        [p0[0] - nx, p0[1] - ny, p0[2] + z_top_rel],
        [p1[0] - nx, p1[1] - ny, p1[2] + z_top_rel],
        [p1[0] + nx, p1[1] + ny, p1[2] + z_top_rel],
        [p0[0] + nx, p0[1] + ny, p0[2] + z_top_rel],
    ];
    let idx = vec![
        [0, 2, 1], [0, 3, 2],
        [4, 5, 6], [4, 6, 7],
        [0, 1, 5], [0, 5, 4],
        [2, 3, 7], [2, 7, 6],
        [1, 2, 6], [1, 6, 5],
        [3, 0, 4], [3, 4, 7],
    ];
    Some((verts, idx))
}

fn axis_box(min: [f64; 3], max: [f64; 3]) -> (Vec<[f64; 3]>, Vec<[u32; 3]>) {
    let verts = vec![
        [min[0], min[1], min[2]],
        [max[0], min[1], min[2]],
        [max[0], max[1], min[2]],
        [min[0], max[1], min[2]],
        [min[0], min[1], max[2]],
        [max[0], min[1], max[2]],
        [max[0], max[1], max[2]],
        [min[0], max[1], max[2]],
    ];
    let idx = vec![
        [0, 2, 1], [0, 3, 2],
        [4, 5, 6], [4, 6, 7],
        [0, 1, 5], [0, 5, 4],
        [2, 3, 7], [2, 7, 6],
        [1, 2, 6], [1, 6, 5],
        [3, 0, 4], [3, 4, 7],
    ];
    (verts, idx)
}

fn extruded_polygon_prism(pts_xy: &[[f64; 2]], z0: f64, z1: f64) -> Option<RawMesh> {
    let n = pts_xy.len();
    if n < 3 {
        return None;
    }
    let (zb, zt) = if z0 <= z1 { (z0, z1) } else { (z1, z0) };
    let mut verts = Vec::with_capacity(n * 2);
    for p in pts_xy {
        verts.push([p[0], p[1], zb]);
    }
    for p in pts_xy {
        verts.push([p[0], p[1], zt]);
    }
    let mut idx = Vec::new();
    // Ear-fan triangulation for top & bottom (works cleanly for convex and mild architectural footprints)
    let nu = n as u32;
    for i in 1..(n - 1) {
        let iu = i as u32;
        idx.push([0, iu + 1, iu]); // bottom
        idx.push([nu, nu + iu, nu + iu + 1]); // top
    }
    for i in 0..n {
        let a = i as u32;
        let b = ((i + 1) % n) as u32;
        idx.push([a, b, nu + b]);
        idx.push([a, nu + b, nu + a]);
    }
    Some((verts, idx))
}

fn parse_pt3(v: &Value, scale: f64) -> Option<[f64; 3]> {
    let arr = v.as_array()?;
    if arr.len() < 3 {
        return None;
    }
    Some([
        arr[0].as_f64()? * scale,
        arr[1].as_f64()? * scale,
        arr[2].as_f64()? * scale,
    ])
}

fn parse_curve_endpoints(c: &Value, scale: f64) -> Option<([f64; 3], [f64; 3])> {
    let ct = c.get("type").and_then(Value::as_str)?;
    match ct {
        "line" | "arc" => Some((parse_pt3(c.get("start")?, scale)?, parse_pt3(c.get("end")?, scale)?)),
        "nurbs" => {
            let cps = c.get("control_points")?.as_array()?;
            if cps.len() < 2 {
                return None;
            }
            Some((parse_pt3(cps.first()?, scale)?, parse_pt3(cps.last()?, scale)?))
        }
        _ => None,
    }
}

fn parse_inline_mesh(m: &Value, scale: f64) -> Option<RawMesh> {
    let raw_v = m.get("vertices")?.as_array()?;
    let raw_f = m.get("faces")?.as_array()?;
    let mut verts = Vec::with_capacity(raw_v.len());
    for v in raw_v {
        verts.push(parse_pt3(v, scale)?);
    }
    let mut idx = Vec::with_capacity(raw_f.len());
    for f in raw_f {
        let fa = f.as_array()?;
        if fa.len() >= 3 {
            let i0 = fa[0].as_u64()? as u32;
            for k in 1..(fa.len() - 1) {
                idx.push([i0, fa[k].as_u64()? as u32, fa[k + 1].as_u64()? as u32]);
            }
        }
    }
    Some((verts, idx))
}

fn default_category_for_kind(kind: &str) -> &'static str {
    match kind {
        "wall" => "OST_Walls",
        "floor" => "OST_Floors",
        "roof" => "OST_Roofs",
        "ceiling" => "OST_Ceilings",
        "toposolid" => "OST_Toposolid",
        "column" => "OST_StructuralColumns",
        "beam" => "OST_StructuralFraming",
        _ => "OST_GenericModel",
    }
}

/// Convert a Scene/BIM IR v0.1 JSON document into `ClashBody` instances in millimeters.
pub fn bodies_from_ir(doc: &Value, source_set: &str) -> Vec<ClashBody> {
    let units = doc.get("units").and_then(Value::as_str).unwrap_or("mm");
    let scale = if units.eq_ignore_ascii_case("m") { 1000.0 } else { 1.0 };
    let elements = match doc.get("elements").and_then(Value::as_array) {
        Some(a) => a,
        None => return Vec::new(),
    };

    let mut level_z: HashMap<String, f64> = HashMap::new();
    for el in elements {
        if el.get("kind").and_then(Value::as_str) == Some("level") {
            let z = el.get("elevation").and_then(Value::as_f64).unwrap_or(0.0) * scale;
            if let Some(n) = el.get("name").and_then(Value::as_str) {
                level_z.insert(n.to_lowercase(), z);
            }
            if let Some(sk) = el.get("sync_key").and_then(Value::as_str) {
                level_z.insert(sk.to_lowercase(), z);
            }
        }
    }

    let mut bodies = Vec::new();
    for (idx, el) in elements.iter().enumerate() {
        let kind = el.get("kind").and_then(Value::as_str).unwrap_or("").to_lowercase();
        if kind == "level" || kind == "grid" || kind == "room" || kind == "area" || kind == "opening" {
            continue;
        }
        let sync_key = el
            .get("sync_key")
            .and_then(Value::as_str)
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("el_{}", idx));
        let name = el
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(&sync_key)
            .to_string();
        let level = el.get("level").and_then(Value::as_str).unwrap_or("").to_string();
        let lvl_z = level_z.get(&level.to_lowercase()).copied().unwrap_or(0.0);
        let category = el
            .get("category")
            .or_else(|| el.get("revit").and_then(|r| r.get("category")))
            .and_then(Value::as_str)
            .unwrap_or_else(|| default_category_for_kind(&kind))
            .to_string();
        let unique_id = el
            .get("revit")
            .and_then(|r| r.get("unique_id"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let element_id = el
            .get("revit")
            .and_then(|r| r.get("element_id"))
            .and_then(Value::as_i64);
        let ifc_guid = el
            .get("extensions")
            .and_then(|x| x.get("ifc"))
            .and_then(|i| i.get("global_id"))
            .and_then(Value::as_str)
            .unwrap_or(&unique_id)
            .to_string();
        let link_name = el
            .get("link_source")
            .and_then(|ls| ls.get("link_name"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let host_id = el.get("host_sync_key").and_then(Value::as_str).map(|s| s.to_string());

        let geom: Option<RawMesh> = match kind.as_str() {
            "wall" => {
                if let Some(curve) = el.get("curve") {
                    if let Some((mut p0, mut p1)) = parse_curve_endpoints(curve, scale) {
                        let base_off = el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
                        if p0[2].abs() < 1e-3 && p1[2].abs() < 1e-3 {
                            p0[2] = lvl_z;
                            p1[2] = lvl_z;
                        }
                        p0[2] += base_off;
                        p1[2] += base_off;
                        let h = el.get("height").and_then(Value::as_f64).map(|v| v * scale).unwrap_or(3000.0);
                        box_prism_along_segment(p0, p1, 200.0, 0.0, h)
                    } else {
                        None
                    }
                } else if let Some(prof) = el.get("profile").and_then(Value::as_array) {
                    let mut pts = Vec::new();
                    for seg in prof {
                        if let Some((s, e)) = parse_curve_endpoints(seg, scale) {
                            pts.push(s);
                            pts.push(e);
                        }
                    }
                    if pts.len() >= 3 {
                        let mut mn = [f64::INFINITY; 3];
                        let mut mx = [f64::NEG_INFINITY; 3];
                        for p in &pts {
                            for k in 0..3 {
                                mn[k] = mn[k].min(p[k]);
                                mx[k] = mx[k].max(p[k]);
                            }
                        }
                        for k in 0..2 {
                            if (mx[k] - mn[k]) < 20.0 {
                                mn[k] -= 100.0;
                                mx[k] += 100.0;
                            }
                        }
                        Some(axis_box(mn, mx))
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
            "floor" | "roof" | "ceiling" | "toposolid" => {
                if let Some(bnd) = el.get("boundary").and_then(Value::as_array) {
                    let mut pts_xy = Vec::new();
                    let mut first_z = None;
                    for seg in bnd {
                        if let Some((s, _)) = parse_curve_endpoints(seg, scale) {
                            if first_z.is_none() {
                                first_z = Some(s[2]);
                            }
                            pts_xy.push([s[0], s[1]]);
                        }
                    }
                    let off = el.get("offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
                    let z_top = if !level.is_empty() && level_z.contains_key(&level.to_lowercase()) {
                        lvl_z + off
                    } else {
                        first_z.unwrap_or(0.0) + off
                    };
                    let thick = if kind == "toposolid" { 600.0 } else { 250.0 };
                    let (z0, z1) = if kind == "roof" { (z_top, z_top + thick) } else { (z_top - thick, z_top) };
                    extruded_polygon_prism(&pts_xy, z0, z1)
                } else {
                    None
                }
            }
            "column" => {
                if let Some(bp) = el.get("base_point").and_then(|p| parse_pt3(p, scale)) {
                    let h = el.get("height").and_then(Value::as_f64).map(|v| v * scale).unwrap_or(3000.0);
                    let z0 = if bp[2].abs() < 1e-3 && level_z.contains_key(&level.to_lowercase()) {
                        lvl_z
                    } else {
                        bp[2]
                    };
                    let hw = 200.0;
                    Some(axis_box([bp[0] - hw, bp[1] - hw, z0], [bp[0] + hw, bp[1] + hw, z0 + h]))
                } else {
                    None
                }
            }
            "beam" => {
                if let Some(curve) = el.get("curve") {
                    if let Some((p0, p1)) = parse_curve_endpoints(curve, scale) {
                        box_prism_along_segment(p0, p1, 250.0, -350.0, 0.0)
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
            "direct_shape" | "component_family" => {
                let m_val = el
                    .get("mesh")
                    .or_else(|| el.get("geometry_ref").and_then(|g| g.get("fallback_mesh")));
                m_val.and_then(|m| parse_inline_mesh(m, scale))
            }
            "family_instance" => el
                .get("location")
                .and_then(|p| parse_pt3(p, scale))
                .map(|loc| {
                    axis_box(
                        [loc[0] - 250.0, loc[1] - 250.0, loc[2]],
                        [loc[0] + 250.0, loc[1] + 250.0, loc[2] + 500.0],
                    )
                }),
            _ => None,
        };

        if let Some((verts, indices)) = geom {
            if let Some(bm) = build_trimesh(verts, indices) {
                bodies.push(ClashBody {
                    id: format!("{}:{}", source_set, sync_key),
                    sync_key,
                    element_id,
                    unique_id,
                    ifc_guid,
                    name,
                    kind,
                    category,
                    level,
                    source_set: source_set.to_string(),
                    link_name,
                    host_id,
                    joined_ids: HashSet::new(),
                    mesh: bm.mesh,
                    aabb_min: bm.min,
                    aabb_max: bm.max,
                    centroid: bm.centroid,
                });
            }
        }
    }
    bodies
}

// ---------------------------------------------------------------------------
// Revit Clash Geometry Cache Loader (`pull_clash_geometry` dump file)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct RevitClashDump {
    elements: Vec<RevitClashElem>,
}

#[derive(Deserialize)]
struct RevitClashElem {
    id: String,
    #[serde(default)]
    sync_key: String,
    element_id: Option<i64>,
    #[serde(default)]
    unique_id: String,
    #[serde(default)]
    ifc_guid: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    category: String,
    #[serde(default)]
    level: String,
    #[serde(default)]
    link_name: String,
    #[serde(default)]
    host_id: Option<String>,
    #[serde(default)]
    joined_ids: Vec<String>,
    vertices: Vec<f64>,
    indices: Vec<u32>,
}

pub fn bodies_from_revit_cache(path: &Path) -> Result<Vec<ClashBody>, CliError> {
    let raw = fs::read_to_string(path).map_err(|e| {
        CliError::new(
            EXIT_INTERNAL,
            "CLASH_CACHE_READ_ERROR",
            format!("Failed reading Revit clash geometry cache '{}': {}", path.display(), e),
        )
    })?;
    let dump: RevitClashDump = serde_json::from_str(&raw).map_err(|e| {
        CliError::new(
            EXIT_INTERNAL,
            "CLASH_CACHE_PARSE_ERROR",
            format!("Failed parsing Revit clash geometry cache: {}", e),
        )
    })?;

    let mut bodies = Vec::with_capacity(dump.elements.len());
    for el in dump.elements {
        if el.vertices.len() < 9 || el.indices.len() < 3 {
            continue;
        }
        let verts: Vec<[f64; 3]> = el.vertices.as_chunks::<3>().0.to_vec();
        let idx: Vec<[u32; 3]> = el.indices.as_chunks::<3>().0.to_vec();
        if let Some(bm) = build_trimesh(verts, idx) {
            let src = if el.link_name.is_empty() {
                "revit:host".to_string()
            } else {
                format!("revit:link:{}", el.link_name)
            };
            bodies.push(ClashBody {
                id: el.id,
                sync_key: el.sync_key,
                element_id: el.element_id,
                unique_id: el.unique_id,
                ifc_guid: el.ifc_guid,
                name: el.name,
                kind: el.kind,
                category: el.category,
                level: el.level,
                source_set: src,
                link_name: el.link_name,
                host_id: el.host_id,
                joined_ids: el.joined_ids.into_iter().collect(),
                mesh: bm.mesh,
                aabb_min: bm.min,
                aabb_max: bm.max,
                centroid: bm.centroid,
            });
        }
    }
    Ok(bodies)
}

// ---------------------------------------------------------------------------
// Core parry3d-f64 Narrow-Phase Geometry Math
// ---------------------------------------------------------------------------

/// 3-direction odd-even raycast parity vote to test whether `pt` is strictly inside a closed TriMesh.
fn point_inside_mesh(mesh: &TriMesh, aabb_min: [f64; 3], aabb_max: [f64; 3], pt: Vector) -> bool {
    if pt.x <= aabb_min[0]
        || pt.x >= aabb_max[0]
        || pt.y <= aabb_min[1]
        || pt.y >= aabb_max[1]
        || pt.z <= aabb_min[2]
        || pt.z >= aabb_max[2]
    {
        return false;
    }
    // 3 mutually non-axis-aligned directions to avoid hitting mesh edges/vertices
    let dirs = [
        Vector::new(0.9238795, 0.3125123, 0.2209121).normalize(),
        Vector::new(-0.2718281, 0.9182311, 0.2881234).normalize(),
        Vector::new(0.3141592, -0.2512312, 0.9154321).normalize(),
    ];
    let mut inside_votes = 0;
    for dir in dirs {
        let mut hits = 0usize;
        let mut origin = pt;
        for _ in 0..64 {
            let ray = Ray::new(origin, dir);
            if let Some(toi) = mesh.cast_ray(&Pose::IDENTITY, &ray, 1.0e9, false) {
                hits += 1;
                origin += dir * (toi + 1.0e-3);
            } else {
                break;
            }
        }
        if hits % 2 == 1 {
            inside_votes += 1;
        }
    }
    inside_votes >= 2
}

fn aabb_overlap(a: &ClashBody, b: &ClashBody) -> ([f64; 3], [f64; 3], [f64; 3]) {
    let mn = [
        a.aabb_min[0].max(b.aabb_min[0]),
        a.aabb_min[1].max(b.aabb_min[1]),
        a.aabb_min[2].max(b.aabb_min[2]),
    ];
    let mx = [
        a.aabb_max[0].min(b.aabb_max[0]),
        a.aabb_max[1].min(b.aabb_max[1]),
        a.aabb_max[2].min(b.aabb_max[2]),
    ];
    let dims = [
        (mx[0] - mn[0]).max(0.0),
        (mx[1] - mn[1]).max(0.0),
        (mx[2] - mn[2]).max(0.0),
    ];
    (mn, mx, dims)
}

fn aabb_volume(mn: [f64; 3], mx: [f64; 3]) -> f64 {
    ((mx[0] - mn[0]).max(0.0)) * ((mx[1] - mn[1]).max(0.0)) * ((mx[2] - mn[2]).max(0.0))
}

fn aabb_iou(a: &ClashBody, b: &ClashBody) -> f64 {
    let (mn, mx, _) = aabb_overlap(a, b);
    let inter = aabb_volume(mn, mx);
    if inter <= 0.0 {
        return 0.0;
    }
    let va = aabb_volume(a.aabb_min, a.aabb_max);
    let vb = aabb_volume(b.aabb_min, b.aabb_max);
    let union = (va + vb - inter).max(1e-6);
    inter / union
}

/// Measure real volumetric penetration depth (mm) between two intersecting meshes,
/// rejecting harmless coplanar face touches (depth <= tolerance_mm).
fn measure_penetration_mm(
    a: &ClashBody,
    b: &ClashBody,
    ov_min: [f64; 3],
    ov_max: [f64; 3],
    ov_dims: [f64; 3],
) -> (f64, [f64; 3]) {
    let mut best_depth = 0.0f64;
    let mut best_pt = [
        (ov_min[0] + ov_max[0]) * 0.5,
        (ov_min[1] + ov_max[1]) * 0.5,
        (ov_min[2] + ov_max[2]) * 0.5,
    ];

    // 1. Check parry3d contact penetration (when EPA finds negative distance)
    if let Ok(Some(c)) = query::contact(&Pose::IDENTITY, &a.mesh, &Pose::IDENTITY, &b.mesh, 0.0) {
        if c.dist < 0.0 && (-c.dist) > best_depth {
            best_depth = -c.dist;
            let mid = (c.point1 + c.point2) * 0.5;
            best_pt = [mid.x, mid.y, mid.z];
        }
    }

    // 2. Sample vertices & centroids of A strictly inside B (and vice versa)
    let check_samples = |src: &ClashBody, dst: &ClashBody, best_d: &mut f64, best_p: &mut [f64; 3]| {
        let verts = src.mesh.vertices();
        let stride = (verts.len() / 64).max(1);
        for v in verts.iter().step_by(stride) {
            if point_inside_mesh(&dst.mesh, dst.aabb_min, dst.aabb_max, *v) {
                let d = dst.mesh.distance_to_local_point(*v, false);
                if d > *best_d {
                    *best_d = d;
                    *best_p = [v.x, v.y, v.z];
                }
            }
        }
    };
    check_samples(a, b, &mut best_depth, &mut best_pt);
    check_samples(b, a, &mut best_depth, &mut best_pt);

    // 3. Piercing case (e.g. long beam passing straight through a thin wall:
    //    no vertex of either box is inside the other, yet the intersection volume center
    //    is strictly inside BOTH closed meshes!). Sample a small 3x3x3 grid inside the overlap AABB.
    if best_depth < 1.0 && ov_dims[0] > 1.0 && ov_dims[1] > 1.0 && ov_dims[2] > 1.0 {
        let fracs = [0.25, 0.5, 0.75];
        for &fx in &fracs {
            for &fy in &fracs {
                for &fz in &fracs {
                    let p = Vector::new(
                        ov_min[0] + ov_dims[0] * fx,
                        ov_min[1] + ov_dims[1] * fy,
                        ov_min[2] + ov_dims[2] * fz,
                    );
                    if point_inside_mesh(&a.mesh, a.aabb_min, a.aabb_max, p)
                        && point_inside_mesh(&b.mesh, b.aabb_min, b.aabb_max, p)
                    {
                        let d_est = ov_dims[0].min(ov_dims[1]).min(ov_dims[2]);
                        if d_est > best_depth {
                            best_depth = d_est;
                            best_pt = [p.x, p.y, p.z];
                        }
                    }
                }
            }
        }
    }

    (best_depth, best_pt)
}

fn rule_matches_pair(rule: &ClashRule, a: &ClashBody, b: &ClashBody) -> bool {
    let ab = rule.set_a.matches(a) && rule.set_b.matches(b);
    let ba = rule.set_a.matches(b) && rule.set_b.matches(a);
    ab || ba
}

fn is_excluded_pair(cfg: &ClashMatrixConfig, a: &ClashBody, b: &ClashBody) -> bool {
    if a.id == b.id {
        return true;
    }
    if cfg.ignore_joined && (a.joined_ids.contains(&b.id) || b.joined_ids.contains(&a.id)) {
        return true;
    }
    if cfg.ignore_hosted {
        if let Some(ha) = &a.host_id {
            if ha == &b.id || ha == &b.sync_key || ha == &b.unique_id {
                return true;
            }
        }
        if let Some(hb) = &b.host_id {
            if hb == &a.id || hb == &a.sync_key || hb == &a.unique_id {
                return true;
            }
        }
    }
    false
}

fn classify_severity(clash_type: &str, penetration_mm: f64) -> &'static str {
    match clash_type {
        "duplicate" => "critical",
        "containment" => "critical",
        "hard" => {
            if penetration_mm >= 50.0 {
                "critical"
            } else if penetration_mm >= 15.0 {
                "major"
            } else {
                "minor"
            }
        }
        _ => "minor",
    }
}

/// Run the full broad-phase (`rstar`) + parallel narrow-phase (`parry3d-f64` + `rayon`) clash engine.
pub fn run_clash_detection(bodies: &[ClashBody], cfg: &ClashMatrixConfig) -> ClashReport {
    let t0 = Instant::now();
    let rules: Vec<ClashRule> = if cfg.rules.is_empty() {
        vec![ClashRule {
            name: "All Elements".to_string(),
            mode: "all".to_string(),
            tolerance_mm: 5.0,
            clearance_mm: 0.0,
            set_a: SetFilter::default(),
            set_b: SetFilter::default(),
        }]
    } else {
        cfg.rules.clone()
    };

    let max_clearance = rules
        .iter()
        .map(|r| r.clearance_mm.max(0.0))
        .fold(0.0f64, f64::max);

    // 1. Broad-phase R*-tree build
    let entries: Vec<IndexedBody> = bodies
        .iter()
        .enumerate()
        .map(|(i, b)| IndexedBody {
            index: i,
            envelope: AABB::from_corners(b.aabb_min, b.aabb_max),
        })
        .collect();
    let rtree = RTree::bulk_load(entries);

    // 2. Collect unique candidate pairs (i < j) within max_clearance envelope
    let mut candidate_pairs: Vec<(usize, usize)> = Vec::new();
    for (i, bi) in bodies.iter().enumerate() {
        let query_env = AABB::from_corners(
            [
                bi.aabb_min[0] - max_clearance - 1.0,
                bi.aabb_min[1] - max_clearance - 1.0,
                bi.aabb_min[2] - max_clearance - 1.0,
            ],
            [
                bi.aabb_max[0] + max_clearance + 1.0,
                bi.aabb_max[1] + max_clearance + 1.0,
                bi.aabb_max[2] + max_clearance + 1.0,
            ],
        );
        for cand in rtree.locate_in_envelope_intersecting(query_env) {
            if cand.index > i {
                candidate_pairs.push((i, cand.index));
            }
        }
    }
    let broad_phase_pairs = candidate_pairs.len();

    // 3. Multithreaded narrow-phase via Rayon + parry3d-f64
    let mut findings: Vec<ClashFinding> = candidate_pairs
        .par_iter()
        .filter_map(|&(i, j)| {
            let a = &bodies[i];
            let b = &bodies[j];
            if is_excluded_pair(cfg, a, b) {
                return None;
            }

            // Pick first matching rule
            let matching_rule = rules.iter().find(|r| rule_matches_pair(r, a, b))?;
            let mode = matching_rule.mode.to_lowercase();
            let tol = matching_rule.tolerance_mm.max(0.5);
            let req_clr = matching_rule.clearance_mm.max(0.0);
            let want_dup = mode == "duplicate" || mode == "all";
            let want_hard = mode == "hard" || mode == "all";
            let want_clr = (mode == "clearance" || mode == "all") && req_clr > 0.0;

            let (ov_min, ov_max, ov_dims) = aabb_overlap(a, b);
            let min_ov_axis = ov_dims[0].min(ov_dims[1]).min(ov_dims[2]);

            // A. Duplicate check (very high AABB IoU + same kind/category)
            if want_dup && a.kind == b.kind && a.category == b.category {
                let iou = aabb_iou(a, b);
                if iou >= 0.90 {
                    let ctr = [
                        round2((a.centroid[0] + b.centroid[0]) * 0.5),
                        round2((a.centroid[1] + b.centroid[1]) * 0.5),
                        round2((a.centroid[2] + b.centroid[2]) * 0.5),
                    ];
                    let pen = round2(min_ov_axis);
                    return Some(ClashFinding {
                        id: String::new(),
                        cluster_id: String::new(),
                        rule: matching_rule.name.clone(),
                        clash_type: "duplicate".into(),
                        severity: "critical".into(),
                        penetration_mm: pen,
                        clearance_mm: Some(0.0),
                        required_clearance_mm: None,
                        location_mm: ctr,
                        bbox_min_mm: [round2(ov_min[0]), round2(ov_min[1]), round2(ov_min[2])],
                        bbox_max_mm: [round2(ov_max[0]), round2(ov_max[1]), round2(ov_max[2])],
                        element_a: ClashElementRef::from_body(a),
                        element_b: ClashElementRef::from_body(b),
                        message: format!(
                            "Duplicate {} '{}' overlaps '{}' (AABB IoU={:.0}%).",
                            a.kind,
                            a.name,
                            b.name,
                            iou * 100.0
                        ),
                        snapshot_path: None,
                    });
                }
            }

            // B. Hard Clash (Surface Intersection + Containment)
            if want_hard && min_ov_axis > tol {
                let intersects = query::intersection_test(&Pose::IDENTITY, &a.mesh, &Pose::IDENTITY, &b.mesh)
                    .map(|si| si.intersecting)
                    .unwrap_or(false);

                if intersects {
                    let (pen, pt) = measure_penetration_mm(a, b, ov_min, ov_max, ov_dims);
                    if pen > tol {
                        let sev = classify_severity("hard", pen);
                        return Some(ClashFinding {
                            id: String::new(),
                            cluster_id: String::new(),
                            rule: matching_rule.name.clone(),
                            clash_type: "hard".into(),
                            severity: sev.into(),
                            penetration_mm: round2(pen),
                            clearance_mm: Some(0.0),
                            required_clearance_mm: None,
                            location_mm: [round2(pt[0]), round2(pt[1]), round2(pt[2])],
                            bbox_min_mm: [round2(ov_min[0]), round2(ov_min[1]), round2(ov_min[2])],
                            bbox_max_mm: [round2(ov_max[0]), round2(ov_max[1]), round2(ov_max[2])],
                            element_a: ClashElementRef::from_body(a),
                            element_b: ClashElementRef::from_body(b),
                            message: format!(
                                "Hard clash ({:.1} mm penetration) between {} '{}' and {} '{}'.",
                                pen, a.kind, a.name, b.kind, b.name
                            ),
                            snapshot_path: None,
                        });
                    }
                } else {
                    // Check full containment (one solid completely inside the other without touching faces)
                    let ca = Vector::new(a.centroid[0], a.centroid[1], a.centroid[2]);
                    let cb = Vector::new(b.centroid[0], b.centroid[1], b.centroid[2]);
                    let a_in_b = point_inside_mesh(&b.mesh, b.aabb_min, b.aabb_max, ca);
                    let b_in_a = !a_in_b && point_inside_mesh(&a.mesh, a.aabb_min, a.aabb_max, cb);
                    if a_in_b || b_in_a {
                        let pt = if a_in_b { a.centroid } else { b.centroid };
                        let pen = min_ov_axis;
                        return Some(ClashFinding {
                            id: String::new(),
                            cluster_id: String::new(),
                            rule: matching_rule.name.clone(),
                            clash_type: "containment".into(),
                            severity: "critical".into(),
                            penetration_mm: round2(pen),
                            clearance_mm: Some(0.0),
                            required_clearance_mm: None,
                            location_mm: [round2(pt[0]), round2(pt[1]), round2(pt[2])],
                            bbox_min_mm: [round2(ov_min[0]), round2(ov_min[1]), round2(ov_min[2])],
                            bbox_max_mm: [round2(ov_max[0]), round2(ov_max[1]), round2(ov_max[2])],
                            element_a: ClashElementRef::from_body(a),
                            element_b: ClashElementRef::from_body(b),
                            message: format!(
                                "Full containment clash: '{}' is completely enclosed inside '{}' ({:.1} mm).",
                                if a_in_b { &a.name } else { &b.name },
                                if a_in_b { &b.name } else { &a.name },
                                pen
                            ),
                            snapshot_path: None,
                        });
                    }
                }
            }

            // C. Clearance / Soft Clash (exact minimum surface distance < req_clr)
            if want_clr {
                if let Ok(sd) = query::distance(&Pose::IDENTITY, &a.mesh, &Pose::IDENTITY, &b.mesh) {
                    // Require > 0.5 mm so flush-touching structural supports aren't flagged as clearance violations
                    if sd.distance > 0.5 && sd.distance < req_clr {
                        let ta = a.mesh.triangle(sd.subshape1);
                        let tb = b.mesh.triangle(sd.subshape2);
                        let mid = (ta.center() + tb.center()) * 0.5;
                        let mn = [
                            a.aabb_min[0].min(b.aabb_min[0]),
                            a.aabb_min[1].min(b.aabb_min[1]),
                            a.aabb_min[2].min(b.aabb_min[2]),
                        ];
                        let mx = [
                            a.aabb_max[0].max(b.aabb_max[0]),
                            a.aabb_max[1].max(b.aabb_max[1]),
                            a.aabb_max[2].max(b.aabb_max[2]),
                        ];
                        return Some(ClashFinding {
                            id: String::new(),
                            cluster_id: String::new(),
                            rule: matching_rule.name.clone(),
                            clash_type: "clearance".into(),
                            severity: "minor".into(),
                            penetration_mm: 0.0,
                            clearance_mm: Some(round2(sd.distance)),
                            required_clearance_mm: Some(round2(req_clr)),
                            location_mm: [round2(mid.x), round2(mid.y), round2(mid.z)],
                            bbox_min_mm: [round2(mn[0]), round2(mn[1]), round2(mn[2])],
                            bbox_max_mm: [round2(mx[0]), round2(mx[1]), round2(mx[2])],
                            element_a: ClashElementRef::from_body(a),
                            element_b: ClashElementRef::from_body(b),
                            message: format!(
                                "Clearance violation ({:.1} mm < {:.1} mm required) between {} '{}' and {} '{}'.",
                                sd.distance, req_clr, a.kind, a.name, b.kind, b.name
                            ),
                            snapshot_path: None,
                        });
                    }
                }
            }

            None
        })
        .collect();

    // Deterministic sort (critical first, then largest penetration, then element_a/b id)
    findings.sort_by(|x, y| {
        severity_rank(&y.severity)
            .cmp(&severity_rank(&x.severity))
            .then_with(|| y.penetration_mm.partial_cmp(&x.penetration_mm).unwrap_or(std::cmp::Ordering::Equal))
            .then_with(|| x.element_a.id.cmp(&y.element_a.id))
            .then_with(|| x.element_b.id.cmp(&y.element_b.id))
    });
    for (idx, f) in findings.iter_mut().enumerate() {
        f.id = format!("C-{:04}", idx + 1);
    }

    // 4. 3D Spatial Clustering (Union-Find)
    let clusters = cluster_findings(&mut findings, cfg.cluster_radius_mm.max(100.0));

    // 5. Summary metrics
    let mut by_type: HashMap<String, usize> = HashMap::new();
    let mut by_rule: HashMap<String, usize> = HashMap::new();
    let mut by_severity: HashMap<String, usize> = HashMap::new();
    for f in &findings {
        *by_type.entry(f.clash_type.clone()).or_insert(0) += 1;
        *by_rule.entry(f.rule.clone()).or_insert(0) += 1;
        *by_severity.entry(f.severity.clone()).or_insert(0) += 1;
    }

    let elapsed_ms = (t0.elapsed().as_secs_f64() * 1000.0 * 100.0).round() / 100.0;
    ClashReport {
        ok: findings.is_empty(),
        units: "mm".into(),
        summary: ClashSummary {
            bodies_checked: bodies.len(),
            broad_phase_pairs,
            total_clashes: findings.len(),
            clusters: clusters.len(),
            by_type,
            by_rule,
            by_severity,
            engine: "parry3d-f64 + rstar + rayon".into(),
            elapsed_ms,
        },
        clusters,
        clashes: findings,
    }
}

fn severity_rank(s: &str) -> u8 {
    match s {
        "critical" => 3,
        "major" => 2,
        _ => 1,
    }
}

fn cluster_findings(findings: &mut [ClashFinding], radius_mm: f64) -> Vec<ClashCluster> {
    let n = findings.len();
    if n == 0 {
        return Vec::new();
    }
    let mut parent: Vec<usize> = (0..n).collect();
    fn find(p: &mut [usize], mut x: usize) -> usize {
        while p[x] != x {
            p[x] = p[p[x]];
            x = p[x];
        }
        x
    }
    fn unite(p: &mut [usize], a: usize, b: usize) {
        let ra = find(p, a);
        let rb = find(p, b);
        if ra != rb {
            p[rb] = ra;
        }
    }

    let r2 = radius_mm * radius_mm;
    for i in 0..n {
        for j in (i + 1)..n {
            let dx = findings[i].location_mm[0] - findings[j].location_mm[0];
            let dy = findings[i].location_mm[1] - findings[j].location_mm[1];
            let dz = findings[i].location_mm[2] - findings[j].location_mm[2];
            if dx * dx + dy * dy + dz * dz <= r2 {
                unite(&mut parent, i, j);
            }
        }
    }

    let mut groups: HashMap<usize, Vec<usize>> = HashMap::new();
    for i in 0..n {
        let r = find(&mut parent, i);
        groups.entry(r).or_default().push(i);
    }

    let mut ordered_groups: Vec<Vec<usize>> = groups.into_values().collect();
    ordered_groups.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a[0].cmp(&b[0])));

    let mut clusters = Vec::with_capacity(ordered_groups.len());
    for (ci, idxs) in ordered_groups.into_iter().enumerate() {
        let cid = format!("CL-{:03}", ci + 1);
        let mut mn = [f64::INFINITY; 3];
        let mut mx = [f64::NEG_INFINITY; 3];
        let mut sum = [0.0f64; 3];
        let mut worst = "minor";
        let mut level = String::new();
        let mut clash_ids = Vec::with_capacity(idxs.len());

        for &idx in &idxs {
            findings[idx].cluster_id = cid.clone();
            clash_ids.push(findings[idx].id.clone());
            if severity_rank(&findings[idx].severity) > severity_rank(worst) {
                worst = match findings[idx].severity.as_str() {
                    "critical" => "critical",
                    "major" => "major",
                    _ => "minor",
                };
            }
            if level.is_empty() && !findings[idx].element_a.level.is_empty() {
                level = findings[idx].element_a.level.clone();
            }
            for k in 0..3 {
                sum[k] += findings[idx].location_mm[k];
                mn[k] = mn[k].min(findings[idx].bbox_min_mm[k]);
                mx[k] = mx[k].max(findings[idx].bbox_max_mm[k]);
            }
        }
        let cnt = idxs.len() as f64;
        clusters.push(ClashCluster {
            cluster_id: cid,
            count: idxs.len(),
            worst_severity: worst.into(),
            level,
            center_mm: [round2(sum[0] / cnt), round2(sum[1] / cnt), round2(sum[2] / cnt)],
            bbox_min_mm: [round2(mn[0]), round2(mn[1]), round2(mn[2])],
            bbox_max_mm: [round2(mx[0]), round2(mx[1]), round2(mx[2])],
            clash_ids,
            snapshot_path: None,
        });
    }
    clusters
}

pub fn print_clash_human(report: &ClashReport) {
    let s = &report.summary;
    println!(
        "Clash Check [{}] ({:.2} ms): {} bodies, {} pairs -> {} clashes in {} clusters",
        s.engine, s.elapsed_ms, s.bodies_checked, s.broad_phase_pairs, s.total_clashes, s.clusters
    );
    if !s.by_type.is_empty() {
        println!("  By type    : {:?}", s.by_type);
    }
    for f in report.clashes.iter().take(20) {
        let metric = if let Some(c) = f.clearance_mm {
            if f.clash_type == "clearance" {
                format!("clearance={:.1}mm", c)
            } else {
                format!("pen={:.1}mm", f.penetration_mm)
            }
        } else {
            format!("pen={:.1}mm", f.penetration_mm)
        };
        println!(
            "  [{} {} {}] {} ({}) <-> {} ({}) @ [{:.0}, {:.0}, {:.0}] ({})",
            f.id,
            f.cluster_id,
            f.clash_type.to_uppercase(),
            f.element_a.name,
            f.element_a.kind,
            f.element_b.name,
            f.element_b.kind,
            f.location_mm[0],
            f.location_mm[1],
            f.location_mm[2],
            metric
        );
    }
    if report.clashes.len() > 20 {
        println!("  ... and {} more clashes (use --json, --html, or --bcf)", report.clashes.len() - 20);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn hard_clash_beam_piercing_wall_and_flush_column_clean() {
        let ir = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [
                {
                    "sync_key": "slab/L01",
                    "kind": "floor",
                    "level": "Level 1",
                    "boundary": [
                        {"type": "line", "start": [0, 0, 0], "end": [6000, 0, 0]},
                        {"type": "line", "start": [6000, 0, 0], "end": [6000, 6000, 0]},
                        {"type": "line", "start": [6000, 6000, 0], "end": [0, 6000, 0]},
                        {"type": "line", "start": [0, 6000, 0], "end": [0, 0, 0]}
                    ]
                },
                {
                    "sync_key": "col/flush",
                    "kind": "column",
                    "level": "Level 1",
                    "base_point": [500, 500, 0],
                    "height": 3000
                },
                {
                    "sync_key": "wall/center",
                    "kind": "wall",
                    "level": "Level 1",
                    "curve": {"type": "line", "start": [3000, 1000, 0], "end": [3000, 5000, 0]},
                    "height": 3000
                },
                {
                    "sync_key": "beam/piercing",
                    "kind": "beam",
                    "level": "Level 1",
                    "curve": {"type": "line", "start": [1500, 3000, 2000], "end": [4500, 3000, 2000]}
                }
            ]
        });

        let bodies = bodies_from_ir(&ir, "test");
        let report = run_clash_detection(&bodies, &ClashMatrixConfig::default());
        assert_eq!(report.clashes.len(), 1, "Expected exactly 1 hard clash (beam vs wall), got {:?}", report.clashes);
        let c = &report.clashes[0];
        assert_eq!(c.clash_type, "hard");
        assert!(c.penetration_mm >= 150.0, "Expected ~200mm penetration, got {}", c.penetration_mm);
    }

    #[test]
    fn detects_containment_clearance_and_respects_joined() {
        let make_box_body = |id: &str, kind: &str, mn: [f64; 3], mx: [f64; 3], joined: Vec<&str>| -> ClashBody {
            let (v, i) = axis_box(mn, mx);
            let bm = build_trimesh(v, i).unwrap();
            ClashBody {
                id: id.into(),
                sync_key: id.into(),
                element_id: None,
                unique_id: id.into(),
                ifc_guid: id.into(),
                name: id.into(),
                kind: kind.into(),
                category: "OST_GenericModel".into(),
                level: "L01".into(),
                source_set: "unit".into(),
                link_name: String::new(),
                host_id: None,
                joined_ids: joined.into_iter().map(String::from).collect(),
                mesh: bm.mesh,
                aabb_min: bm.min,
                aabb_max: bm.max,
                centroid: bm.centroid,
            }
        };

        let bodies = vec![
            // 1. Thick column + tiny box completely enclosed inside it (zero intersecting faces!)
            make_box_body("outer_col", "column", [0.0, 0.0, 0.0], [1000.0, 1000.0, 3000.0], vec![]),
            make_box_body("inner_plate", "direct_shape", [300.0, 300.0, 1000.0], [500.0, 500.0, 1200.0], vec![]),
            // 2. Two pipes 25mm apart (should trigger clearance clash when clearance_mm=50)
            make_box_body("pipe_a", "direct_shape", [5000.0, 0.0, 1000.0], [6000.0, 200.0, 1200.0], vec![]),
            make_box_body("pipe_b", "direct_shape", [5000.0, 225.0, 1000.0], [6000.0, 425.0, 1200.0], vec![]),
            // 3. Joined overlapping walls (must be ignored!)
            make_box_body("joined_a", "wall", [9000.0, 0.0, 0.0], [9500.0, 200.0, 3000.0], vec!["joined_b"]),
            make_box_body("joined_b", "wall", [9300.0, 0.0, 0.0], [9800.0, 200.0, 3000.0], vec!["joined_a"]),
        ];

        let cfg = ClashMatrixConfig {
            cluster_radius_mm: 1500.0,
            ignore_joined: true,
            ignore_hosted: true,
            rules: vec![ClashRule {
                name: "All + 50mm Clearance".into(),
                mode: "all".into(),
                tolerance_mm: 5.0,
                clearance_mm: 50.0,
                set_a: SetFilter::default(),
                set_b: SetFilter::default(),
            }],
        };

        let rep = run_clash_detection(&bodies, &cfg);
        let types: Vec<&str> = rep.clashes.iter().map(|c| c.clash_type.as_str()).collect();
        assert_eq!(rep.clashes.len(), 2, "Expected containment + clearance only, got {:?}", rep.clashes);
        assert!(types.contains(&"containment"), "Missing containment clash: {:?}", rep.clashes);
        assert!(types.contains(&"clearance"), "Missing clearance clash: {:?}", rep.clashes);
    }
}
