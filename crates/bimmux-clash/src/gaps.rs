//! ARC-144: Exact 3D geometry gap search (`bimmux clash --gaps`).
//!
//! Uses the same `rstar` R*-tree broad-phase and `parry3d-f64` exact `TriMesh` narrow-phase
//! as clash detection to find unintended gaps `(min_gap_mm, max_gap_mm)` between near BIM
//! elements (top of walls/columns to slab above, wall-to-wall, wall-to-column, and frame/mullion
//! to opening edge) while suppressing contact, overlap, joined wall corners, intended exclusions,
//! and gaps filled by a third element (e.g. insulation between wall and cladding).

use crate::types::{round2, ClashBody, ClashMatrixConfig, ClashRule, SetFilter};
use bimmux_ir::errors::CliError;
use parry3d_f64::math::{Pose, Vector};
use parry3d_f64::query::{self, ClosestPoints, Ray, RayCast};
use parry3d_f64::shape::TriMesh;
use rayon::prelude::*;
use rstar::{RTree, RTreeObject, AABB};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;
use std::time::Instant;

pub const DEFAULT_MIN_GAP_MM: f64 = 2.0;
pub const DEFAULT_MAX_GAP_MM: f64 = 400.0;

#[derive(Debug, Clone)]
pub struct GapSearchOptions {
    pub min_gap_mm: f64,
    pub max_gap_mm: f64,
    pub ignore_pairs: Vec<(String, String)>,
}

