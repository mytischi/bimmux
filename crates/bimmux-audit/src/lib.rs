//! Deterministic 3D spatial, topology, and 2D drawing layout audit (`bimmux audit`) over Scene/BIM IR v0.1–v0.4.

pub mod audit;
pub mod drawings;

pub use audit::{audit_scene, VALID_PROFILES};
pub use drawings::audit_drawings;
