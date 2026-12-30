//! Deterministic 3D spatial, topology, elevation, and 2D drawing layout audit (`bimmux audit`) over Scene/BIM IR v0.1–v0.4.

pub mod audit;
pub mod drawings;
pub mod elevation;

pub use audit::{audit_scene, audit_scene_with_config, AuditConfig, VALID_PROFILES};
pub use drawings::audit_drawings;
pub use elevation::{
    analyze_elevations, ElevationAnalysis, ElevationAnomalyItem, GroupedElevationAnomaly,
    DEFAULT_LEVEL_TOLERANCE_MM,
};