impl Default for GapSearchOptions {
    fn default() -> Self {
        Self {
            min_gap_mm: DEFAULT_MIN_GAP_MM,
            max_gap_mm: DEFAULT_MAX_GAP_MM,
            ignore_pairs: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GapFinding {
    pub id: String,
    pub group_id: String,
    pub gap_kind: String,
    pub sync_key_a: String,
    pub sync_key_b: String,
    pub kind_a: String,
    pub kind_b: String,
    pub name_a: String,
    pub name_b: String,
    pub level: String,
    pub gap_mm: f64,
    pub direction: String,
    pub direction_vec: [f64; 3],
    pub point_mm: [f64; 3],
    pub point_a_mm: [f64; 3],
    pub point_b_mm: [f64; 3],
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GapGroup {
    pub group_id: String,
    pub gap_kind: String,
    pub pair_kinds: String,
    pub level: String,
    pub direction: String,
    pub count: usize,
    pub gap_mm_min: f64,
    pub gap_mm_max: f64,
    pub gap_mm_avg: f64,
    pub sample_pair: [String; 2],
    pub gap_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GapSummary {
    pub bodies_checked: usize,
    pub broad_phase_pairs: usize,
    pub gaps_checked_pairs: usize,
    pub total_gaps: usize,
    pub groups: usize,
    pub suppressed_filled: usize,
    pub min_gap_mm: f64,
    pub max_gap_mm: f64,
    pub by_kind: BTreeMap<String, usize>,
    pub engine: String,
    pub elapsed_ms: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GapReport {
    pub ok: bool,
    pub mode: String,
    pub units: String,
    pub gaps_checked: bool,
    pub gaps_status: String,
    pub gaps_checked_pairs: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gaps_not_checked_reason: Option<String>,
    pub summary: GapSummary,
    pub groups: Vec<GapGroup>,
    pub gaps: Vec<GapFinding>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub geometry_warnings: Vec<String>,
}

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

/// Simple case-insensitive glob match supporting `*`.
fn wildcard_match_ci(pattern: &str, text: &str) -> bool {
    let p = pattern.trim().to_ascii_lowercase();
    let t = text.trim().to_ascii_lowercase();
    if p == "*" {
        return true;
    }
    let p_bytes = p.as_bytes();
    let t_bytes = t.as_bytes();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_pi, mut star_ti) = (None, 0usize);
    while ti < t_bytes.len() {
        if pi < p_bytes.len() && p_bytes[pi] == t_bytes[ti] {
            pi += 1;
            ti += 1;
        } else if pi < p_bytes.len() && p_bytes[pi] == b'*' {
            star_pi = Some(pi);
            pi += 1;
            star_ti = ti;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < p_bytes.len() && p_bytes[pi] == b'*' {
        pi += 1;
    }
    pi == p_bytes.len()
}

fn pair_is_ignored(a: &ClashBody, b: &ClashBody, ignore_pairs: &[(String, String)]) -> bool {
    for (pa, pb) in ignore_pairs {
        let ab = (wildcard_match_ci(pa, &a.sync_key) || wildcard_match_ci(pa, &a.id))
            && (wildcard_match_ci(pb, &b.sync_key) || wildcard_match_ci(pb, &b.id));
        let ba = (wildcard_match_ci(pa, &b.sync_key) || wildcard_match_ci(pa, &b.id))
            && (wildcard_match_ci(pb, &a.sync_key) || wildcard_match_ci(pb, &a.id));
        if ab || ba {
            return true;
        }
    }
    false
}

/// Load an ignore-pairs YAML or JSON file (`--ignore-gaps`).
/// Accepts `[["key_a", "key_b"], ...]`, `[{"a": "...", "b": "..."}, ...]`,
/// or `{"ignore_pairs": [...]}` / `{"pairs": [...]}`.
pub fn load_ignore_gap_pairs(path: &Path) -> Result<Vec<(String, String)>, CliError> {
    let raw = fs::read_to_string(path).map_err(|e| {
        CliError::validation(
            "GAP_IGNORE_READ_ERROR",
            format!("Failed reading ignore-gaps file '{}': {}", path.display(), e),
            "Provide a valid YAML or JSON list of [sync_key_a, sync_key_b] pairs.",
            None,
        )
    })?;
    let val: Value = if path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.eq_ignore_ascii_case("json"))
    {
        serde_json::from_str(&raw).map_err(|e| {
            CliError::validation(
                "GAP_IGNORE_PARSE_ERROR",
                format!("Invalid ignore-gaps JSON: {}", e),
                "Expected a list of [sync_key_a, sync_key_b] pairs.",
                None,
            )
        })?
    } else {
        serde_yaml_ng::from_str(&raw).map_err(|e| {
            CliError::validation(
                "GAP_IGNORE_PARSE_ERROR",
                format!("Invalid ignore-gaps YAML: {}", e),
                "Expected a list of [sync_key_a, sync_key_b] pairs.",
                None,
            )
        })?
    };

    let arr = val
        .as_array()
        .or_else(|| val.get("ignore_pairs").and_then(Value::as_array))
        .or_else(|| val.get("ignore_gap_pairs").and_then(Value::as_array))
        .or_else(|| val.get("pairs").and_then(Value::as_array))
        .ok_or_else(|| {
            CliError::validation(
                "GAP_IGNORE_SCHEMA_ERROR",
                "Ignore-gaps file must be a list of pairs or an object with 'ignore_pairs'/'pairs'.",
                "Example: [[\"wall/a\", \"floor/b\"]]",
                None,
            )
        })?;

    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        if let Some(pair) = item.as_array() {
            if pair.len() >= 2 {
                if let (Some(a), Some(b)) = (pair[0].as_str(), pair[1].as_str()) {
                    out.push((a.trim().to_string(), b.trim().to_string()));
                }
            }
        } else if let Some(obj) = item.as_object() {
            let a = obj
                .get("a")
                .or_else(|| obj.get("sync_key_a"))
                .and_then(Value::as_str);
            let b = obj
                .get("b")
                .or_else(|| obj.get("sync_key_b"))
                .and_then(Value::as_str);
            if let (Some(a), Some(b)) = (a, b) {
                out.push((a.trim().to_string(), b.trim().to_string()));
            }
        }
    }
    Ok(out)
}

fn map_ifc_class_to_role(token: &str) -> Option<&'static str> {
    match token.trim().to_ascii_lowercase().as_str() {
        "ifcwall" | "ifcwallstandardcase" | "ifcwallelementedcase" => Some("wall"),
        "ifccurtainwall" => Some("curtain_wall"),
        "ifccolumn" | "ifccolumnstandardcase" => Some("column"),
        "ifcslab" | "ifcslabstandardcase" | "ifcslabelementedcase" => Some("floor"),
        "ifcroof" => Some("roof"),
        "ifccovering" => Some("ceiling"),
        "ifcdoor" | "ifcdoorstandardcase" => Some("door"),
        "ifcwindow" | "ifcwindowstandardcase" => Some("window"),
        "ifcplate" | "ifcplatestandardcase" => Some("curtain_panel"),
        "ifcmember" | "ifcmemberstandardcase" => Some("curtain_mullion"),
        "ifcbeam" | "ifcbeamstandardcase" => Some("beam"),
        "ifcstair" | "ifcstairflight" => Some("stair"),
        "ifcramp" | "ifcrampflight" => Some("ramp"),
        "ifcrailing" => Some("railing"),
        "ifcfooting" | "ifcpile" => Some("foundation"),
        _ => None,
    }
}

fn extract_ifc_class_role(text: &str) -> Option<&'static str> {
    for tok in text.split(|c: char| !c.is_ascii_alphanumeric()) {
        if tok.len() >= 6 && tok[..3].eq_ignore_ascii_case("ifc") {
            if let Some(role) = map_ifc_class_to_role(tok) {
                return Some(role);
            }
        }
    }
    None
}

fn map_category_to_role(cat: &str) -> Option<&'static str> {
    if let Some(role) = map_ifc_class_to_role(cat) {
        return Some(role);
    }
    match cat.trim().to_ascii_lowercase().as_str() {
        "ost_walls" | "walls" => Some("wall"),
        "ost_floors" | "floors" => Some("floor"),
        "ost_roofs" | "roofs" => Some("roof"),
        "ost_ceilings" | "ceilings" => Some("ceiling"),
        "ost_columns" | "ost_structuralcolumns" | "columns" | "structural columns" => {
            Some("column")
        }
        "ost_doors" | "doors" => Some("door"),
        "ost_windows" | "windows" => Some("window"),
        "ost_curtainwallmullions" | "curtain wall mullions" => Some("curtain_mullion"),
        "ost_curtainwallpanels" | "curtain panels" => Some("curtain_panel"),
        "ost_curtain_systems" | "curtain systems" | "curtain walls" => Some("curtain_wall"),
        "ost_structuralframing" | "structural framing" => Some("beam"),
        "ost_stairs" | "stairs" => Some("stair"),
        "ost_ramps" | "ramps" => Some("ramp"),
        "ost_stairsrailing" | "railings" => Some("railing"),
        "ost_structuralfoundation" | "structural foundations" => Some("foundation"),
        _ => None,
    }
}

/// Resolve a `ClashBody` to a canonical structural/architectural gap role across native IR `kind`s,
/// explicit `ifc_class` (`extensions.ifc_class` / `extensions.ifc.class`), IFC class tokens in
/// `category`/`sync_key`, and Revit `OST_*` categories.
///
/// When `body.ifc_class` is explicitly populated, it takes precedence and an unmapped IFC class
/// (such as `IfcBuildingElementProxy`) will NOT be overridden by free-text `name` or fallback
/// categories.
pub fn effective_gap_role(body: &ClashBody) -> &str {
    match body.kind.trim() {
        "wall" => return "wall",
        "column" => return "column",
        "floor" | "slab" => return "floor",
        "roof" => return "roof",
        "ceiling" => return "ceiling",
        "door" => return "door",
        "window" => return "window",
        "curtain_wall" | "curtainwall" => return "curtain_wall",
        "curtain_mullion" | "mullion" => return "curtain_mullion",
        "curtain_panel" => return "curtain_panel",
        "beam" => return "beam",
        "stair" => return "stair",
        "ramp" => return "ramp",
        "railing" => return "railing",
        other => {
            if let Some(role) = map_ifc_class_to_role(other) {
                return role;
            }
        }
    }

    // Explicit `extensions.ifc_class` / `extensions.ifc.class` is authoritative when present:
    // map known IFC classes directly and keep unmapped classes (e.g. `IfcBuildingElementProxy`)
    // unrecognized so free-text names or generic categories cannot misclassify them.
    let explicit_ifc = body.ifc_class.trim();
    if !explicit_ifc.is_empty() {
        if let Some(role) = map_ifc_class_to_role(explicit_ifc) {
            return role;
        }
        return body.kind.as_str();
    }

    // Fallback when `ifc_class` metadata was not attached: prefer explicit IFC class tokens in
    // `category` or `sync_key` (more specific than `OST_*`, e.g. `IfcCurtainWall` vs `OST_Walls`,
    // `IfcPlate`/`IfcMember` vs `OST_StructuralFraming`), then Revit `OST_*` category mapping.
    // Free-text `body.name` is intentionally not scanned to avoid false positives on proxies.
    if let Some(role) = map_ifc_class_to_role(&body.category) {
        return role;
    }
    if let Some(role) = extract_ifc_class_role(&body.sync_key) {
        return role;
    }
    if let Some(role) = map_category_to_role(&body.category) {
        return role;
    }

    body.kind.as_str()
}

fn is_slab_kind(kind: &str) -> bool {
    matches!(kind, "floor" | "roof" | "ceiling")
}

fn is_frame_or_insert(b: &ClashBody) -> bool {
    let role = effective_gap_role(b);
    if matches!(
        role,
        "door" | "window" | "curtain_wall" | "curtain_mullion" | "curtain_panel"
    ) {
        return true;
    }
    if matches!(role, "wall" | "column") || is_slab_kind(role) {
        return false;
    }
    // An explicit unmapped IFC class (e.g. `IfcBuildingElementProxy`) must not be promoted by name.
    if !b.ifc_class.trim().is_empty() {
        return false;
    }
    if b.host_sync_key.is_some() && b.kind == "family_instance" {
        return true;
    }
    let hay = format!("{} {} {}", b.category, b.name, b.sync_key).to_ascii_lowercase();
    hay.contains("door")
        || hay.contains("window")
        || hay.contains("mullion")
        || hay.contains("frame")
        || hay.contains("curtain")
        || hay.contains("storefront")
        || hay.contains("glaz")
        || hay.contains("vitrazh")
        || hay.contains("импост")
        || hay.contains("рам")
        || hay.contains("окн")
        || hay.contains("двер")
}

fn rule_matches(rule: &ClashRule, a: &ClashBody, b: &ClashBody) -> bool {
    (rule.set_a.matches(a) && rule.set_b.matches(b))
        || (rule.set_a.matches(b) && rule.set_b.matches(a))
}

fn point_inside_mesh(mesh: &TriMesh, aabb_min: [f64; 3], aabb_max: [f64; 3], pt: Vector) -> bool {
    if pt.x <= aabb_min[0] + 1e-4
        || pt.x >= aabb_max[0] - 1e-4
        || pt.y <= aabb_min[1] + 1e-4
        || pt.y >= aabb_max[1] - 1e-4
        || pt.z <= aabb_min[2] + 1e-4
        || pt.z >= aabb_max[2] - 1e-4
    {
        return false;
    }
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

fn aabbs_overlap(a: &ClashBody, b: &ClashBody) -> bool {
    a.aabb_min[0] < b.aabb_max[0]
        && b.aabb_min[0] < a.aabb_max[0]
        && a.aabb_min[1] < b.aabb_max[1]
        && b.aabb_min[1] < a.aabb_max[1]
        && a.aabb_min[2] < b.aabb_max[2]
        && b.aabb_min[2] < a.aabb_max[2]
}

fn z_overlap_mm(a: &ClashBody, b: &ClashBody) -> f64 {
    (a.aabb_max[2].min(b.aabb_max[2]) - a.aabb_min[2].max(b.aabb_min[2])).max(0.0)
}

fn xy_overlap(a: &ClashBody, b: &ClashBody) -> (f64, f64) {
    let ox = (a.aabb_max[0].min(b.aabb_max[0]) - a.aabb_min[0].max(b.aabb_min[0])).max(0.0);
    let oy = (a.aabb_max[1].min(b.aabb_max[1]) - a.aabb_min[1].max(b.aabb_min[1])).max(0.0);
    (ox, oy)
}

/// Classify a candidate pair into a default gap category and canonical (A, B) ordering,
/// returning `None` if this kind-pair is outside the default structural/architectural scope.
/// When explicit matrix `gap` rules are provided, callers use those instead.
fn classify_default_pair(a: &ClashBody, b: &ClashBody) -> Option<(&'static str, bool)> {
    let ra = effective_gap_role(a);
    let rb = effective_gap_role(b);

    // 1. Top of wall/column/curtain_wall to slab above (canonical order: vertical element A -> slab B)
    if matches!(ra, "wall" | "column" | "curtain_wall") && is_slab_kind(rb) {
        let (ox, oy) = xy_overlap(a, b);
        if ox > 1.0 && oy > 1.0 && b.aabb_min[2] >= a.aabb_max[2] - 5.0 {
            return Some(("top_to_slab", false));
        }
    }
    if matches!(rb, "wall" | "column" | "curtain_wall") && is_slab_kind(ra) {
        let (ox, oy) = xy_overlap(a, b);
        if ox > 1.0 && oy > 1.0 && a.aabb_min[2] >= b.aabb_max[2] - 5.0 {
            return Some(("top_to_slab", true));
        }
    }

    // 2. Frame / mullion / insert to wall opening edge
    if ra == "wall"
        && is_frame_or_insert(b)
        && rb != "wall"
        && (z_overlap_mm(a, b) > 5.0 || b.host_sync_key.as_deref() == Some(a.sync_key.as_str()))
    {
        return Some(("frame_to_opening", true));
    }
    if rb == "wall"
        && is_frame_or_insert(a)
        && ra != "wall"
        && (z_overlap_mm(a, b) > 5.0 || a.host_sync_key.as_deref() == Some(b.sync_key.as_str()))
    {
        return Some(("frame_to_opening", false));
    }

    // 3. Wall to wall (horizontal gap on overlapping Z range)
    if ra == "wall" && rb == "wall" && z_overlap_mm(a, b) > 20.0 {
        return Some(("wall_to_wall", false));
    }

    // 4. Wall to column (horizontal gap on overlapping Z range)
    if ra == "wall" && rb == "column" && z_overlap_mm(a, b) > 20.0 {
        return Some(("wall_to_column", false));
    }
    if rb == "wall" && ra == "column" && z_overlap_mm(a, b) > 20.0 {
        return Some(("wall_to_column", true));
    }

    None
}

fn rule_has_distinct_pair(rule: &ClashRule, bodies: &[ClashBody]) -> bool {
    let mut first_a_id: Option<&str> = None;
    let mut second_a_id: Option<&str> = None;
    let mut first_b_id: Option<&str> = None;
    let mut second_b_id: Option<&str> = None;

    for b in bodies {
        let id = b.id.as_str();
        if rule.set_a.matches(b) {
            match first_a_id {
                None => first_a_id = Some(id),
                Some(prev) if prev != id && second_a_id.is_none() => second_a_id = Some(id),
                _ => {}
            }
        }
        if rule.set_b.matches(b) {
            match first_b_id {
                None => first_b_id = Some(id),
                Some(prev) if prev != id && second_b_id.is_none() => second_b_id = Some(id),
                _ => {}
            }
        }
        if let (Some(a1), Some(b1)) = (first_a_id, first_b_id) {
            if a1 != b1 || second_a_id.is_some() || second_b_id.is_some() {
                return true;
            }
        }
    }
    false
}

fn has_eligible_default_roles(bodies: &[ClashBody]) -> bool {
    let mut walls = 0usize;
    let mut columns = 0usize;
    let mut curtain_walls = 0usize;
    let mut slabs = 0usize;
    let mut inserts = 0usize;
    for b in bodies {
        let role = effective_gap_role(b);
        match role {
            "wall" => walls += 1,
            "column" => columns += 1,
            "curtain_wall" => {
                curtain_walls += 1;
                inserts += 1;
            }
            r if is_slab_kind(r) => slabs += 1,
            _ => {
                if is_frame_or_insert(b) {
                    inserts += 1;
                }
            }
        }
    }
    ((walls + columns + curtain_walls) > 0 && slabs > 0)
        || walls >= 2
        || (walls > 0 && columns > 0)
        || (walls > 0 && inserts > 0)
}

fn direction_label(u: [f64; 3]) -> String {
    let ax = u[0].abs();
    let ay = u[1].abs();
    let az = u[2].abs();
    if az >= 0.85 {
        if u[2] >= 0.0 { "+Z".into() } else { "-Z".into() }
    } else if ax >= 0.85 {
        if u[0] >= 0.0 { "+X".into() } else { "-X".into() }
    } else if ay >= 0.85 {
        if u[1] >= 0.0 { "+Y".into() } else { "-Y".into() }
    } else {
        format!("[{:.2}, {:.2}, {:.2}]", u[0], u[1], u[2])
    }
}

/// If `pt_a` and `pt_b` lie on the boundary corner of two overlapping faces (common when parry3d
/// resolves parallel faces at a shared box edge), shift the witness pair to the center of the
/// shared transverse AABB overlap when both shifted points still lie on the respective meshes.
fn center_witness_points(
    a: &ClashBody,
    b: &ClashBody,
    pa: Vector,
    pb: Vector,
) -> (Vector, Vector) {
    let diff = pb - pa;
    let dist = diff.length();
    if dist < 1e-3 {
        return (pa, pb);
    }
    let dir = diff / dist;
    let mut cand_a = [pa.x, pa.y, pa.z];
    let mut cand_b = [pb.x, pb.y, pb.z];
    let mut shifted = false;
    let d_arr = [dir.x, dir.y, dir.z];

    for axis in 0..3 {
        if d_arr[axis].abs() < 0.15 {
            let lo = a.aabb_min[axis].max(b.aabb_min[axis]);
            let hi = a.aabb_max[axis].min(b.aabb_max[axis]);
            if hi - lo > 4.0 {
                let mid = 0.5 * (lo + hi);
                cand_a[axis] = mid;
                cand_b[axis] = mid;
                shifted = true;
            }
        }
    }
    if !shifted {
        return (pa, pb);
    }
    let ca = Vector::new(cand_a[0], cand_a[1], cand_a[2]);
    let cb = Vector::new(cand_b[0], cand_b[1], cand_b[2]);
    use parry3d_f64::query::PointQuery;
    if a.mesh.distance_to_local_point(ca, false) <= 0.5
        && b.mesh.distance_to_local_point(cb, false) <= 0.5
    {
        (ca, cb)
    } else {
        (pa, pb)
    }
}

/// Test whether the open segment `(pt_a, pt_b)` is physically occupied/blocked by a third element
/// (e.g. insulation between wall and cladding), rejecting grazing surface touches such as the floor
/// slab underneath two walls.
fn is_gap_filled_by_third(
    idx_a: usize,
    idx_b: usize,
    pt_a: Vector,
    pt_b: Vector,
    bodies: &[ClashBody],
    rtree: &RTree<IndexedBody>,
) -> bool {
    let diff = pt_b - pt_a;
    let dist = diff.length();
    if dist < 1e-3 {
        return false;
    }
    let dir = diff / dist;
    let pad = 1.0;
    let seg_env = AABB::from_corners(
        [
            pt_a.x.min(pt_b.x) - pad,
            pt_a.y.min(pt_b.y) - pad,
            pt_a.z.min(pt_b.z) - pad,
        ],
        [
            pt_a.x.max(pt_b.x) + pad,
            pt_a.y.max(pt_b.y) + pad,
            pt_a.z.max(pt_b.z) + pad,
        ],
    );

    let ray_origin = pt_a + dir * 0.5;
    let ray_len = (dist - 1.0).max(0.1);
    let ray = Ray::new(ray_origin, dir);
    let samples = [
        pt_a + dir * (dist * 0.25),
        pt_a + dir * (dist * 0.50),
        pt_a + dir * (dist * 0.75),
    ];

    for cand in rtree.locate_in_envelope_intersecting(seg_env) {
        let k = cand.index;
        if k == idx_a || k == idx_b {
            continue;
        }
        let bk = &bodies[k];
        // 1. Any sample strictly inside the third body's closed volume
        if samples
            .iter()
            .any(|&s| point_inside_mesh(&bk.mesh, bk.aabb_min, bk.aabb_max, s))
        {
            return true;
        }
        // 2. Transverse ray hit across the gap segment (rejects coplanar grazing hits where |n.dir| ~ 0)
        if let Some(hit) = bk
            .mesh
            .cast_ray_and_get_normal(&Pose::IDENTITY, &ray, ray_len, false)
        {
            if hit.time_of_impact >= 0.0
                && hit.time_of_impact <= ray_len
                && hit.normal.dot(dir).abs() > 0.25
            {
                return true;
            }
        }
    }
    false
}

/// For a hosted insert (`frame_to_opening`) that touches its host wall on one side (e.g. sill) so
/// global distance is 0, also check if any side of the insert leaves a gap inside the host wall's
/// opening cavity (relying on the host wall's actual cut `TriMesh` via axis-aligned raycasts from
/// the insert's side faces toward the opening perimeter).
fn probe_hosted_opening_edge_gaps(
    idx_insert: usize,
    idx_wall: usize,
    bodies: &[ClashBody],
    rtree: &RTree<IndexedBody>,
    min_gap_mm: f64,
    max_gap_mm: f64,
) -> Vec<(f64, Vector, Vector)> {
    let ins = &bodies[idx_insert];
    let wall = &bodies[idx_wall];
    let Some((w0, w1)) = wall.axis_endpoints else {
        return Vec::new();
    };
    let dx = w1[0] - w0[0];
    let dy = w1[1] - w0[1];
    let wlen = dx.hypot(dy);
    if wlen < 10.0 {
        return Vec::new();
    }
    let dir_u = Vector::new(dx / wlen, dy / wlen, 0.0);
    let dir_z = Vector::new(0.0, 0.0, 1.0);

    // Project insert vertices onto wall axis (u) and z to get its exact frame extents in wall plane
    let mut u_min = f64::INFINITY;
    let mut u_max = f64::NEG_INFINITY;
    let mut z_min = f64::INFINITY;
    let mut z_max = f64::NEG_INFINITY;
    let w0_v = Vector::new(w0[0], w0[1], w0[2]);
    for v in ins.mesh.vertices() {
        let rel = *v - w0_v;
        let u = rel.dot(dir_u);
        u_min = u_min.min(u);
        u_max = u_max.max(u);
        z_min = z_min.min(v.z);
        z_max = z_max.max(v.z);
    }
    if !u_min.is_finite() || u_max - u_min < 20.0 || z_max - z_min < 20.0 {
        return Vec::new();
    }

    let u_mid = 0.5 * (u_min + u_max);
    let z_mid = 0.5 * (z_min + z_max);
    let pt_on_axis = |u: f64, z: f64| Vector::new(w0[0] + dir_u.x * u, w0[1] + dir_u.y * u, z);

    // Probe 4 directions outward from the frame toward the host wall's opening perimeter:
    // +Z (head), -Z (sill), -U (left jamb), +U (right jamb).
    let probes = [
        (pt_on_axis(u_mid, z_max), dir_z),
        (pt_on_axis(u_mid, z_min), -dir_z),
        (pt_on_axis(u_min, z_mid), -dir_u),
        (pt_on_axis(u_max, z_mid), dir_u),
    ];

    let mut out = Vec::new();
    for (start, ray_dir) in probes {
        // Step 0.5 mm off the insert face so we don't catch a flush-touching wall face at toi == 0.
        let ray = Ray::new(start, ray_dir);
        if let Some(hit) = wall
            .mesh
            .cast_ray_and_get_normal(&Pose::IDENTITY, &ray, max_gap_mm, false)
        {
            let d = hit.time_of_impact;
            if d > min_gap_mm && d < max_gap_mm {
                let pt_b = start + ray_dir * d;
                if !is_gap_filled_by_third(idx_insert, idx_wall, start, pt_b, bodies, rtree) {
                    out.push((d, start, pt_b));
                }
            }
        }
    }
    out
}

/// Run exact 3D geometry gap detection over `bodies` using `rstar` + `parry3d-f64` + `rayon`.
pub fn run_gap_detection(
    bodies: &[ClashBody],
    cfg: &ClashMatrixConfig,
    opts: &GapSearchOptions,
) -> GapReport {
    let t0 = Instant::now();
    let min_gap = opts.min_gap_mm.max(0.0);
    let max_gap = opts.max_gap_mm.max(min_gap + 0.1);

    let mut ignore_pairs = opts.ignore_pairs.clone();
    for pair in &cfg.ignore_gap_pairs {
        ignore_pairs.push((pair[0].clone(), pair[1].clone()));
    }

    // Separate explicit gap include rules and exclude rules from matrix config
    let gap_include_rules: Vec<&ClashRule> = cfg
        .rules
        .iter()
        .filter(|r| r.mode.eq_ignore_ascii_case("gap"))
        .collect();
    let gap_exclude_rules: Vec<&ClashRule> = cfg
        .rules
        .iter()
        .filter(|r| {
            let m = r.mode.to_ascii_lowercase();
            matches!(
                m.as_str(),
                "gap_ignore" | "ignore_gap" | "gap_exclude" | "ignore" | "exclude"
            )
        })
        .collect();

    // 1. Build R*-tree over all bodies
    let entries: Vec<IndexedBody> = bodies
        .iter()
        .enumerate()
        .map(|(i, b)| IndexedBody {
            index: i,
            envelope: AABB::from_corners(b.aabb_min, b.aabb_max),
        })
        .collect();
    let rtree = RTree::bulk_load(entries);

    // 2. Collect broad-phase candidate pairs (i < j) within max_gap_mm
    let pad = max_gap + 1.0;
    let mut candidate_pairs: Vec<(usize, usize)> = Vec::new();
    for (i, bi) in bodies.iter().enumerate() {
        let query_env = AABB::from_corners(
            [
                bi.aabb_min[0] - pad,
                bi.aabb_min[1] - pad,
                bi.aabb_min[2] - pad,
            ],
            [
                bi.aabb_max[0] + pad,
                bi.aabb_max[1] + pad,
                bi.aabb_max[2] + pad,
            ],
        );
        for cand in rtree.locate_in_envelope_intersecting(query_env) {
            if cand.index > i {
                candidate_pairs.push((i, cand.index));
            }
        }
    }
    let broad_phase_pairs = candidate_pairs.len();

    // 3. Multithreaded exact narrow-phase + filled-gap occlusion filter
    // Returns `(findings, suppressed_filled, pair_evaluated)`.
    let eval_results: Vec<(Vec<GapFinding>, usize, usize)> = candidate_pairs
        .par_iter()
        .map(|&(i, j)| {
            let bi = &bodies[i];
            let bj = &bodies[j];
            if bi.id == bj.id {
                return (Vec::new(), 0, 0);
            }
            if cfg.ignore_joined
                && (bi.joined_ids.contains(&bj.id) || bj.joined_ids.contains(&bi.id))
            {
                return (Vec::new(), 0, 0);
            }
            if pair_is_ignored(bi, bj, &ignore_pairs) {
                return (Vec::new(), 0, 0);
            }
            if gap_exclude_rules.iter().any(|r| rule_matches(r, bi, bj)) {
                return (Vec::new(), 0, 0);
            }

            // Determine gap category & canonical (a, b) ordering
            let (gap_kind, swap, custom_min, custom_max) = if !gap_include_rules.is_empty() {
                let Some(rule) = gap_include_rules.iter().find(|r| rule_matches(r, bi, bj)) else {
                    return (Vec::new(), 0, 0);
                };
                let r_min = if rule.tolerance_mm > 0.0 {
                    rule.tolerance_mm
                } else {
                    min_gap
                };
                let r_max = if rule.clearance_mm > r_min {
                    rule.clearance_mm
                } else {
                    max_gap
                };
                (rule.name.clone(), false, r_min, r_max)
            } else {
                let Some((gk, sw)) = classify_default_pair(bi, bj) else {
                    return (Vec::new(), 0, 0);
                };
                (gk.to_string(), sw, min_gap, max_gap)
            };

            let (idx_a, idx_b) = if swap { (j, i) } else { (i, j) };
            let a = &bodies[idx_a];
            let b = &bodies[idx_b];

            // Compute exact surface closest points with margin `custom_max`
            let cp = match query::closest_points(
                &Pose::IDENTITY,
                &a.mesh,
                &Pose::IDENTITY,
                &b.mesh,
                custom_max,
            ) {
                Ok(c) => c,
                Err(_) => return (Vec::new(), 0, 1),
            };

            let mut found = Vec::new();
            let mut suppressed = 0usize;

            match cp {
                ClosestPoints::Intersecting => {
                    // Contact or overlap is NOT a gap — except for a hosted frame touching on one side
                    // (e.g. sill) while leaving an air gap at the head or jamb of its wall opening.
                    if gap_kind == "frame_to_opening"
                        && effective_gap_role(b) == "wall"
                        && a.host_sync_key.as_deref() == Some(b.sync_key.as_str())
                    {
                        for (d, pa, pb) in probe_hosted_opening_edge_gaps(
                            idx_a, idx_b, bodies, &rtree, custom_min, custom_max,
                        ) {
                            found.push(make_finding(a, b, &gap_kind, d, pa, pb));
                        }
                    }
                }
                ClosestPoints::Disjoint => {}
                ClosestPoints::WithinMargin(pa, pb) => {
                    let diff = pb - pa;
                    let dist = diff.length();
                    if dist <= custom_min || dist >= custom_max {
                        return (Vec::new(), 0, 1);
                    }
                    // Reject full containment (hollow TriMesh surface distance when A is inside B)
                    if aabbs_overlap(a, b)
                        && (point_inside_mesh(&b.mesh, b.aabb_min, b.aabb_max, pa)
                            || point_inside_mesh(&a.mesh, a.aabb_min, a.aabb_max, pb))
                    {
                        return (Vec::new(), 0, 1);
                    }
                    let dir = diff / dist;
                    // Enforce directional intent for default categories so e.g. side-by-side walls/slabs aren't misclassified
                    if gap_include_rules.is_empty() {
                        match gap_kind.as_str() {
                            "top_to_slab" if dir.z < 0.70 => {
                                return (Vec::new(), 0, 1);
                            }
                            "wall_to_wall" | "wall_to_column" if dir.z.abs() >= 0.50 => {
                                return (Vec::new(), 0, 1);
                            }
                            _ => {}
                        }
                    }
                    let (pa, pb) = center_witness_points(a, b, pa, pb);
                    if is_gap_filled_by_third(idx_a, idx_b, pa, pb, bodies, &rtree) {
                        suppressed += 1;
                    } else {
                        found.push(make_finding(a, b, &gap_kind, dist, pa, pb));
                    }
                }
            }

            (found, suppressed, 1)
        })
        .collect();

    let mut gaps: Vec<GapFinding> = Vec::new();
    let mut suppressed_filled = 0usize;
    let mut gaps_checked_pairs = 0usize;
    for (fs, sup, eval_cnt) in eval_results {
        gaps.extend(fs);
        suppressed_filled += sup;
        gaps_checked_pairs += eval_cnt;
    }

    let has_eligible_roles = if !gap_include_rules.is_empty() {
        bodies.len() >= 2
            && gap_include_rules
                .iter()
                .any(|r| rule_has_distinct_pair(r, bodies))
    } else {
        has_eligible_default_roles(bodies)
    };

    let gaps_checked = gaps_checked_pairs > 0 || has_eligible_roles;
    let gaps_status = if gaps_checked {
        "checked".to_string()
    } else {
        "not_checked".to_string()
    };
    let gaps_not_checked_reason = if gaps_checked {
        None
    } else if bodies.is_empty() {
        Some("No 3D bodies available for gap detection.".to_string())
    } else if !gap_include_rules.is_empty() {
        Some(format!(
            "0 eligible pairs matched configured gap rules across {} bodies.",
            bodies.len()
        ))
    } else {
        Some(format!(
            "0 eligible wall/slab/column/opening pairs recognized across {} bodies.",
            bodies.len()
        ))
    };

    // Deterministic sort: largest gap first within kind, then sync_keys
    gaps.sort_by(|x, y| {
        x.gap_kind
            .cmp(&y.gap_kind)
            .then_with(|| y.gap_mm.total_cmp(&x.gap_mm))
            .then_with(|| x.sync_key_a.cmp(&y.sync_key_a))
            .then_with(|| x.sync_key_b.cmp(&y.sync_key_b))
    });
    for (idx, g) in gaps.iter_mut().enumerate() {
        g.id = format!("GAP-{:04}", idx + 1);
    }

    // 4. Group repeated cases by (gap_kind, kind_a, kind_b, level, direction, quantized 5mm bucket)
    type GapGroupKey = (String, String, String, String, String, i64);
    let mut buckets: HashMap<GapGroupKey, Vec<usize>> = HashMap::new();
    for (idx, g) in gaps.iter().enumerate() {
        let bucket_mm = (g.gap_mm / 5.0).round() as i64;
        let key = (
            g.gap_kind.clone(),
            g.kind_a.clone(),
            g.kind_b.clone(),
            g.level.clone(),
            g.direction.clone(),
            bucket_mm,
        );
        buckets.entry(key).or_default().push(idx);
    }
    let mut ordered_groups: Vec<Vec<usize>> = buckets.into_values().collect();
    ordered_groups.sort_by(|a, b| {
        b.len()
            .cmp(&a.len())
            .then_with(|| gaps[b[0]].gap_mm.total_cmp(&gaps[a[0]].gap_mm))
            .then_with(|| gaps[a[0]].id.cmp(&gaps[b[0]].id))
    });

    let mut groups = Vec::with_capacity(ordered_groups.len());
    for (gi, idxs) in ordered_groups.into_iter().enumerate() {
        let gid = format!("G-{:03}", gi + 1);
        let mut mn = f64::INFINITY;
        let mut mx = f64::NEG_INFINITY;
        let mut sum = 0.0;
        let mut gap_ids = Vec::with_capacity(idxs.len());
        for &idx in &idxs {
            gaps[idx].group_id = gid.clone();
            let d = gaps[idx].gap_mm;
            mn = mn.min(d);
            mx = mx.max(d);
            sum += d;
            gap_ids.push(gaps[idx].id.clone());
        }
        let first = &gaps[idxs[0]];
        groups.push(GapGroup {
            group_id: gid,
            gap_kind: first.gap_kind.clone(),
            pair_kinds: format!("{} -> {}", first.kind_a, first.kind_b),
            level: first.level.clone(),
            direction: first.direction.clone(),
            count: idxs.len(),
            gap_mm_min: round2(mn),
            gap_mm_max: round2(mx),
            gap_mm_avg: round2(sum / idxs.len() as f64),
            sample_pair: [first.sync_key_a.clone(), first.sync_key_b.clone()],
            gap_ids,
        });
    }

    let mut by_kind: BTreeMap<String, usize> = BTreeMap::new();
    for g in &gaps {
        *by_kind.entry(g.gap_kind.clone()).or_insert(0) += 1;
    }

    let elapsed_ms = round2(t0.elapsed().as_secs_f64() * 1000.0);
    GapReport {
        ok: gaps_checked && gaps.is_empty(),
        mode: "gaps".to_string(),
        units: "mm".to_string(),
        gaps_checked,
        gaps_status,
        gaps_checked_pairs,
        gaps_not_checked_reason,
        summary: GapSummary {
            bodies_checked: bodies.len(),
            broad_phase_pairs,
            gaps_checked_pairs,
            total_gaps: gaps.len(),
            groups: groups.len(),
            suppressed_filled,
            min_gap_mm: round2(min_gap),
            max_gap_mm: round2(max_gap),
            by_kind,
            engine: "parry3d-f64 + rstar + rayon".to_string(),
            elapsed_ms,
        },
        groups,
        gaps,
        geometry_warnings: Vec::new(),
    }
}

fn make_finding(
    a: &ClashBody,
    b: &ClashBody,
    gap_kind: &str,
    dist: f64,
    pa: Vector,
    pb: Vector,
) -> GapFinding {
    let dir = (pb - pa) / dist.max(1e-9);
    let dvec = [round2(dir.x), round2(dir.y), round2(dir.z)];
    let dlabel = direction_label([dir.x, dir.y, dir.z]);
    let mid = (pa + pb) * 0.5;
    let level = if !a.level.is_empty() {
        a.level.clone()
    } else {
        b.level.clone()
    };
    let role_a = effective_gap_role(a);
    let role_b = effective_gap_role(b);
    GapFinding {
        id: String::new(),
        group_id: String::new(),
        gap_kind: gap_kind.to_string(),
        sync_key_a: a.sync_key.clone(),
        sync_key_b: b.sync_key.clone(),
        kind_a: role_a.to_string(),
        kind_b: role_b.to_string(),
        name_a: a.name.clone(),
        name_b: b.name.clone(),
        level,
        gap_mm: round2(dist),
        direction: dlabel.clone(),
        direction_vec: dvec,
        point_mm: [round2(mid.x), round2(mid.y), round2(mid.z)],
        point_a_mm: [round2(pa.x), round2(pa.y), round2(pa.z)],
        point_b_mm: [round2(pb.x), round2(pb.y), round2(pb.z)],
        message: format!(
            "Gap of {:.1} mm ({}) between {} '{}' and {} '{}'.",
            dist, dlabel, role_a, a.sync_key, role_b, b.sync_key
        ),
    }
}

pub fn format_gap_human(report: &GapReport) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    let s = &report.summary;
    if !report.gaps_checked {
        let reason = report
            .gaps_not_checked_reason
            .as_deref()
            .unwrap_or("0 eligible wall/slab/column/opening pairs recognized.");
        let _ = writeln!(
            out,
            "Gaps: not checked ({}) (bodies={}, checked_pairs={}, {:.1} ms)",
            reason, s.bodies_checked, report.gaps_checked_pairs, s.elapsed_ms
        );
        for w in report.geometry_warnings.iter().take(10) {
            let _ = writeln!(out, "  [WARN] {}", w);
        }
        return out;
    }

    let _ = writeln!(
        out,
        "Gap search: {} gap(s) in {} group(s) (bodies={}, checked_pairs={}, range=({:.1}, {:.1}) mm, suppressed_filled={}, {:.1} ms)",
        s.total_gaps,
        s.groups,
        s.bodies_checked,
        report.gaps_checked_pairs,
        s.min_gap_mm,
        s.max_gap_mm,
        s.suppressed_filled,
        s.elapsed_ms
    );
    if report.groups.is_empty() {
        let _ = writeln!(out, "  No unintended gaps found.");
        for w in report.geometry_warnings.iter().take(10) {
            let _ = writeln!(out, "  [WARN] {}", w);
        }
        return out;
    }
    for grp in &report.groups {
        let range = if (grp.gap_mm_max - grp.gap_mm_min).abs() < 0.05 {
            format!("{:.1} mm", grp.gap_mm_avg)
        } else {
            format!("{:.1}..{:.1} mm", grp.gap_mm_min, grp.gap_mm_max)
        };
        let lvl = if grp.level.is_empty() {
            "-".to_string()
        } else {
            grp.level.clone()
        };
        let _ = writeln!(
            out,
            "  {} [{}] x{} | {} | {} | dir={} | level={} | e.g. {} <-> {}",
            grp.group_id,
            grp.gap_kind,
            grp.count,
            grp.pair_kinds,
            range,
            grp.direction,
            lvl,
            grp.sample_pair[0],
            grp.sample_pair[1]
        );
    }
    for w in report.geometry_warnings.iter().take(10) {
        let _ = writeln!(out, "  [WARN] {}", w);
    }
    out
}

pub fn print_gap_human(report: &GapReport) {
    print!("{}", format_gap_human(report));
}

#[allow(dead_code)]
fn _assert_set_filter_used(_: &SetFilter) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::bodies_from_ir;
    use serde_json::json;

    #[test]
    fn arc144_wall_150mm_below_slab_found_and_contact_not_found() {
        let doc = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "kind": "level", "sync_key": "lvl/1", "name": "Level 1", "elevation": 0.0 },
                { "kind": "level", "sync_key": "lvl/2", "name": "Level 2", "elevation": 3000.0 },
                // Floor slab at Level 2, thickness 200 -> Z in [2800, 3000]
                {
                    "kind": "floor", "sync_key": "slab/L2", "level": "Level 2", "thickness_mm": 200.0,
                    "boundary": [
                        { "type": "line", "start": [-500.0, -500.0, 3000.0], "end": [6500.0, -500.0, 3000.0] },
                        { "type": "line", "start": [6500.0, -500.0, 3000.0], "end": [6500.0, 4500.0, 3000.0] },
                        { "type": "line", "start": [6500.0, 4500.0, 3000.0], "end": [-500.0, 4500.0, 3000.0] },
                        { "type": "line", "start": [-500.0, 4500.0, 3000.0], "end": [-500.0, -500.0, 3000.0] }
                    ]
                },
                // Wall ending 150 mm below slab underside (height 2650 -> Z in [0, 2650], gap = 150 mm)
                {
                    "kind": "wall", "sync_key": "wall/short", "level": "Level 1",
                    "thickness_mm": 200.0, "height": 2650.0,
                    "curve": { "type": "line", "start": [0.0, 500.0, 0.0], "end": [3000.0, 500.0, 0.0] }
                },
                // Wall touching slab underside cleanly (height 2800 -> Z in [0, 2800], gap = 0 mm)
                {
                    "kind": "wall", "sync_key": "wall/touch", "level": "Level 1",
                    "thickness_mm": 200.0, "height": 2800.0,
                    "curve": { "type": "line", "start": [0.0, 3000.0, 0.0], "end": [3000.0, 3000.0, 0.0] }
                },
                // Column ending 120 mm below slab underside (height 2680 -> gap = 120 mm)
                {
                    "kind": "column", "sync_key": "col/short", "level": "Level 1",
                    "base_point": [5000.0, 2000.0, 0.0], "height": 2680.0,
                    "width_mm": 400.0, "depth_mm": 400.0
                }
            ]
        });

        let bodies = bodies_from_ir(&doc, "test");
        let report = run_gap_detection(
            &bodies,
            &ClashMatrixConfig::default(),
            &GapSearchOptions::default(),
        );
        assert_eq!(report.gaps.len(), 2, "expected wall/short and col/short gaps: {:?}", report.gaps);

        let w_gap = report.gaps.iter().find(|g| g.sync_key_a == "wall/short").unwrap();
        assert_eq!(w_gap.sync_key_b, "slab/L2");
        assert_eq!(w_gap.gap_kind, "top_to_slab");
        assert_eq!(w_gap.direction, "+Z");
        assert!((w_gap.gap_mm - 150.0).abs() < 0.5, "gap_mm={}", w_gap.gap_mm);

        let c_gap = report.gaps.iter().find(|g| g.sync_key_a == "col/short").unwrap();
        assert_eq!(c_gap.sync_key_b, "slab/L2");
        assert!((c_gap.gap_mm - 120.0).abs() < 0.5, "gap_mm={}", c_gap.gap_mm);

        // Touching wall must NOT be reported
        assert!(!report.gaps.iter().any(|g| g.sync_key_a == "wall/touch"));
    }

    #[test]
    fn arc144_corridor_wider_than_threshold_and_filled_gap_are_not_reported() {
        let doc = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "kind": "level", "sync_key": "lvl/1", "name": "Level 1", "elevation": 0.0 },
                // 1. Corridor: two parallel walls 1200 mm apart (> 400 mm max_gap_mm)
                {
                    "kind": "wall", "sync_key": "corr/left", "level": "Level 1",
                    "thickness_mm": 200.0, "height": 3000.0,
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [4000.0, 0.0, 0.0] }
                },
                {
                    "kind": "wall", "sync_key": "corr/right", "level": "Level 1",
                    "thickness_mm": 200.0, "height": 3000.0,
                    "curve": { "type": "line", "start": [0.0, 1400.0, 0.0], "end": [4000.0, 1400.0, 0.0] }
                },
                // 2. Sandwich wall: backing wall (y in [5000..5200]) + insulation (y in [5200..5300]) + cladding (y in [5300..5350])
                //    Space between backing wall and cladding is 100 mm, completely filled by insulation!
                {
                    "kind": "wall", "sync_key": "facade/backing", "level": "Level 1",
                    "thickness_mm": 200.0, "height": 3000.0,
                    "curve": { "type": "line", "start": [0.0, 5100.0, 0.0], "end": [4000.0, 5100.0, 0.0] }
                },
                {
                    "kind": "wall", "sync_key": "facade/insulation", "level": "Level 1",
                    "thickness_mm": 100.0, "height": 3000.0,
                    "curve": { "type": "line", "start": [0.0, 5250.0, 0.0], "end": [4000.0, 5250.0, 0.0] }
                },
                {
                    "kind": "wall", "sync_key": "facade/cladding", "level": "Level 1",
                    "thickness_mm": 50.0, "height": 3000.0,
                    "curve": { "type": "line", "start": [0.0, 5325.0, 0.0], "end": [4000.0, 5325.0, 0.0] }
                }
            ]
        });

        let bodies = bodies_from_ir(&doc, "test");
        let report = run_gap_detection(
            &bodies,
            &ClashMatrixConfig::default(),
            &GapSearchOptions::default(),
        );
        assert!(
            report.gaps.is_empty(),
            "neither 1200mm corridor nor insulation-filled 100mm cavity should be reported: {:?}",
            report.gaps
        );
        assert!(
            report.summary.suppressed_filled >= 1,
            "expected backing<->cladding pair to be suppressed as filled"
        );
    }

    #[test]
    fn arc144_wall_to_column_frame_to_opening_ignore_pairs_and_joined_walls() {
        let doc = json!({
            "schema_version": "0.3",
            "units": "mm",
            "family_definitions": [{
                "key": "f/win",
                "name": "WinFrame",
                "category": "OST_Windows",
                "hosting": "wall_opening",
                "parameters": [
                    { "name": "Width", "default": { "value": 900.0, "unit": "mm" } },
                    { "name": "Height", "default": { "value": 1200.0, "unit": "mm" } }
                ],
                "parametric": {
                    "forms": [{
                        "id": "fr", "kind": "box_extrusion",
                        "x0": "-Width / 2", "x1": "Width / 2",
                        "y0": "-50", "y1": "50",
                        "z0": "0", "z1": "Height"
                    }]
                }
            }],
            "elements": [
                { "kind": "level", "sync_key": "lvl/1", "name": "Level 1", "elevation": 0.0 },
                // Wall with a plain opening 1000x1300 (u=[1500..2500], z=[900..2200])
                {
                    "kind": "wall", "sync_key": "wall/host", "level": "Level 1",
                    "thickness_mm": 200.0, "height": 3000.0, "join_ends": true,
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [4000.0, 0.0, 0.0] }
                },
                // Joined perpendicular wall at (4000, 0) -> must NOT be reported as a gap
                {
                    "kind": "wall", "sync_key": "wall/corner", "level": "Level 1",
                    "thickness_mm": 200.0, "height": 3000.0, "join_ends": true,
                    "curve": { "type": "line", "start": [4000.0, 0.0, 0.0], "end": [4000.0, 3000.0, 0.0] }
                },
                {
                    "kind": "opening", "sync_key": "op/host", "host_sync_key": "wall/host",
                    "boundary": [
                        { "type": "line", "start": [1500.0, 0.0, 900.0], "end": [2500.0, 0.0, 900.0] },
                        { "type": "line", "start": [2500.0, 0.0, 900.0], "end": [2500.0, 0.0, 2200.0] },
                        { "type": "line", "start": [2500.0, 0.0, 2200.0], "end": [1500.0, 0.0, 2200.0] },
                        { "type": "line", "start": [1500.0, 0.0, 2200.0], "end": [1500.0, 0.0, 900.0] }
                    ]
                },
                // Window frame 900x1200 centered inside 1000x1300 opening -> 50 mm gap all around!
                {
                    "kind": "family_instance", "sync_key": "win/undersized",
                    "family_ref": "f/win", "level": "Level 1",
                    "location": [2000.0, 0.0, 950.0]
                },
                // Column 80 mm away from wall/host end (x = -280..-80, wall starts at x = 0 -> 80 mm gap)
                {
                    "kind": "column", "sync_key": "col/near", "level": "Level 1",
                    "base_point": [-280.0, 0.0, 0.0], "height": 3000.0,
                    "width_mm": 400.0, "depth_mm": 400.0
                }
            ]
        });

        let bodies = bodies_from_ir(&doc, "test");
        let report = run_gap_detection(
            &bodies,
            &ClashMatrixConfig::default(),
            &GapSearchOptions::default(),
        );
        assert!(
            report.gaps.iter().any(|g| g.gap_kind == "wall_to_column"
                && g.sync_key_a == "wall/host"
                && g.sync_key_b == "col/near"
                && (g.gap_mm - 80.0).abs() < 0.5),
            "expected 80mm wall_to_column gap: {:?}",
            report.gaps
        );
        assert!(
            report.gaps.iter().any(|g| g.gap_kind == "frame_to_opening"
                && g.sync_key_a == "win/undersized"
                && g.sync_key_b == "wall/host"
                && (g.gap_mm - 50.0).abs() < 0.5),
            "expected 50mm frame_to_opening gap: {:?}",
            report.gaps
        );
        // Joined walls must NOT be reported as gaps
        assert!(
            !report
                .gaps
                .iter()
                .any(|g| (g.sync_key_a == "wall/host" && g.sync_key_b == "wall/corner")
                    || (g.sync_key_a == "wall/corner" && g.sync_key_b == "wall/host")),
            "joined walls must not be reported as gaps"
        );

        // Excluding pairs suppresses intended gaps
        let opts_ign = GapSearchOptions {
            ignore_pairs: vec![("wall/host".into(), "col/near".into())],
            ..Default::default()
        };
        let report_ign = run_gap_detection(&bodies, &ClashMatrixConfig::default(), &opts_ign);
        assert!(!report_ign.gaps.iter().any(|g| g.sync_key_b == "col/near"));
    }

    fn box_mesh_json(mn: [f64; 3], mx: [f64; 3]) -> serde_json::Value {
        let [x0, y0, z0] = mn;
        let [x1, y1, z1] = mx;
        json!({
            "vertices": [
                [x0, y0, z0], [x1, y0, z0], [x1, y1, z0], [x0, y1, z0],
                [x0, y0, z1], [x1, y0, z1], [x1, y1, z1], [x0, y1, z1]
            ],
            "faces": [
                [0, 3, 2], [0, 2, 1],
                [4, 5, 6], [4, 6, 7],
                [0, 1, 5], [0, 5, 4],
                [1, 2, 6], [1, 6, 5],
                [2, 3, 7], [2, 7, 6],
                [3, 0, 4], [3, 4, 7]
            ]
        })
    }

    #[test]
    fn arc190_ifc_roles_and_ifc_vs_ir_gap_parity() {
        // Native IR model: slab at Z=[2800..3000], wall ending 150 mm below at Z=[0..2650]
        let ir_doc = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "kind": "level", "sync_key": "lvl/1", "name": "Level 1", "elevation": 0.0 },
                { "kind": "level", "sync_key": "lvl/2", "name": "Level 2", "elevation": 3000.0 },
                {
                    "kind": "floor", "sync_key": "slab/L2", "level": "Level 2", "thickness_mm": 200.0,
                    "boundary": [
                        { "type": "line", "start": [0.0, -500.0, 3000.0], "end": [4000.0, -500.0, 3000.0] },
                        { "type": "line", "start": [4000.0, -500.0, 3000.0], "end": [4000.0, 500.0, 3000.0] },
                        { "type": "line", "start": [4000.0, 500.0, 3000.0], "end": [0.0, 500.0, 3000.0] },
                        { "type": "line", "start": [0.0, 500.0, 3000.0], "end": [0.0, -500.0, 3000.0] }
                    ]
                },
                {
                    "kind": "wall", "sync_key": "wall/short", "level": "Level 1",
                    "thickness_mm": 200.0, "height": 2650.0,
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [4000.0, 0.0, 0.0] }
                }
            ]
        });

        // Equivalent IFC-imported IR document: direct_shape bodies with OST_* categories & IFC sync_keys
        let ifc_ir_doc = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [
                {
                    "kind": "direct_shape",
                    "sync_key": "ifc:IfcSlab/slab01",
                    "name": "Slab-L2",
                    "category": "OST_Floors",
                    "level": "Level 2",
                    "extensions": { "ifc_class": "IfcSlab", "ifc": { "class": "IfcSlab" } },
                    "mesh": box_mesh_json([0.0, -500.0, 2800.0], [4000.0, 500.0, 3000.0])
                },
                {
                    "kind": "direct_shape",
                    "sync_key": "ifc:IfcWallStandardCase/wall01",
                    "name": "Wall-Short",
                    "category": "OST_Walls",
                    "level": "Level 1",
                    "extensions": { "ifc_class": "IfcWallStandardCase", "ifc": { "class": "IfcWallStandardCase" } },
                    "mesh": box_mesh_json([0.0, -100.0, 0.0], [4000.0, 100.0, 2650.0])
                }
            ]
        });

        let ir_bodies = bodies_from_ir(&ir_doc, "ir");
        let ifc_bodies = bodies_from_ir(&ifc_ir_doc, "ifc");

        let ir_rep = run_gap_detection(
            &ir_bodies,
            &ClashMatrixConfig::default(),
            &GapSearchOptions::default(),
        );
        let ifc_rep = run_gap_detection(
            &ifc_bodies,
            &ClashMatrixConfig::default(),
            &GapSearchOptions::default(),
        );

        assert!(ir_rep.gaps_checked);
        assert_eq!(ir_rep.gaps_status, "checked");
        assert!(ifc_rep.gaps_checked);
        assert_eq!(ifc_rep.gaps_status, "checked");
        assert!(ifc_rep.gaps_checked_pairs >= 1);
        assert_eq!(ir_rep.gaps.len(), 1);
        assert_eq!(ifc_rep.gaps.len(), 1);
        assert_eq!(ifc_rep.gaps[0].gap_kind, ir_rep.gaps[0].gap_kind);
        assert_eq!(ifc_rep.gaps[0].kind_a, "wall");
        assert_eq!(ifc_rep.gaps[0].kind_b, "floor");
        assert!((ifc_rep.gaps[0].gap_mm - ir_rep.gaps[0].gap_mm).abs() < 0.5);
    }

    #[test]
    fn arc190_proxy_only_ifc_reports_not_checked_in_json_and_human() {
        let proxy_doc = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [
                {
                    "kind": "direct_shape",
                    "sync_key": "ifc:IfcBuildingElementProxy/p1",
                    "name": "Proxy-A",
                    "category": "OST_GenericModel",
                    "level": "Level 1",
                    "mesh": box_mesh_json([0.0, 0.0, 0.0], [1000.0, 1000.0, 1000.0])
                },
                {
                    "kind": "direct_shape",
                    "sync_key": "ifc:IfcBuildingElementProxy/p2",
                    "name": "Proxy-B",
                    "category": "OST_GenericModel",
                    "level": "Level 1",
                    "mesh": box_mesh_json([0.0, 0.0, 1100.0], [1000.0, 1000.0, 2100.0])
                }
            ]
        });

        let bodies = bodies_from_ir(&proxy_doc, "ifc");
        assert_eq!(bodies.len(), 2);
        assert_eq!(effective_gap_role(&bodies[0]), "direct_shape");

        let report = run_gap_detection(
            &bodies,
            &ClashMatrixConfig::default(),
            &GapSearchOptions::default(),
        );
        assert!(!report.gaps_checked);
        assert!(!report.ok);
        assert_eq!(report.gaps_status, "not_checked");
        assert_eq!(report.gaps_checked_pairs, 0);
        assert_eq!(report.summary.gaps_checked_pairs, 0);
        assert!(report.gaps_not_checked_reason.is_some());

        let json_val = serde_json::to_value(&report).unwrap();
        assert_eq!(json_val["gaps_checked"], json!(false));
        assert_eq!(json_val["gaps_status"], json!("not_checked"));
        assert_eq!(json_val["gaps_checked_pairs"], json!(0));
        assert!(json_val["gaps_not_checked_reason"].is_string());

        let human = format_gap_human(&report);
        assert!(
            human.to_ascii_lowercase().contains("not checked"),
            "human output must mention 'not checked', got: {}",
            human
        );
        assert!(
            !human.contains("No unintended gaps found"),
            "human output must not claim 0 gaps found when not checked: {}",
            human
        );
    }

    #[test]
    fn arc190_effective_gap_role_uses_extensions_ifc_class_and_ignores_proxy_free_text_name() {
        // 1. Custom non-`ifc:*` sync_keys with normal names resolved via extensions.ifc_class / extensions.ifc.class:
        //    - IfcWall with OST_GenericModel -> "wall"
        //    - IfcSlab with OST_GenericModel -> "floor"
        //    - IfcCurtainWall with OST_Walls -> "curtain_wall"
        //    - IfcPlate with OST_StructuralFraming -> "curtain_panel"
        let doc = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [
                {
                    "kind": "direct_shape",
                    "sync_key": "custom/slab_top",
                    "name": "Deck-01",
                    "category": "OST_GenericModel",
                    "level": "Level 2",
                    "extensions": { "ifc": { "class": "IfcSlab" } },
                    "mesh": box_mesh_json([0.0, -500.0, 2800.0], [4000.0, 500.0, 3000.0])
                },
                {
                    "kind": "direct_shape",
                    "sync_key": "custom/wall_generic",
                    "name": "Partition-01",
                    "category": "OST_GenericModel",
                    "level": "Level 1",
                    "extensions": { "ifc_class": "IfcWall" },
                    "mesh": box_mesh_json([0.0, -100.0, 0.0], [4000.0, 100.0, 2650.0])
                },
                {
                    "kind": "direct_shape",
                    "sync_key": "custom/cw_01",
                    "name": "Glazing-01",
                    "category": "OST_Walls",
                    "level": "Level 1",
                    "extensions": { "ifc_class": "IfcCurtainWall" },
                    "mesh": box_mesh_json([6000.0, -50.0, 0.0], [8000.0, 50.0, 2650.0])
                },
                {
                    "kind": "direct_shape",
                    "sync_key": "custom/plate_01",
                    "name": "Panel-01",
                    "category": "OST_StructuralFraming",
                    "level": "Level 1",
                    "extensions": { "ifc_class": "IfcPlate" },
                    "mesh": box_mesh_json([9000.0, -25.0, 0.0], [10000.0, 25.0, 2650.0])
                }
            ]
        });

        let bodies = bodies_from_ir(&doc, "test");
        let role_of = |sk: &str| {
            bodies
                .iter()
                .find(|b| b.sync_key == sk)
                .map(effective_gap_role)
                .unwrap()
        };
        assert_eq!(role_of("custom/slab_top"), "floor");
        assert_eq!(role_of("custom/wall_generic"), "wall");
        assert_eq!(role_of("custom/cw_01"), "curtain_wall");
        assert_eq!(role_of("custom/plate_01"), "curtain_panel");

        let rep = run_gap_detection(
            &bodies,
            &ClashMatrixConfig::default(),
            &GapSearchOptions::default(),
        );
        assert!(rep.gaps_checked);
        assert_eq!(rep.gaps_status, "checked");
        assert_eq!(rep.gaps.len(), 1);
        assert_eq!(rep.gaps[0].gap_kind, "top_to_slab");
        assert!((rep.gaps[0].gap_mm - 150.0).abs() < 0.5);

        // 2. IfcBuildingElementProxy with misleading free-text name ("Mockup IfcWall", "Mockup IfcSlab")
        //    must remain unrecognized -> not_checked!
        let proxy_doc = json!({
            "schema_version": "0.1",
            "units": "mm",
            "elements": [
                {
                    "kind": "direct_shape",
                    "sync_key": "custom/proxy_1",
                    "name": "Mockup IfcWall",
                    "category": "OST_GenericModel",
                    "level": "Level 1",
                    "extensions": { "ifc_class": "IfcBuildingElementProxy" },
                    "mesh": box_mesh_json([0.0, -100.0, 0.0], [4000.0, 100.0, 2650.0])
                },
                {
                    "kind": "direct_shape",
                    "sync_key": "custom/proxy_2",
                    "name": "Mockup IfcSlab",
                    "category": "OST_GenericModel",
                    "level": "Level 1",
                    "extensions": { "ifc_class": "IfcBuildingElementProxy" },
                    "mesh": box_mesh_json([0.0, -500.0, 2800.0], [4000.0, 500.0, 3000.0])
                }
            ]
        });

        let proxy_bodies = bodies_from_ir(&proxy_doc, "test");
        assert_eq!(effective_gap_role(&proxy_bodies[0]), "direct_shape");
        assert_eq!(effective_gap_role(&proxy_bodies[1]), "direct_shape");
        let proxy_rep = run_gap_detection(
            &proxy_bodies,
            &ClashMatrixConfig::default(),
            &GapSearchOptions::default(),
        );
        assert!(!proxy_rep.gaps_checked);
        assert_eq!(proxy_rep.gaps_status, "not_checked");
        assert_eq!(proxy_rep.gaps_checked_pairs, 0);
        assert!(!proxy_rep.ok);
    }

    #[test]
    fn arc190_custom_gap_rule_requires_two_distinct_bodies() {
        let doc = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "kind": "level", "sync_key": "lvl/1", "name": "Level 1", "elevation": 0.0 },
                {
                    "kind": "wall", "sync_key": "wall/only_one", "level": "Level 1",
                    "thickness_mm": 200.0, "height": 3000.0,
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [4000.0, 0.0, 0.0] }
                },
                {
                    "kind": "direct_shape", "sync_key": "proxy/1", "name": "Proxy-1",
                    "category": "OST_GenericModel", "level": "Level 1",
                    "extensions": { "ifc_class": "IfcBuildingElementProxy" },
                    "mesh": box_mesh_json([0.0, 150.0, 0.0], [1000.0, 350.0, 1000.0])
                }
            ]
        });
        let bodies = bodies_from_ir(&doc, "test");
        let cfg = ClashMatrixConfig {
            rules: vec![ClashRule {
                name: "wall_vs_wall".into(),
                mode: "gap".into(),
                tolerance_mm: 2.0,
                clearance_mm: 400.0,
                severity: None,
                set_a: SetFilter {
                    kinds: vec!["wall".into()],
                    ..Default::default()
                },
                set_b: SetFilter {
                    kinds: vec!["wall".into()],
                    ..Default::default()
                },
            }],
            ..ClashMatrixConfig::default()
        };

        let rep = run_gap_detection(&bodies, &cfg, &GapSearchOptions::default());
        assert!(!rep.gaps_checked);
        assert_eq!(rep.gaps_status, "not_checked");
        assert_eq!(rep.gaps_checked_pairs, 0);
        assert!(!rep.ok);
    }
}
