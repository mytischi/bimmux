//! Single source of truth for offline BIM geometry approximations and spatial guardrail thresholds
//! loaded at compile time from `schema/geometry-defaults.json`.

use serde::Deserialize;
use std::sync::OnceLock;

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
    pub loop_closure_max_gap_mm: f64,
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
