//! Deterministic 3D spatial & topology audit (`bimmux audit`) over Scene/BIM IR v0.1–v0.3.

pub mod audit;

pub use audit::{audit_scene, VALID_PROFILES};
