//! Deterministic 3D spatial/topology audit (`bimmux audit`) and data-driven Moscow AGR/MSSK
//! readiness filter (`bimmux agr`) over Scene/BIM IR v0.1–v0.3.

pub mod agr;
pub mod audit;

pub use agr::{agr_check, default_agr_rules, load_agr_rules, AgrOptions, AgrReport, AgrRules};
pub use audit::{audit_scene, VALID_PROFILES};
