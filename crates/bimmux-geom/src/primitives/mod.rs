//! Pure-Rust BIM solid/polygon/curve mesh primitives and Revit catalog dimension hints (in mm).
//! Zero parry3d-f64 dependency so immux-geom can compile BPV1 scenes independently of clash.

mod blend;
mod curves;
mod dimensions;
mod polygon;
mod ramps;
mod stairs;
mod wall_profile;
mod wall_sweeps;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod wall_sweeps_tests;

pub type RawMesh = (Vec<[f64; 3]>, Vec<[u32; 3]>);

pub use blend::{build_blend_prism_mesh, SketchCurve2dEval};
pub use curves::{
    arc_wall_prism, arc_wall_subsegment_prism, default_category_for_kind, extract_connected_keys,
    extract_curve_loop_xy, fit_arc_2d, parse_arc_mid, parse_curve_endpoints, parse_inline_mesh,
    parse_obj_file_to_raw_mesh, parse_pt3, resolve_element_mesh, wall_curve_length_mm,
    wall_curve_mesh, ArcParams2d,
};
pub use dimensions::{
    extract_system_type_thicknesses_mm, is_round_column, load_catalog_dimensions, non_neg_f64,
    parse_catalog_dimensions, parse_single_dim_from_name, positive_f64, resolve_beam_dims_mm,
    resolve_column_dims_mm, resolve_column_dims_with_source, resolve_constrained_height_mm,
    resolve_slab_thickness_mm, resolve_slab_thickness_with_source, resolve_wall_thickness_mm,
    resolve_wall_thickness_with_source, CatalogDimHints, DimensionHints, ResolvedSectionDims,
    ResolvedThickness,
};
pub(crate) use polygon::triangulate_polygon_2d_with_holes;
pub use polygon::{
    axis_box, box_prism_along_segment, column_prism, extruded_polygon_prism_with_holes,
    merge_raw_meshes, oriented_prism_along_segment_3d,
};
pub use ramps::build_ramp_mesh;
pub use stairs::{
    build_railing_mesh, build_stair_mesh, extract_stair_or_ramp_flights, HostFlightSegment,
};
pub use wall_profile::{
    extrude_wall_profile_mesh, extract_curve_loop_3d, parse_wall_profile_2d,
    parse_wall_profile_with_openings_2d, WallProfile2d,
};
pub use wall_sweeps::{
    apply_wall_sweeps_to_meshes, parse_wall_sweeps, subtract_aabb_3d, WallSweepKind,
    WallSweepOrientation, WallSweepSide, WallSweepSpec,
};
