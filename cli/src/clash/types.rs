//! Core data types, clash matrix configuration, and catalog dimension hints.

use crate::errors::CliError;
use parry3d_f64::shape::TriMesh;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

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
    pub host_sync_key: Option<String>,
    pub joined_ids: HashSet<String>,
    pub connected_keys: Vec<String>,
    pub mesh: TriMesh,
    pub aabb_min: [f64; 3],
    pub aabb_max: [f64; 3],
    pub centroid: [f64; 3],
    pub axis_endpoints: Option<([f64; 3], [f64; 3])>,
    pub thickness_mm: f64,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub severity: Option<String>,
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
    #[serde(default = "default_true")]
    pub ignore_construction_joints: bool,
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
            ignore_construction_joints: true,
            rules: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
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
    pub(crate) fn from_body(b: &ClashBody) -> Self {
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

#[derive(Debug, Clone, Serialize, Deserialize)]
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
    pub excluded_joints: usize,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IncrementalClashReport {
    pub ok: bool,
    pub status: String, // "ok" | "warn" | "error"
    pub checked_new: usize,
    pub base_bodies: usize,
    pub errors: Vec<ClashFinding>,
    pub warnings: Vec<ClashFinding>,
    pub excluded_joints: usize,
    pub elapsed_ms: f64,
}

/// Real-world element thicknesses & cross-section sizes in millimeters keyed by lowercase
/// `type_name` (and optionally `"family:type"`).
#[derive(Debug, Clone, Default)]
pub struct DimensionHints {
    pub wall_thickness_mm: HashMap<String, f64>,
    pub slab_thickness_mm: HashMap<String, f64>,
    pub section_dims_mm: HashMap<String, (f64, f64)>,
}

/// Backwards-compatible alias for catalog dimension hints.
#[allow(dead_code)]
pub type CatalogDimHints = DimensionHints;

impl DimensionHints {
    pub(crate) fn lookup_wall_thickness(&self, family: &str, type_name: &str) -> Option<f64> {
        let t = type_name.trim().to_lowercase();
        if t.is_empty() {
            return None;
        }
        let f = family.trim().to_lowercase();
        if !f.is_empty() {
            let key = format!("{}:{}", f, t);
            if let Some(&v) = self.wall_thickness_mm.get(&key) {
                return Some(v);
            }
        }
        self.wall_thickness_mm.get(&t).copied()
    }

    pub(crate) fn lookup_slab_thickness(&self, family: &str, type_name: &str) -> Option<f64> {
        let t = type_name.trim().to_lowercase();
        if t.is_empty() {
            return None;
        }
        let f = family.trim().to_lowercase();
        if !f.is_empty() {
            let key = format!("{}:{}", f, t);
            if let Some(&v) = self.slab_thickness_mm.get(&key) {
                return Some(v);
            }
        }
        self.slab_thickness_mm.get(&t).copied()
    }

    pub(crate) fn lookup_section_dims(&self, family: &str, type_name: &str) -> Option<(f64, f64)> {
        let t = type_name.trim().to_lowercase();
        if t.is_empty() {
            return None;
        }
        let f = family.trim().to_lowercase();
        if !f.is_empty() {
            let key = format!("{}:{}", f, t);
            if let Some(&v) = self.section_dims_mm.get(&key) {
                return Some(v);
            }
        }
        self.section_dims_mm.get(&t).copied()
    }
}

pub(crate) fn round2(v: f64) -> f64 {
    let r = (v * 100.0).round() / 100.0;
    if r == 0.0 {
        0.0
    } else {
        r
    }
}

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
