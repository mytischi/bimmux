//! Pure-Rust BIM geometry primitives, Scene/BIM IR v0.3 parametric solid/void/nested compiler,
//! deterministic zero-copy `BPV1` binary scene packer, and `ViewerScenePayload` compiler
//! (zero `parry3d-f64` or `clap` dependency).

pub mod bpv1;
pub mod csg;
pub mod curtain;
pub mod prebuilt;
pub mod primitives;
pub mod property_line;
pub mod railings;
pub mod roof;
pub mod roof_extrusion;
pub mod room_separator;
pub mod scene;
pub mod section;
pub mod toposolid;
pub mod v03;
pub mod wall_joins;

pub use bpv1::{
    pack_ir_to_bpv1, pack_ir_to_bpv1_with_prebuilt, PackOptions, PackStats, BPV1_HEADER_BYTES,
    BPV1_MAGIC, BPV1_MESH_DESC_BYTES, BPV1_VERSION,
};
pub use csg::{mesh_is_closed, mesh_signed_volume, subtract_mesh, subtract_meshes};
pub use curtain::{
    curtain_expected_part_counts, curtain_merged_components, curtain_parts,
    curtain_removed_grid_segments, CurtainCatalog, CurtainPartCounts,
};
pub use prebuilt::{
    merge_parts_to_raw_mesh, parse_inline_mesh_parts, summarize_parts_mm, PrebuiltElementGeom,
    PrebuiltMeshMap, PrebuiltMeshPart, PrebuiltMeshSummary,
};
pub use primitives::{
    arc_wall_prism, arc_wall_subsegment_prism, axis_box, box_prism_along_segment,
    build_blend_prism_mesh, build_railing_mesh, build_ramp_mesh, build_stair_mesh, column_prism,
    default_category_for_kind, extract_connected_keys, extract_curve_loop_3d,
    extract_curve_loop_xy, extract_stair_or_ramp_flights, extract_system_type_thicknesses_mm,
    extrude_wall_profile_mesh, extruded_polygon_prism_with_holes, fit_arc_2d, is_round_column,
    load_catalog_dimensions, merge_raw_meshes, non_neg_f64, oriented_prism_along_segment_3d,
    parse_arc_mid, parse_catalog_dimensions, parse_curve_endpoints, parse_inline_mesh,
    parse_obj_file_to_raw_mesh, parse_pt3, parse_wall_profile_2d,
    parse_wall_profile_with_openings_2d, parse_wall_sweeps, positive_f64,
    resolve_beam_dims_mm, resolve_column_dims_mm, resolve_column_dims_with_source,
    resolve_constrained_height_mm, resolve_element_mesh, resolve_slab_thickness_mm,
    resolve_slab_thickness_with_source, resolve_wall_thickness_mm,
    resolve_wall_thickness_with_source, wall_curve_length_mm, wall_curve_mesh, ArcParams2d,
    CatalogDimHints, DimensionHints, HostFlightSegment, RawMesh, ResolvedSectionDims,
    ResolvedThickness, SketchCurve2dEval, WallProfile2d, WallSweepKind, WallSweepOrientation,
    WallSweepSide, WallSweepSpec,
};
pub use railings::{
    build_railing_mesh_v03, build_typed_railing_mesh, follow_stair_ground, offset_polyline_2d_z,
    resolve_railing_spec, HostStairGround, PanelSpec, PartShape, Placing, PostKind, PostSpec,
    RailSpec, RailingCatalog, RailingPartEdit, RailingPartKind, RailingTransition,
    RailingTypeSpec, StairPadGround, StairRunGround, DEFAULT_RAILING_EDGE_INSET_MM,
    DEFAULT_TOP_RAIL_NAME,
};
pub use scene::{
    compare_ir_scenes, ir_to_viewer_scene, ir_to_viewer_scene_with_prebuilt, SceneOptions,
    VIEWER_SCHEMA_VERSION,
};
pub use property_line::{
    build_property_line_mesh, drape_property_lines, drop_collinear_xy, parse_property_line_ring,
    property_line_height_mm, PROPERTY_LINE_DEFAULT_HEIGHT_MM,
};
pub use roof::{
    build_pitched_roof_mesh, build_roof_mesh_from_ir, extract_roof_boundary_and_slopes,
    roof_has_positive_slope, summarize_roof_geom, RoofEdgeSlope, RoofGeomSummary,
};
pub use roof_extrusion::{
    build_extrusion_roof_mesh_from_ir, roof_has_extrusion, summarize_extrusion_roof_geom,
};
pub use room_separator::{
    build_room_separator_mesh, room_separator_centerline_segments_mm, room_separator_height_mm,
    ROOM_SEPARATOR_DEFAULT_HEIGHT_MM, ROOM_SEPARATOR_THICKNESS_MM,
};
pub use section::{
    clip_and_cap_mesh, section_cap_rgba, ClippedMeshResult, SectionAxis, SectionCutPlane,
};
pub use toposolid::{
    build_toposolid_mesh, extruded_toposolid_prism_with_holes, parse_toposolid_points,
    parse_toposolid_split_lines, sample_toposolid_surface_z,
};
pub use v03::{
    build_family_instance_v03_parts, build_family_instance_v03_solid_mesh,
    build_wall_with_openings_meshes, classify_family_tier, compile_family_instance_v03_details,
    FamilyLocalMeshCache, HostWallInfo, IrV03Context, V03FamilyDetails, WallOpeningBox,
};
pub use wall_joins::{
    build_joined_wall_meshes, build_plain_wall_meshes, wall_joined_peers,
    wall_joined_peers_indexed, WallJoinIndex,
};
