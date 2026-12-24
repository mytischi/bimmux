//! Single source of truth for offline BIM geometry approximations and spatial guardrail thresholds
//! loaded at compile time from `schema/geometry-defaults.json`.

use serde::Deserialize;
use std::sync::OnceLock;

fn default_stair_width_mm() -> f64 {
    1200.0
}
fn default_stair_tread_depth_mm() -> f64 {
    280.0
}
fn default_stair_riser_height_mm() -> f64 {
    165.0
}
fn default_stair_waist_mm() -> f64 {
    150.0
}
fn default_ramp_width_mm() -> f64 {
    1200.0
}
fn default_ramp_thickness_mm() -> f64 {
    150.0
}
fn default_ramp_default_slope() -> f64 {
    0.0833
}
fn default_railing_height_mm() -> f64 {
    1100.0
}
fn default_railing_thickness_mm() -> f64 {
    50.0
}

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
    #[serde(default = "default_stair_width_mm")]
    pub stair_width_mm: f64,
    #[serde(default = "default_stair_tread_depth_mm")]
    pub stair_tread_depth_mm: f64,
    #[serde(default = "default_stair_riser_height_mm")]
    pub stair_riser_height_mm: f64,
    #[serde(default = "default_stair_waist_mm")]
    pub stair_waist_mm: f64,
    #[serde(default = "default_ramp_width_mm")]
    pub ramp_width_mm: f64,
    #[serde(default = "default_ramp_thickness_mm")]
    pub ramp_thickness_mm: f64,
    #[serde(default = "default_ramp_default_slope")]
    pub ramp_default_slope: f64,
    #[serde(default = "default_railing_height_mm")]
    pub railing_height_mm: f64,
    #[serde(default = "default_railing_thickness_mm")]
    pub railing_thickness_mm: f64,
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
