//! Multithreaded 3D BIM clash detection engine powered by `parry3d-f64` + `rstar` + `rayon`.

pub mod engine;
pub mod export;
pub mod gaps;
pub mod geometry;
pub mod joints;
pub mod report;
pub mod types;

#[cfg(test)]
mod tests;

pub use bimmux_geom::primitives::{load_catalog_dimensions, CatalogDimHints, DimensionHints};
pub use bimmux_ir::defaults::{geometry_defaults, GeometryDefaults};
pub use engine::{run_clash_detection, run_incremental_clash};
pub use export::{write_bcf_zip, write_csv_report, write_html_report};
pub use gaps::{
    load_ignore_gap_pairs, print_gap_human, run_gap_detection, GapFinding, GapGroup, GapReport,
    GapSearchOptions, GapSummary, DEFAULT_MAX_GAP_MM, DEFAULT_MIN_GAP_MM,
};
pub use geometry::{
    bodies_from_ir, bodies_from_ir_with_diagnostics, bodies_from_ir_with_hints,
    bodies_from_ir_with_prebuilt, bodies_from_revit_cache, transform_clash_bodies,
    BodiesBuildResult,
};
pub use report::{
    annotate_ir_with_clashes, annotate_ir_with_incremental_clashes, incremental_to_clash_report,
    print_clash_human, print_incremental_clash_human, write_side_artifacts,
};
pub use types::{
    load_matrix_file, ClashBody, ClashCluster, ClashElementRef, ClashFinding, ClashMatrixConfig,
    ClashReport, ClashRule, ClashSummary, IncrementalClashReport, SetFilter,
};
