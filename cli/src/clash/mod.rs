//! Multithreaded 3D BIM clash detection engine powered by `parry3d-f64` + `rstar` + `rayon`.
//!
//! Supports:
//! - Offline Scene/BIM IR v0.1 & v0.2 files (architectural, structural, and native MEP primitives)
//! - Single-model, `--set-a` vs `--set-b`, incremental `--base`, and `--filter` UNIX pipeline mode
//! - Live Revit host + linked models (`RevitLinkInstance`) via read-only `pull_clash_geometry` cache
//! - Hard clashes (triangle-triangle pierce + full-volume 3-ray containment), Clearance (soft) clashes, and Duplicates
//! - YAML clash matrix rules, automatic `JoinGeometry` / `HostId` / construction & MEP joint exclusions, and 3D spatial clustering

pub mod engine;
pub mod geometry;
pub mod joints;
pub mod report;
pub mod types;

#[cfg(test)]
mod tests;

use serde::Deserialize;
use std::sync::OnceLock;

/// Single source of truth for offline BIM geometry approximations and spatial guardrail thresholds
/// loaded from `schema/geometry-defaults.json`.
#[derive(Debug, Clone, Deserialize)]
pub struct GeometryDefaults {
    pub wall_thickness_mm: f64,
    pub wall_default_height_mm: f64,
    pub floor_thickness_mm: f64,
    pub roof_thickness_mm: f64,
    pub ceiling_thickness_mm: f64,
    pub column_width_mm: f64,
    pub column_depth_mm: f64,
    pub column_default_height_mm: f64,
    pub beam_width_mm: f64,
    pub beam_height_mm: f64,
    pub pipe_diameter_mm: f64,
    pub duct_width_mm: f64,
    pub duct_height_mm: f64,
    pub duct_diameter_mm: f64,
    pub cable_tray_width_mm: f64,
    pub cable_tray_height_mm: f64,
    pub conduit_diameter_mm: f64,
    pub mep_equipment_size_mm: [f64; 3],
    pub short_segment_min_mm: f64,
    #[allow(dead_code)]
    pub loop_closure_max_gap_mm: f64,
    #[allow(dead_code)]
    pub large_coord_max_m: f64,
    pub hard_clash_error_penetration_mm: f64,
    pub flush_z_tolerance_mm: f64,
    pub mep_node_connect_tolerance_mm: f64,
}

const GEOMETRY_DEFAULTS_JSON: &str = include_str!("../../../schema/geometry-defaults.json");
static GEOMETRY_DEFAULTS: OnceLock<GeometryDefaults> = OnceLock::new();

/// Return the embedded `schema/geometry-defaults.json` configuration parsed once per process.
pub fn geometry_defaults() -> &'static GeometryDefaults {
    GEOMETRY_DEFAULTS.get_or_init(|| {
        serde_json::from_str(GEOMETRY_DEFAULTS_JSON)
            .expect("embedded schema/geometry-defaults.json must be valid JSON")
    })
}

pub use engine::{run_clash_detection, run_incremental_clash};
#[cfg(test)]
pub use geometry::bodies_from_ir;
pub use geometry::{
    bodies_from_ir_with_hints, bodies_from_revit_cache, load_catalog_dimensions,
};
pub use report::{
    annotate_ir_with_clashes, annotate_ir_with_incremental_clashes, incremental_to_clash_report,
    print_clash_human, print_incremental_clash_human, write_side_artifacts,
};
pub use types::{
    load_matrix_file, ClashBody, ClashFinding, ClashMatrixConfig, ClashReport, ClashRule,
    SetFilter,
};
