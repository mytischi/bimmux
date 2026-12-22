//! Unit tests for the clash detection engine, geometry builders, MEP primitives/joints,
//! and `--filter` IR annotation injector.

use super::geometry::{
    bodies_from_ir, bodies_from_ir_with_diagnostics, bodies_from_ir_with_hints, build_trimesh,
};
use super::joints::is_construction_joint;
use super::report::{annotate_ir_with_clashes, annotate_ir_with_incremental_clashes};
use super::types::{
    ClashBody, ClashMatrixConfig, ClashRule, IncrementalClashReport, SetFilter,
};
use super::{geometry_defaults, run_clash_detection, run_incremental_clash};
use bimmux_geom::primitives::{axis_box, parse_catalog_dimensions, parse_single_dim_from_name};
use serde_json::json;

#[test]
fn geometry_defaults_loaded_from_single_source_of_truth() {
    let defs = geometry_defaults();
    assert_eq!(defs.wall_thickness_mm, 200.0);
    assert_eq!(defs.floor_thickness_mm, 200.0);
    assert_eq!(defs.beam_width_mm, 300.0);
    assert_eq!(defs.beam_height_mm, 450.0);
    assert_eq!(defs.pipe_diameter_mm, 100.0);
    assert_eq!(defs.duct_width_mm, 400.0);
    assert_eq!(defs.duct_height_mm, 250.0);
    assert_eq!(defs.duct_diameter_mm, 315.0);
    assert_eq!(defs.cable_tray_width_mm, 300.0);
    assert_eq!(defs.cable_tray_height_mm, 100.0);
    assert_eq!(defs.conduit_diameter_mm, 32.0);
    assert_eq!(defs.mep_equipment_size_mm, [800.0, 600.0, 800.0]);
    assert_eq!(defs.short_segment_min_mm, 5.0);
    assert_eq!(defs.hard_clash_error_penetration_mm, 15.0);
    assert_eq!(defs.mep_node_connect_tolerance_mm, 50.0);
}

#[test]
fn hard_clash_beam_piercing_wall_and_flush_column_clean() {
    let ir = json!({
        "schema_version": "0.1",
        "units": "mm",
        "elements": [
            {
                "sync_key": "slab/L01",
                "kind": "floor",
                "level": "Level 1",
                "boundary": [
                    {"type": "line", "start": [0, 0, 0], "end": [6000, 0, 0]},
                    {"type": "line", "start": [6000, 0, 0], "end": [6000, 6000, 0]},
                    {"type": "line", "start": [6000, 6000, 0], "end": [0, 6000, 0]},
                    {"type": "line", "start": [0, 6000, 0], "end": [0, 0, 0]}
                ]
            },
            {
                "sync_key": "col/flush",
                "kind": "column",
                "level": "Level 1",
                "base_point": [500, 500, 0],
                "height": 3000
            },
            {
                "sync_key": "wall/center",
                "kind": "wall",
                "level": "Level 1",
                "curve": {"type": "line", "start": [3000, 1000, 0], "end": [3000, 5000, 0]},
                "height": 3000
            },
            {
                "sync_key": "beam/piercing",
                "kind": "beam",
                "level": "Level 1",
                "curve": {"type": "line", "start": [1500, 3000, 2000], "end": [4500, 3000, 2000]}
            }
        ]
    });

    let bodies = bodies_from_ir(&ir, "test");
    let report = run_clash_detection(&bodies, &ClashMatrixConfig::default());
    assert_eq!(
        report.clashes.len(),
        1,
        "Expected exactly 1 hard clash (beam vs wall), got {:?}",
        report.clashes
    );
    let c = &report.clashes[0];
    assert_eq!(c.clash_type, "hard");
    assert!(
        c.penetration_mm >= 150.0,
        "Expected ~200mm penetration, got {}",
        c.penetration_mm
    );
}

#[test]
fn detects_containment_clearance_and_respects_joined() {
    let make_box_body =
        |id: &str, kind: &str, mn: [f64; 3], mx: [f64; 3], joined: Vec<&str>| -> ClashBody {
            let (v, i) = axis_box(mn, mx);
            let bm = build_trimesh(v, i).unwrap();
            ClashBody {
                id: id.into(),
                sync_key: id.into(),
                element_id: None,
                unique_id: id.into(),
                ifc_guid: id.into(),
                name: id.into(),
                kind: kind.into(),
                category: "OST_GenericModel".into(),
                level: "L01".into(),
                source_set: "unit".into(),
                link_name: String::new(),
                host_id: None,
                host_sync_key: None,
                joined_ids: joined.into_iter().map(String::from).collect(),
                connected_keys: Vec::new(),
                mesh: bm.mesh,
                aabb_min: bm.min,
                aabb_max: bm.max,
                centroid: bm.centroid,
                axis_endpoints: None,
                thickness_mm: 0.0,
            }
        };

    let bodies = vec![
        make_box_body(
            "outer_col",
            "column",
            [0.0, 0.0, 0.0],
            [1000.0, 1000.0, 3000.0],
            vec![],
        ),
        make_box_body(
            "inner_plate",
            "direct_shape",
            [300.0, 300.0, 1000.0],
            [500.0, 500.0, 1200.0],
            vec![],
        ),
        make_box_body(
            "pipe_a",
            "direct_shape",
            [5000.0, 0.0, 1000.0],
            [6000.0, 200.0, 1200.0],
            vec![],
        ),
        make_box_body(
            "pipe_b",
            "direct_shape",
            [5000.0, 225.0, 1000.0],
            [6000.0, 425.0, 1200.0],
            vec![],
        ),
        make_box_body(
            "joined_a",
            "wall",
            [9000.0, 0.0, 0.0],
            [9500.0, 200.0, 3000.0],
            vec!["joined_b"],
        ),
        make_box_body(
            "joined_b",
            "wall",
            [9300.0, 0.0, 0.0],
            [9800.0, 200.0, 3000.0],
            vec!["joined_a"],
        ),
    ];

    let cfg = ClashMatrixConfig {
        cluster_radius_mm: 1500.0,
        ignore_joined: true,
        ignore_hosted: true,
        ignore_construction_joints: true,
        rules: vec![ClashRule {
            name: "All + 50mm Clearance".into(),
            mode: "all".into(),
            tolerance_mm: 5.0,
            clearance_mm: 50.0,
            severity: None,
            exclude: false,
            set_a: SetFilter::default(),
            set_b: SetFilter::default(),
        }],
        ignore_gap_pairs: Vec::new(),
    };

    let rep = run_clash_detection(&bodies, &cfg);
    let types: Vec<&str> = rep.clashes.iter().map(|c| c.clash_type.as_str()).collect();
    assert_eq!(
        rep.clashes.len(),
        2,
        "Expected containment + clearance only, got {:?}",
        rep.clashes
    );
    assert!(
        types.contains(&"containment"),
        "Missing containment clash: {:?}",
        rep.clashes
    );
    assert!(
        types.contains(&"clearance"),
        "Missing clearance clash: {:?}",
        rep.clashes
    );
}

#[test]
fn concave_l_shaped_slab_no_false_clash_in_notch() {
    let l_boundary = json!([
        {"type": "line", "start": [0, 0, 0], "end": [10000, 0, 0]},
        {"type": "line", "start": [10000, 0, 0], "end": [10000, 5000, 0]},
        {"type": "line", "start": [10000, 5000, 0], "end": [5000, 5000, 0]},
        {"type": "line", "start": [5000, 5000, 0], "end": [5000, 10000, 0]},
        {"type": "line", "start": [5000, 10000, 0], "end": [0, 10000, 0]},
        {"type": "line", "start": [0, 10000, 0], "end": [0, 0, 0]}
    ]);

    let ir_notch_only = json!({
        "schema_version": "0.1",
        "units": "mm",
        "elements": [
            {
                "sync_key": "slab/L",
                "kind": "floor",
                "level": "Level 1",
                "boundary": l_boundary
            },
            {
                "sync_key": "col/notch",
                "kind": "column",
                "level": "Level 1",
                "base_point": [7500, 7500, -1000],
                "height": 3000
            }
        ]
    });
    let bodies_notch = bodies_from_ir(&ir_notch_only, "test");
    let rep_notch = run_clash_detection(&bodies_notch, &ClashMatrixConfig::default());
    assert_eq!(
        rep_notch.clashes.len(),
        0,
        "Column in concave L-slab notch must produce 0 clashes, got {:?}",
        rep_notch.clashes
    );

    let ir_both = json!({
        "schema_version": "0.1",
        "units": "mm",
        "elements": [
            {
                "sync_key": "slab/L",
                "kind": "floor",
                "level": "Level 1",
                "boundary": l_boundary
            },
            {
                "sync_key": "col/notch",
                "kind": "column",
                "level": "Level 1",
                "base_point": [7500, 7500, -1000],
                "height": 3000
            },
            {
                "sync_key": "col/wing",
                "kind": "column",
                "level": "Level 1",
                "base_point": [2500, 2500, -1000],
                "height": 3000
            }
        ]
    });
    let bodies_both = bodies_from_ir(&ir_both, "test");
    let rep_both = run_clash_detection(&bodies_both, &ClashMatrixConfig::default());
    assert_eq!(
        rep_both.clashes.len(),
        1,
        "Expected exactly 1 hard clash (col/wing vs slab/L), got {:?}",
        rep_both.clashes
    );
    let c = &rep_both.clashes[0];
    assert_eq!(c.clash_type, "hard");
    assert!(
        (c.element_a.sync_key == "col/wing" && c.element_b.sync_key == "slab/L")
            || (c.element_a.sync_key == "slab/L" && c.element_b.sync_key == "col/wing"),
        "Unexpected clashing pair: {} vs {}",
        c.element_a.sync_key,
        c.element_b.sync_key
    );
    assert!(
        c.penetration_mm >= 200.0,
        "Expected ~200mm slab penetration, got {}",
        c.penetration_mm
    );
}

#[test]
fn slab_with_opening_allows_shaft_column_through_hole() {
    let outer = json!([
        {"type": "line", "start": [0, 0, 0], "end": [10000, 0, 0]},
        {"type": "line", "start": [10000, 0, 0], "end": [10000, 10000, 0]},
        {"type": "line", "start": [10000, 10000, 0], "end": [0, 10000, 0]},
        {"type": "line", "start": [0, 10000, 0], "end": [0, 0, 0]}
    ]);
    let openings = json!([[
        {"type": "line", "start": [3500, 3500, 0], "end": [3500, 6500, 0]},
        {"type": "line", "start": [3500, 6500, 0], "end": [6500, 6500, 0]},
        {"type": "line", "start": [6500, 6500, 0], "end": [6500, 3500, 0]},
        {"type": "line", "start": [6500, 3500, 0], "end": [3500, 3500, 0]}
    ]]);

    let ir_shaft_only = json!({
        "schema_version": "0.1",
        "units": "mm",
        "elements": [
            {
                "sync_key": "slab/shaft",
                "kind": "floor",
                "level": "Level 1",
                "boundary": outer,
                "openings": openings
            },
            {
                "sync_key": "col/shaft",
                "kind": "column",
                "level": "Level 1",
                "base_point": [5000, 5000, -1000],
                "height": 3000
            }
        ]
    });
    let bodies_shaft = bodies_from_ir(&ir_shaft_only, "test");
    let rep_shaft = run_clash_detection(&bodies_shaft, &ClashMatrixConfig::default());
    assert_eq!(
        rep_shaft.clashes.len(),
        0,
        "Shaft column passing cleanly through slab opening must produce 0 clashes, got {:?}",
        rep_shaft.clashes
    );

    let ir_both = json!({
        "schema_version": "0.1",
        "units": "mm",
        "elements": [
            {
                "sync_key": "slab/shaft",
                "kind": "floor",
                "level": "Level 1",
                "boundary": outer,
                "openings": openings
            },
            {
                "sync_key": "col/shaft",
                "kind": "column",
                "level": "Level 1",
                "base_point": [5000, 5000, -1000],
                "height": 3000
            },
            {
                "sync_key": "col/rim",
                "kind": "column",
                "level": "Level 1",
                "base_point": [1000, 1000, -1000],
                "height": 3000
            }
        ]
    });
    let bodies_both = bodies_from_ir(&ir_both, "test");
    let rep_both = run_clash_detection(&bodies_both, &ClashMatrixConfig::default());
    assert_eq!(
        rep_both.clashes.len(),
        1,
        "Expected exactly 1 hard clash (col/rim vs slab/shaft), got {:?}",
        rep_both.clashes
    );
    let c = &rep_both.clashes[0];
    assert_eq!(c.clash_type, "hard");
    assert!(
        (c.element_a.sync_key == "col/rim" && c.element_b.sync_key == "slab/shaft")
            || (c.element_a.sync_key == "slab/shaft" && c.element_b.sync_key == "col/rim"),
        "Unexpected clashing pair: {} vs {}",
        c.element_a.sync_key,
        c.element_b.sync_key
    );
    assert!(
        c.penetration_mm >= 200.0,
        "Expected ~200mm slab penetration, got {}",
        c.penetration_mm
    );
}

#[test]
fn custom_wall_thickness_affects_clash_detection() {
    let ir_default = json!({
        "schema_version": "0.1",
        "units": "mm",
        "elements": [
            {
                "sync_key": "wall/a",
                "kind": "wall",
                "level": "Level 1",
                "curve": {"type": "line", "start": [0, 0, 0], "end": [5000, 0, 0]},
                "height": 3000
            },
            {
                "sync_key": "wall/b",
                "kind": "wall",
                "level": "Level 1",
                "curve": {"type": "line", "start": [0, 260, 0], "end": [5000, 260, 0]},
                "height": 3000
            }
        ]
    });
    let rep_default = run_clash_detection(
        &bodies_from_ir(&ir_default, "test"),
        &ClashMatrixConfig::default(),
    );
    assert_eq!(rep_default.clashes.len(), 0);

    let ir_explicit = json!({
        "schema_version": "0.1",
        "units": "mm",
        "elements": [
            {
                "sync_key": "wall/a",
                "kind": "wall",
                "level": "Level 1",
                "thickness_mm": 300,
                "curve": {"type": "line", "start": [0, 0, 0], "end": [5000, 0, 0]},
                "height": 3000
            },
            {
                "sync_key": "wall/b",
                "kind": "wall",
                "level": "Level 1",
                "thickness_mm": 300,
                "curve": {"type": "line", "start": [0, 260, 0], "end": [5000, 260, 0]},
                "height": 3000
            }
        ]
    });
    let rep_explicit = run_clash_detection(
        &bodies_from_ir(&ir_explicit, "test"),
        &ClashMatrixConfig::default(),
    );
    assert_eq!(rep_explicit.clashes.len(), 1);
    assert_eq!(rep_explicit.clashes[0].clash_type, "hard");
    assert!(rep_explicit.clashes[0].penetration_mm >= 30.0);

    let ir_typed = json!({
        "schema_version": "0.1",
        "units": "mm",
        "elements": [
            {
                "sync_key": "wall/a",
                "kind": "wall",
                "level": "Level 1",
                "type_name": "Concrete - 300mm",
                "curve": {"type": "line", "start": [0, 0, 0], "end": [5000, 0, 0]},
                "height": 3000
            },
            {
                "sync_key": "wall/b",
                "kind": "wall",
                "level": "Level 1",
                "type_name": "Concrete - 300mm",
                "curve": {"type": "line", "start": [0, 260, 0], "end": [5000, 260, 0]},
                "height": 3000
            }
        ]
    });
    let rep_typed = run_clash_detection(
        &bodies_from_ir(&ir_typed, "test"),
        &ClashMatrixConfig::default(),
    );
    assert_eq!(rep_typed.clashes.len(), 1);
    assert_eq!(rep_typed.clashes[0].clash_type, "hard");

    let ir_param = json!({
        "schema_version": "0.1",
        "units": "mm",
        "elements": [
            {
                "sync_key": "wall/a",
                "kind": "wall",
                "level": "Level 1",
                "parameters": {"Толщина": "300 мм"},
                "curve": {"type": "line", "start": [0, 0, 0], "end": [5000, 0, 0]},
                "height": 3000
            },
            {
                "sync_key": "wall/b",
                "kind": "wall",
                "level": "Level 1",
                "parameters": {"Thickness": 300},
                "curve": {"type": "line", "start": [0, 260, 0], "end": [5000, 260, 0]},
                "height": 3000
            }
        ]
    });
    let rep_param = run_clash_detection(
        &bodies_from_ir(&ir_param, "test"),
        &ClashMatrixConfig::default(),
    );
    assert_eq!(rep_param.clashes.len(), 1);
    assert_eq!(rep_param.clashes[0].clash_type, "hard");
}

#[test]
fn catalog_dimensions_and_smart_name_parsing() {
    let catalog = json!({
        "wall_types": [
            {"id": 1, "family": "Basic Wall", "name": "Generic - 300mm"},
            {"id": 2, "family": "Basic Wall", "name": "Wall_150"},
            {"id": 3, "family": "Basic Wall", "name": "Heavy Shear Wall", "thickness_mm": 400},
            {"id": 4, "family": "Basic Wall", "name": "Wall EI120"}
        ],
        "floor_types": [
            {"id": 10, "family": "Floor", "name": "Slab_320"},
            {"id": 11, "family": "Floor", "name": "Acoustic Deck", "thickness_mm": 400}
        ],
        "family_symbols": [
            {"id": 20, "category": "Structural Columns", "family": "RC Column", "name": "400x600"},
            {"id": 21, "category": "Structural Framing", "family": "RC Beam", "name": "300x300mm"},
            {"id": 22, "category": "Structural Columns", "family": "Custom Col", "name": "Heavy", "width_mm": 600, "depth_mm": 800}
        ]
    });
    let hints = parse_catalog_dimensions(&catalog);

    assert_eq!(
        hints.lookup_wall_thickness("Basic Wall", "Generic - 300mm"),
        Some(300.0)
    );
    assert_eq!(hints.lookup_wall_thickness("", "Wall_150"), Some(150.0));
    assert_eq!(
        hints.lookup_wall_thickness("", "Heavy Shear Wall"),
        Some(400.0)
    );
    assert_eq!(hints.lookup_wall_thickness("", "Wall EI120"), None);
    assert_eq!(hints.lookup_slab_thickness("", "Slab_320"), Some(320.0));
    assert_eq!(
        hints.lookup_slab_thickness("", "Acoustic Deck"),
        Some(400.0)
    );
    assert_eq!(
        hints.lookup_section_dims("RC Column", "400x600"),
        Some((400.0, 600.0))
    );
    assert_eq!(
        hints.lookup_section_dims("", "300x300mm"),
        Some((300.0, 300.0))
    );
    assert_eq!(
        hints.lookup_section_dims("Custom Col", "Heavy"),
        Some((600.0, 800.0))
    );

    assert_eq!(parse_single_dim_from_name("Wall EI120", 30.0, 1500.0), None);
    assert_eq!(
        parse_single_dim_from_name("Concrete B25", 30.0, 1500.0),
        None
    );
    assert_eq!(
        parse_single_dim_from_name("Aerated D500", 30.0, 1500.0),
        None
    );
    assert_eq!(
        parse_single_dim_from_name("Wall Type 200", 30.0, 1500.0),
        None
    );
    assert_eq!(parse_single_dim_from_name("Wall #150", 30.0, 1500.0), None);
    assert_eq!(
        parse_single_dim_from_name("Tile 300x300mm", 30.0, 1500.0),
        None
    );

    let ir = json!({
        "schema_version": "0.1",
        "units": "mm",
        "elements": [
            {
                "sync_key": "wall/shear_a",
                "kind": "wall",
                "level": "Level 1",
                "type_name": "Heavy Shear Wall",
                "curve": {"type": "line", "start": [0, 0, 0], "end": [4000, 0, 0]},
                "height": 3000
            },
            {
                "sync_key": "wall/shear_b",
                "kind": "wall",
                "level": "Level 1",
                "type_name": "Heavy Shear Wall",
                "curve": {"type": "line", "start": [0, 260, 0], "end": [4000, 260, 0]},
                "height": 3000
            }
        ]
    });
    let rep_no_cat = run_clash_detection(&bodies_from_ir(&ir, "test"), &ClashMatrixConfig::default());
    assert_eq!(rep_no_cat.clashes.len(), 0);

    let bodies_with_cat = bodies_from_ir_with_hints(&ir, "test", Some(&hints));
    let rep_cat = run_clash_detection(&bodies_with_cat, &ClashMatrixConfig::default());
    assert_eq!(rep_cat.clashes.len(), 1);
    assert_eq!(rep_cat.clashes[0].clash_type, "hard");
    assert!(rep_cat.clashes[0].penetration_mm >= 130.0);
}

#[test]
fn slab_with_two_openings_and_reversed_winding() {
    let ir = json!({
        "schema_version": "0.1",
        "units": "mm",
        "elements": [
            {
                "sync_key": "slab/multi",
                "kind": "floor",
                "level": "Level 1",
                "boundary": [
                    {"type": "line", "start": [0, 0, 0], "end": [0, 6000, 0]},
                    {"type": "line", "start": [0, 6000, 0], "end": [12000, 6000, 0]},
                    {"type": "line", "start": [12000, 6000, 0], "end": [12000, 0, 0]},
                    {"type": "line", "start": [12000, 0, 0], "end": [0, 0, 0]}
                ],
                "openings": [
                    [
                        {"type": "line", "start": [1000, 1500, 0], "end": [4000, 1500, 0]},
                        {"type": "line", "start": [4000, 1500, 0], "end": [4000, 4500, 0]},
                        {"type": "line", "start": [4000, 4500, 0], "end": [1000, 4500, 0]},
                        {"type": "line", "start": [1000, 4500, 0], "end": [1000, 1500, 0]}
                    ],
                    [
                        {"type": "line", "start": [8000, 1500, 0], "end": [8000, 4500, 0]},
                        {"type": "line", "start": [8000, 4500, 0], "end": [11000, 4500, 0]},
                        {"type": "line", "start": [11000, 4500, 0], "end": [11000, 1500, 0]},
                        {"type": "line", "start": [11000, 1500, 0], "end": [8000, 1500, 0]}
                    ]
                ]
            },
            {
                "sync_key": "col/hole1",
                "kind": "column",
                "level": "Level 1",
                "base_point": [2500, 3000, -1000],
                "height": 3000
            },
            {
                "sync_key": "col/hole2",
                "kind": "column",
                "level": "Level 1",
                "base_point": [9500, 3000, -1000],
                "height": 3000
            },
            {
                "sync_key": "col/mid",
                "kind": "column",
                "level": "Level 1",
                "base_point": [6000, 3000, -1000],
                "height": 3000
            }
        ]
    });
    let bodies = bodies_from_ir(&ir, "test");
    let rep = run_clash_detection(&bodies, &ClashMatrixConfig::default());
    assert_eq!(rep.clashes.len(), 1);
    let c = &rep.clashes[0];
    assert_eq!(c.clash_type, "hard");
    assert!(
        (c.element_a.sync_key == "col/mid" && c.element_b.sync_key == "slab/multi")
            || (c.element_a.sync_key == "slab/multi" && c.element_b.sync_key == "col/mid")
    );
}

#[test]
fn corner_and_t_junction_walls_excluded_while_parallel_and_x_crossing_clash() {
    let ir_joints = json!({
        "schema_version": "0.3",
        "units": "mm",
        "family_definitions": [{
            "key": "test/door_900",
            "name": "Door 900",
            "category": "OST_Doors",
            "hosting": "wall_opening",
            "types": [{ "key": "Std", "name": "Std", "values": {} }],
            "parametric": {
                "forms": [{
                    "id": "leaf",
                    "kind": "box_extrusion",
                    "x0": "-450", "x1": "450",
                    "y0": "-100", "y1": "100",
                    "z0": "0", "z1": "2100"
                }]
            }
        }],
        "elements": [
            {
                "sync_key": "wall/south",
                "kind": "wall",
                "level": "Level 1",
                "thickness_mm": 200,
                "curve": {"type": "line", "start": [0, 0, 0], "end": [6000, 0, 0]},
                "height": 3000
            },
            {
                "sync_key": "wall/east",
                "kind": "wall",
                "level": "Level 1",
                "thickness_mm": 200,
                "curve": {"type": "line", "start": [6000, 0, 0], "end": [6000, 5000, 0]},
                "height": 3000
            },
            {
                "sync_key": "wall/partition_t",
                "kind": "wall",
                "level": "Level 1",
                "thickness_mm": 150,
                "curve": {"type": "line", "start": [3000, 0, 0], "end": [3000, 4000, 0]},
                "height": 3000
            },
            {
                "sync_key": "door/main",
                "kind": "door",
                "level": "Level 1",
                "family_ref": "test/door_900",
                "type_ref": "Std",
                "host_sync_key": "wall/south",
                "location": [1500, 0, 0]
            }
        ]
    });
    let bodies_joints = bodies_from_ir(&ir_joints, "test");
    let rep_default = run_clash_detection(&bodies_joints, &ClashMatrixConfig::default());
    assert_eq!(rep_default.clashes.len(), 0);
    assert!(rep_default.summary.excluded_joints >= 3);

    let cfg_no_exclusions = ClashMatrixConfig {
        ignore_construction_joints: false,
        ..ClashMatrixConfig::default()
    };
    let rep_raw = run_clash_detection(&bodies_joints, &cfg_no_exclusions);
    assert!(rep_raw.clashes.len() >= 2);
    assert_eq!(rep_raw.summary.excluded_joints, 0);

    let ir_parallel = json!({
        "schema_version": "0.1",
        "units": "mm",
        "elements": [
            {
                "sync_key": "wall/par_a",
                "kind": "wall",
                "level": "Level 1",
                "thickness_mm": 200,
                "curve": {"type": "line", "start": [0, 0, 0], "end": [5000, 0, 0]},
                "height": 3000
            },
            {
                "sync_key": "wall/par_b",
                "kind": "wall",
                "level": "Level 1",
                "thickness_mm": 200,
                "curve": {"type": "line", "start": [0, 120, 0], "end": [5000, 120, 0]},
                "height": 3000
            }
        ]
    });
    let rep_par = run_clash_detection(
        &bodies_from_ir(&ir_parallel, "test"),
        &ClashMatrixConfig::default(),
    );
    assert_eq!(rep_par.clashes.len(), 1);
    assert_eq!(rep_par.clashes[0].clash_type, "hard");

    let ir_x = json!({
        "schema_version": "0.1",
        "units": "mm",
        "elements": [
            {
                "sync_key": "wall/x_h",
                "kind": "wall",
                "level": "Level 1",
                "thickness_mm": 200,
                "curve": {"type": "line", "start": [0, 2500, 0], "end": [5000, 2500, 0]},
                "height": 3000
            },
            {
                "sync_key": "wall/x_v",
                "kind": "wall",
                "level": "Level 1",
                "thickness_mm": 200,
                "curve": {"type": "line", "start": [2500, 0, 0], "end": [2500, 5000, 0]},
                "height": 3000
            }
        ]
    });
    let rep_x = run_clash_detection(
        &bodies_from_ir(&ir_x, "test"),
        &ClashMatrixConfig::default(),
    );
    assert_eq!(rep_x.clashes.len(), 1);
    assert_eq!(rep_x.clashes[0].clash_type, "hard");
    assert_eq!(rep_x.summary.excluded_joints, 0);
}

#[test]
fn beam_end_bearing_on_column_excluded_while_midspan_piercing_clashes() {
    let ir_clean = json!({
        "schema_version": "0.1",
        "units": "mm",
        "elements": [
            {
                "sync_key": "col/left",
                "kind": "column",
                "level": "Level 1",
                "base_point": [0, 0, 0],
                "height": 3000
            },
            {
                "sync_key": "col/right",
                "kind": "column",
                "level": "Level 1",
                "base_point": [6000, 0, 0],
                "height": 3000
            },
            {
                "sync_key": "beam/span",
                "kind": "beam",
                "level": "Level 1",
                "curve": {"type": "line", "start": [0, 0, 3000], "end": [6000, 0, 3000]}
            },
            {
                "sync_key": "wall/support",
                "kind": "wall",
                "level": "Level 1",
                "thickness_mm": 200,
                "curve": {"type": "line", "start": [12000, -2000, 0], "end": [12000, 2000, 0]},
                "height": 3000
            },
            {
                "sync_key": "beam/to_wall",
                "kind": "beam",
                "level": "Level 1",
                "curve": {"type": "line", "start": [6000, 0, 3000], "end": [12000, 0, 3000]}
            }
        ]
    });
    let bodies_clean = bodies_from_ir(&ir_clean, "test");
    let rep_clean = run_clash_detection(&bodies_clean, &ClashMatrixConfig::default());
    assert_eq!(rep_clean.clashes.len(), 0);
    assert!(rep_clean.summary.excluded_joints >= 3);

    let ir_pierce = json!({
        "schema_version": "0.1",
        "units": "mm",
        "elements": [
            {
                "sync_key": "col/mid",
                "kind": "column",
                "level": "Level 1",
                "base_point": [3000, 0, 0],
                "height": 3000
            },
            {
                "sync_key": "wall/mid",
                "kind": "wall",
                "level": "Level 1",
                "thickness_mm": 200,
                "curve": {"type": "line", "start": [6000, -2000, 0], "end": [6000, 2000, 0]},
                "height": 3000
            },
            {
                "sync_key": "beam/piercer",
                "kind": "beam",
                "level": "Level 1",
                "curve": {"type": "line", "start": [0, 0, 2000], "end": [9000, 0, 2000]}
            }
        ]
    });
    let bodies_pierce = bodies_from_ir(&ir_pierce, "test");
    let rep_pierce = run_clash_detection(&bodies_pierce, &ClashMatrixConfig::default());
    assert_eq!(rep_pierce.clashes.len(), 2);
    assert!(rep_pierce.clashes.iter().all(|c| c.clash_type == "hard"));
}

#[test]
fn incremental_clash_against_frozen_frame_catches_duplicate_and_piercing_fast() {
    let mut base_elements = Vec::with_capacity(200);
    for gx in 0..10 {
        for gy in 0..10 {
            base_elements.push(json!({
                "sync_key": format!("col/{}_{}", gx, gy),
                "kind": "column",
                "level": "Level 1",
                "base_point": [gx * 6000, gy * 6000, 0],
                "height": 3500
            }));
        }
    }
    for gx in 0..5 {
        for gy in 0..10 {
            let x0 = gx * 6000;
            let x1 = (gx + 1) * 6000;
            let y = gy * 6000;
            base_elements.push(json!({
                "sync_key": format!("beam/x_{}_{}", gx, gy),
                "kind": "beam",
                "level": "Level 1",
                "curve": {"type": "line", "start": [x0, y, 3500], "end": [x1, y, 3500]}
            }));
        }
    }
    for gx in 5..10 {
        for gy in 0..10 {
            let x = gx * 6000;
            let y0 = gy * 6000 + 300;
            let y1 = gy * 6000 + 5700;
            base_elements.push(json!({
                "sync_key": format!("wall/y_{}_{}", gx, gy),
                "kind": "wall",
                "level": "Level 1",
                "thickness_mm": 200,
                "curve": {"type": "line", "start": [x, y0, 0], "end": [x, y1, 0]},
                "height": 3200
            }));
        }
    }
    let base_ir = json!({
        "schema_version": "0.1",
        "units": "mm",
        "elements": base_elements
    });
    let base_bodies = bodies_from_ir(&base_ir, "base");
    assert_eq!(base_bodies.len(), 200);
    let cfg = ClashMatrixConfig::default();

    let piercing_ir = json!({
        "schema_version": "0.1",
        "units": "mm",
        "elements": [{
            "sync_key": "beam/rogue_piercer",
            "kind": "beam",
            "level": "Level 1",
            "curve": {"type": "line", "start": [28000, 3000, 2000], "end": [32000, 3000, 2000]}
        }]
    });
    let piercing_bodies = bodies_from_ir(&piercing_ir, "candidate");
    let rep_pierce = run_incremental_clash(&base_bodies, &piercing_bodies, &cfg);
    assert!(!rep_pierce.ok);
    assert_eq!(rep_pierce.status, "error");
    assert_eq!(rep_pierce.checked_new, 1);
    assert_eq!(rep_pierce.base_bodies, 200);
    assert!(!rep_pierce.errors.is_empty());
    assert_eq!(rep_pierce.errors[0].clash_type, "hard");
    assert!(rep_pierce.elapsed_ms < 250.0);

    let dup_ir = json!({
        "schema_version": "0.1",
        "units": "mm",
        "elements": [{
            "sync_key": "wall/dup_y_5_0",
            "kind": "wall",
            "level": "Level 1",
            "thickness_mm": 200,
            "curve": {"type": "line", "start": [30000, 300, 0], "end": [30000, 5700, 0]},
            "height": 3200
        }]
    });
    let dup_bodies = bodies_from_ir(&dup_ir, "candidate");
    let rep_dup = run_incremental_clash(&base_bodies, &dup_bodies, &cfg);
    assert!(!rep_dup.ok);
    assert_eq!(rep_dup.status, "error");
    assert!(rep_dup.errors.iter().any(|e| e.clash_type == "duplicate"));

    let clean_ir = json!({
        "schema_version": "0.1",
        "units": "mm",
        "elements": [{
            "sync_key": "beam/clean_x_5_0",
            "kind": "beam",
            "level": "Level 1",
            "curve": {"type": "line", "start": [30000, 0, 3500], "end": [36000, 0, 3500]}
        }]
    });
    let clean_bodies = bodies_from_ir(&clean_ir, "candidate");
    let rep_clean = run_incremental_clash(&base_bodies, &clean_bodies, &cfg);
    assert!(rep_clean.ok);
    assert_eq!(rep_clean.status, "ok");
    assert!(rep_clean.errors.is_empty());
    assert!(rep_clean.warnings.is_empty());
    assert!(rep_clean.excluded_joints >= 2);

    let update_ir = json!({
        "schema_version": "0.1",
        "units": "mm",
        "elements": [{
            "sync_key": "wall/y_5_0",
            "kind": "wall",
            "level": "Level 1",
            "thickness_mm": 220,
            "curve": {"type": "line", "start": [30000, 300, 0], "end": [30000, 5700, 0]},
            "height": 3200
        }]
    });
    let update_bodies = bodies_from_ir(&update_ir, "candidate");
    let rep_update = run_incremental_clash(&base_bodies, &update_bodies, &cfg);
    assert!(rep_update.ok);
    assert_eq!(rep_update.status, "ok");

    let graze_ir = json!({
        "schema_version": "0.1",
        "units": "mm",
        "elements": [{
            "sync_key": "wall/graze_y_5_0",
            "kind": "wall",
            "level": "Level 1",
            "thickness_mm": 200,
            "curve": {"type": "line", "start": [30190, 300, 0], "end": [30190, 5700, 0]},
            "height": 3200
        }]
    });
    let graze_bodies = bodies_from_ir(&graze_ir, "candidate");
    let rep_graze = run_incremental_clash(&base_bodies, &graze_bodies, &cfg);
    assert!(rep_graze.ok);
    assert_eq!(rep_graze.status, "warn");
    assert_eq!(rep_graze.warnings.len(), 1);
    assert!(rep_graze.warnings[0].penetration_mm < 15.0);

    let batch_clash_ir = json!({
        "schema_version": "0.1",
        "units": "mm",
        "elements": [
            {
                "sync_key": "wall/new_a",
                "kind": "wall",
                "level": "Level 1",
                "thickness_mm": 200,
                "curve": {"type": "line", "start": [80000, 0, 0], "end": [85000, 0, 0]},
                "height": 3000
            },
            {
                "sync_key": "wall/new_b",
                "kind": "wall",
                "level": "Level 1",
                "thickness_mm": 200,
                "curve": {"type": "line", "start": [80000, 100, 0], "end": [85000, 100, 0]},
                "height": 3000
            }
        ]
    });
    let batch_bodies = bodies_from_ir(&batch_clash_ir, "candidate");
    let rep_batch = run_incremental_clash(&base_bodies, &batch_bodies, &cfg);
    assert!(!rep_batch.ok);
    assert_eq!(rep_batch.status, "error");
    assert_eq!(rep_batch.checked_new, 2);
    assert_eq!(rep_batch.errors.len(), 1);

    let serialized = serde_json::to_string(&rep_pierce).expect("serialize incremental report");
    let roundtrip: IncrementalClashReport =
        serde_json::from_str(&serialized).expect("deserialize incremental report");
    assert_eq!(roundtrip.status, "error");
    assert_eq!(roundtrip.errors.len(), rep_pierce.errors.len());
}

#[test]
fn mep_joints_excluded_while_midspan_and_structural_piercing_clash() {
    // 1. Clean MEP network: AHU + connected supply duct + 90-deg duct elbow + branch tee
    //    + chilled water pipe + vertical riser + explicit connector link -> MUST produce 0 clashes!
    let ir_clean_mep = json!({
        "schema_version": "0.2",
        "units": "mm",
        "elements": [
            {
                "sync_key": "mep/ahu_01",
                "kind": "mep_equipment",
                "level": "L1",
                "location": [1000, 1000, 2200],
                "width_mm": 1000,
                "depth_mm": 800,
                "height_mm": 800
            },
            {
                "sync_key": "mep/duct_main_1",
                "kind": "duct",
                "level": "L1",
                "shape": "rectangular",
                "width_mm": 400,
                "height_mm": 250,
                "insulation_mm": 25,
                "curve": {"type": "line", "start": [1500, 1000, 2600], "end": [6000, 1000, 2600]}
            },
            {
                "sync_key": "mep/duct_elbow_2",
                "kind": "duct",
                "level": "L1",
                "shape": "rectangular",
                "width_mm": 400,
                "height_mm": 250,
                "curve": {"type": "line", "start": [6000, 1000, 2600], "end": [6000, 4000, 2600]}
            },
            {
                "sync_key": "mep/duct_branch_t",
                "kind": "duct",
                "level": "L1",
                "shape": "round",
                "diameter_mm": 200,
                "curve": {"type": "line", "start": [3500, 1000, 2600], "end": [3500, 3500, 2600]}
            },
            {
                "sync_key": "mep/pipe_cw_horiz",
                "kind": "pipe",
                "level": "L1",
                "diameter_mm": 100,
                "insulation_mm": 20,
                "curve": {"type": "line", "start": [1000, 5000, 2400], "end": [4000, 5000, 2400]},
                "connectors": [
                    {"id": "c1", "point": [4000, 5000, 2400], "connected_to": "mep/pipe_cw_riser"}
                ]
            },
            {
                "sync_key": "mep/pipe_cw_riser",
                "kind": "pipe",
                "level": "L1",
                "diameter_mm": 100,
                "curve": {"type": "line", "start": [4000, 5000, 2400], "end": [4000, 5000, 4000]}
            }
        ]
    });
    let bodies_clean = bodies_from_ir(&ir_clean_mep, "mep");
    assert_eq!(bodies_clean.len(), 6);
    // Verify explicit connector key populated & joint classification reasons
    let ahu = bodies_clean.iter().find(|b| b.sync_key == "mep/ahu_01").unwrap();
    let d1 = bodies_clean.iter().find(|b| b.sync_key == "mep/duct_main_1").unwrap();
    let d2 = bodies_clean.iter().find(|b| b.sync_key == "mep/duct_elbow_2").unwrap();
    let dt = bodies_clean.iter().find(|b| b.sync_key == "mep/duct_branch_t").unwrap();
    let ph = bodies_clean.iter().find(|b| b.sync_key == "mep/pipe_cw_horiz").unwrap();
    let pr = bodies_clean.iter().find(|b| b.sync_key == "mep/pipe_cw_riser").unwrap();
    assert_eq!(is_construction_joint(ahu, d1), Some("mep_equipment_nozzle"));
    assert_eq!(is_construction_joint(d1, d2), Some("mep_node_joint"));
    assert_eq!(is_construction_joint(d1, dt), Some("mep_node_joint"));
    assert_eq!(is_construction_joint(ph, pr), Some("mep_connector_link"));

    let rep_clean = run_clash_detection(&bodies_clean, &ClashMatrixConfig::default());
    assert_eq!(
        rep_clean.clashes.len(),
        0,
        "Connected MEP elbows/tees/nozzles must produce 0 clashes, got {:?}",
        rep_clean.clashes
    );
    assert!(rep_clean.summary.excluded_joints >= 4);

    // 2. Real MEP clashes:
    //    - Mid-span pipe crossing another pipe at same Z
    //    - Duct piercing a structural beam
    //    - Cable tray piercing a structural wall
    //    - Conduit piercing a round duct
    let ir_mep_clashes = json!({
        "schema_version": "0.2",
        "units": "mm",
        "elements": [
            {
                "sync_key": "mep/pipe_x",
                "kind": "pipe",
                "level": "L1",
                "diameter_mm": 100,
                "curve": {"type": "line", "start": [0, 2000, 2500], "end": [6000, 2000, 2500]}
            },
            {
                "sync_key": "mep/pipe_y",
                "kind": "pipe",
                "level": "L1",
                "diameter_mm": 100,
                "curve": {"type": "line", "start": [3000, 0, 2500], "end": [3000, 4000, 2500]}
            },
            {
                "sync_key": "struct/beam_1",
                "kind": "beam",
                "level": "L1",
                "curve": {"type": "line", "start": [12000, 0, 3000], "end": [12000, 5000, 3000]}
            },
            {
                "sync_key": "mep/duct_piercer",
                "kind": "duct",
                "level": "L1",
                "width_mm": 400,
                "height_mm": 250,
                "curve": {"type": "line", "start": [10000, 2500, 2750], "end": [14000, 2500, 2750]}
            },
            {
                "sync_key": "arch/wall_1",
                "kind": "wall",
                "level": "L1",
                "curve": {"type": "line", "start": [22000, 0, 0], "end": [22000, 5000, 0]},
                "height": 3500
            },
            {
                "sync_key": "mep/tray_piercer",
                "kind": "cable_tray",
                "level": "L1",
                "width_mm": 300,
                "height_mm": 100,
                "curve": {"type": "line", "start": [20000, 2500, 2600], "end": [24000, 2500, 2600]}
            },
            {
                "sync_key": "mep/round_duct",
                "kind": "duct",
                "level": "L1",
                "shape": "round",
                "diameter_mm": 315,
                "curve": {"type": "line", "start": [30000, 2500, 2600], "end": [36000, 2500, 2600]}
            },
            {
                "sync_key": "mep/conduit_cross",
                "kind": "conduit",
                "level": "L1",
                "diameter_mm": 50,
                "curve": {"type": "line", "start": [33000, 0, 2600], "end": [33000, 5000, 2600]}
            }
        ]
    });
    let bodies_clash = bodies_from_ir(&ir_mep_clashes, "mep");
    let rep_clash = run_clash_detection(&bodies_clash, &ClashMatrixConfig::default());
    assert_eq!(
        rep_clash.clashes.len(),
        4,
        "Expected 4 hard MEP clashes (pipe-pipe X, duct-beam, tray-wall, conduit-duct), got {:?}",
        rep_clash.clashes
    );
    assert!(rep_clash.clashes.iter().all(|c| c.clash_type == "hard"));
}

#[test]
fn filter_mode_injects_valid_ir_v02_annotations_and_diagnostics() {
    // Include:
    // 1. Existing annotation on beam/piercing (must be preserved by pass-through filter!)
    // 2. Hard clash (>= 15mm) between beam/piercing and wall/center -> status "fail", RGB [220,38,38]
    // 3. Clearance clash between pipe/a and pipe/b -> status "warn", RGB [234,179,8]
    let mut doc = json!({
        "schema_version": "0.2",
        "units": "mm",
        "diagnostics": [
            { "filter": "prior-check", "level": "info", "message": "kept" }
        ],
        "elements": [
            {
                "sync_key": "wall/center",
                "kind": "wall",
                "level": "L1",
                "curve": {"type": "line", "start": [3000, 1000, 0], "end": [3000, 5000, 0]},
                "height": 3000
            },
            {
                "sync_key": "beam/piercing",
                "kind": "beam",
                "level": "L1",
                "curve": {"type": "line", "start": [1500, 3000, 2000], "end": [4500, 3000, 2000]},
                "annotations": [
                    { "filter": "bimmux-struct", "domain": "structural", "status": "ok" }
                ]
            },
            {
                "sync_key": "mep/pipe_a",
                "kind": "pipe",
                "level": "L1",
                "diameter_mm": 100,
                "curve": {"type": "line", "start": [10000, 0, 2500], "end": [14000, 0, 2500]}
            },
            {
                "sync_key": "mep/pipe_b",
                "kind": "pipe",
                "level": "L1",
                "diameter_mm": 100,
                "curve": {"type": "line", "start": [10000, 130, 2500], "end": [14000, 130, 2500]}
            }
        ]
    });

    let cfg = ClashMatrixConfig {
        rules: vec![ClashRule {
            name: "All + 50mm Clearance".into(),
            mode: "all".into(),
            tolerance_mm: 5.0,
            clearance_mm: 50.0,
            severity: None,
            exclude: false,
            set_a: SetFilter::default(),
            set_b: SetFilter::default(),
        }],
        ..ClashMatrixConfig::default()
    };

    let bodies = bodies_from_ir(&doc, "ir");
    let report = run_clash_detection(&bodies, &cfg);
    let (errors, warnings) = annotate_ir_with_clashes(&mut doc, &report);

    assert_eq!(errors, 1);
    assert_eq!(warnings, 1);

    // Prior diagnostic preserved + new CLASH_SUMMARY appended
    let diags = doc["diagnostics"].as_array().unwrap();
    assert_eq!(diags.len(), 2);
    assert_eq!(diags[0]["filter"], "prior-check");
    assert_eq!(diags[1]["filter"], "bimmux-clash");
    assert_eq!(diags[1]["level"], "error");
    assert_eq!(diags[1]["code"], "CLASH_SUMMARY");
    assert_eq!(diags[1]["metrics"]["total"], 2);
    assert_eq!(diags[1]["metrics"]["errors"], 1);
    assert_eq!(diags[1]["metrics"]["warnings"], 1);

    // Check beam/piercing: preserved prior annotation + injected fail annotation
    let beam = doc["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["sync_key"] == "beam/piercing")
        .unwrap();
    let beam_anns = beam["annotations"].as_array().unwrap();
    assert_eq!(beam_anns.len(), 2);
    assert_eq!(beam_anns[0]["filter"], "bimmux-struct");
    let clash_ann = &beam_anns[1];
    assert_eq!(clash_ann["filter"], "bimmux-clash");
    assert_eq!(clash_ann["domain"], "clash");
    assert_eq!(clash_ann["status"], "fail");
    assert_eq!(clash_ann["color_rgb"], json!([220, 38, 38]));
    assert_eq!(clash_ann["metrics"]["clash_kind"], "hard");
    assert_eq!(clash_ann["metrics"]["other_sync_key"], "wall/center");
    // Every metric value MUST be scalar per scene-ir.v0.2.json
    for (_, v) in clash_ann["metrics"].as_object().unwrap() {
        assert!(!v.is_object() && !v.is_array());
    }

    // Check mep/pipe_a: injected warn annotation for clearance clash
    let pipe_a = doc["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["sync_key"] == "mep/pipe_a")
        .unwrap();
    let pipe_ann = &pipe_a["annotations"].as_array().unwrap()[0];
    assert_eq!(pipe_ann["status"], "warn");
    assert_eq!(pipe_ann["color_rgb"], json!([234, 179, 8]));
    assert_eq!(pipe_ann["metrics"]["clash_kind"], "clearance");
    assert_eq!(pipe_ann["metrics"]["other_sync_key"], "mep/pipe_b");
    assert!(pipe_ann["metrics"]["distance_mm"].as_f64().unwrap() > 25.0);

    // Also test incremental filter annotation
    let base_ir = json!({
        "schema_version": "0.2",
        "units": "mm",
        "elements": [{
            "sync_key": "wall/frozen",
            "kind": "wall",
            "level": "L1",
            "curve": {"type": "line", "start": [3000, 1000, 0], "end": [3000, 5000, 0]},
            "height": 3000
        }]
    });
    let mut cand_ir = json!({
        "schema_version": "0.2",
        "units": "mm",
        "elements": [{
            "sync_key": "mep/duct_new",
            "kind": "duct",
            "level": "L1",
            "width_mm": 400,
            "height_mm": 250,
            "curve": {"type": "line", "start": [1000, 3000, 2500], "end": [5000, 3000, 2500]}
        }]
    });
    let inc_rep = run_incremental_clash(
        &bodies_from_ir(&base_ir, "base"),
        &bodies_from_ir(&cand_ir, "candidate"),
        &ClashMatrixConfig::default(),
    );
    let (inc_err, inc_warn) = annotate_ir_with_incremental_clashes(&mut cand_ir, &inc_rep);
    assert_eq!(inc_err, 1);
    assert_eq!(inc_warn, 0);
    let duct_ann = &cand_ir["elements"][0]["annotations"][0];
    assert_eq!(duct_ann["status"], "fail");
    assert_eq!(duct_ann["metrics"]["other_sync_key"], "wall/frozen");
    assert_eq!(cand_ir["diagnostics"][0]["code"], "CLASH_SUMMARY");
    assert_eq!(cand_ir["diagnostics"][0]["level"], "error");
}

#[test]
fn mep_duplicate_pipe_and_pipe_piercing_equipment_still_clash() {
    let ir = json!({
        "schema_version": "0.2",
        "units": "mm",
        "elements": [
            {
                "sync_key": "mep/pipe_dup_a",
                "kind": "pipe",
                "level": "L1",
                "diameter_mm": 100,
                "curve": {"type": "line", "start": [0, 0, 2600], "end": [4000, 0, 2600]}
            },
            {
                "sync_key": "mep/pipe_dup_b",
                "kind": "pipe",
                "level": "L1",
                "diameter_mm": 100,
                "curve": {"type": "line", "start": [0, 0, 2600], "end": [4000, 0, 2600]}
            },
            {
                "sync_key": "mep/ahu_box",
                "kind": "mep_equipment",
                "level": "L1",
                "location": [10000, 2000, 0],
                "width_mm": 1200,
                "depth_mm": 800,
                "height_mm": 1400,
                "rotation_deg": 45
            },
            {
                "sync_key": "mep/pipe_pierce_ahu",
                "kind": "pipe",
                "level": "L1",
                "diameter_mm": 100,
                "curve": {"type": "line", "start": [8000, 2000, 700], "end": [12000, 2000, 700]}
            }
        ]
    });

    let bodies = bodies_from_ir(&ir, "mep");
    let rep = run_clash_detection(&bodies, &ClashMatrixConfig::default());
    assert_eq!(
        rep.clashes.len(),
        2,
        "Duplicate pipe and pipe piercing straight through AHU must both clash, got {:?}",
        rep.clashes
    );
    let types: Vec<&str> = rep.clashes.iter().map(|c| c.clash_type.as_str()).collect();
    assert!(types.contains(&"duplicate"), "Expected duplicate pipe clash: {:?}", rep.clashes);
    assert!(types.contains(&"hard"), "Expected hard clash through AHU: {:?}", rep.clashes);
}

#[test]
fn arc109_family_instance_uses_real_mesh_not_500mm_cube() {
    let long_bar_def = json!({
        "key": "test/long_bar",
        "name": "LongBar",
        "category": "OST_GenericModel",
        "hosting": "level",
        "types": [{ "key": "Std", "name": "Std", "values": {} }],
        "parametric": {
            "forms": [{
                "id": "bar",
                "kind": "box_extrusion",
                "x0": "0", "x1": "3000",
                "y0": "-100", "y1": "100",
                "z0": "0", "z1": "1000"
            }]
        }
    });
    let thin_peg_def = json!({
        "key": "test/thin_peg",
        "name": "ThinPeg",
        "category": "OST_GenericModel",
        "hosting": "level",
        "types": [{ "key": "Std", "name": "Std", "values": {} }],
        "baked": {
            "Std": {
                "mesh": {
                    "vertices": [
                        [0.0, -40.0, 0.0], [80.0, -40.0, 0.0], [80.0, 40.0, 0.0], [0.0, 40.0, 0.0],
                        [0.0, -40.0, 200.0], [80.0, -40.0, 200.0], [80.0, 40.0, 200.0], [0.0, 40.0, 200.0]
                    ],
                    "faces": [
                        [0, 3, 2], [0, 2, 1], [4, 5, 6], [4, 6, 7],
                        [0, 1, 5], [0, 5, 4], [1, 2, 6], [1, 6, 5],
                        [2, 3, 7], [2, 7, 6], [3, 0, 4], [3, 4, 7]
                    ]
                }
            }
        }
    });

    // 1. Long family hits wall 2800 mm away from insertion point
    let ir_far_hit = json!({
        "schema_version": "0.3",
        "units": "mm",
        "family_definitions": [long_bar_def],
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            { "sync_key": "wall/far", "kind": "wall", "level": "Level 1", "thickness_mm": 200.0, "height": 3000.0, "curve": { "type": "line", "start": [2800.0, -1000.0, 0.0], "end": [2800.0, 1000.0, 0.0] } },
            { "sync_key": "fam/long", "kind": "family_instance", "family_ref": "test/long_bar", "type_ref": "Std", "level": "Level 1", "location": [0.0, 0.0, 0.0], "rotation_deg": 0.0 }
        ]
    });
    let rep_far = run_clash_detection(&bodies_from_ir(&ir_far_hit, "test"), &ClashMatrixConfig::default());
    assert_eq!(rep_far.clashes.len(), 1, "Long bar must clash with wall at X=2800: {:?}", rep_far.clashes);

    // 2. Nearby wall without touching (thin peg ends at X=80, wall face starts at X=100; old 250mm cube falsely clashed!)
    let ir_near_miss = json!({
        "schema_version": "0.3",
        "units": "mm",
        "family_definitions": [thin_peg_def],
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            { "sync_key": "wall/near", "kind": "wall", "level": "Level 1", "thickness_mm": 200.0, "height": 3000.0, "curve": { "type": "line", "start": [200.0, -1000.0, 0.0], "end": [200.0, 1000.0, 0.0] } },
            { "sync_key": "fam/peg", "kind": "family_instance", "family_ref": "test/thin_peg", "type_ref": "Std", "level": "Level 1", "location": [0.0, 0.0, 0.0] }
        ]
    });
    let rep_near = run_clash_detection(&bodies_from_ir(&ir_near_miss, "test"), &ClashMatrixConfig::default());
    assert_eq!(rep_near.clashes.len(), 0, "Non-touching peg must NOT clash: {:?}", rep_near.clashes);

    // 3. Rotated 90 deg: long bar now extends along +Y (hits wall at Y=2800, misses wall at X=2800)
    let ir_rot = json!({
        "schema_version": "0.3",
        "units": "mm",
        "family_definitions": [long_bar_def],
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            { "sync_key": "wall/x", "kind": "wall", "level": "Level 1", "thickness_mm": 200.0, "height": 3000.0, "curve": { "type": "line", "start": [2800.0, -1000.0, 0.0], "end": [2800.0, 1000.0, 0.0] } },
            { "sync_key": "wall/y", "kind": "wall", "level": "Level 1", "thickness_mm": 200.0, "height": 3000.0, "curve": { "type": "line", "start": [-1000.0, 2800.0, 0.0], "end": [1000.0, 2800.0, 0.0] } },
            { "sync_key": "fam/rot", "kind": "family_instance", "family_ref": "test/long_bar", "type_ref": "Std", "level": "Level 1", "location": [0.0, 0.0, 0.0], "rotation_deg": 90.0 }
        ]
    });
    let rep_rot = run_clash_detection(&bodies_from_ir(&ir_rot, "test"), &ClashMatrixConfig::default());
    assert_eq!(rep_rot.clashes.len(), 1, "Rotated bar must hit only wall/y: {:?}", rep_rot.clashes);
    let hit_keys = [
        rep_rot.clashes[0].element_a.sync_key.as_str(),
        rep_rot.clashes[0].element_b.sync_key.as_str(),
    ];
    assert!(hit_keys.contains(&"wall/y") && hit_keys.contains(&"fam/rot"));

    // 4. Mirrored: long bar extends along -X (hits wall at X=-2800, misses X=+2800)
    let ir_mir = json!({
        "schema_version": "0.3",
        "units": "mm",
        "family_definitions": [long_bar_def],
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            { "sync_key": "wall/pos", "kind": "wall", "level": "Level 1", "thickness_mm": 200.0, "height": 3000.0, "curve": { "type": "line", "start": [2800.0, -1000.0, 0.0], "end": [2800.0, 1000.0, 0.0] } },
            { "sync_key": "wall/neg", "kind": "wall", "level": "Level 1", "thickness_mm": 200.0, "height": 3000.0, "curve": { "type": "line", "start": [-2800.0, -1000.0, 0.0], "end": [-2800.0, 1000.0, 0.0] } },
            { "sync_key": "fam/mir", "kind": "family_instance", "family_ref": "test/long_bar", "type_ref": "Std", "level": "Level 1", "location": [0.0, 0.0, 0.0], "mirrored": true }
        ]
    });
    let rep_mir = run_clash_detection(&bodies_from_ir(&ir_mir, "test"), &ClashMatrixConfig::default());
    assert_eq!(rep_mir.clashes.len(), 1, "Mirrored bar must hit only wall/neg: {:?}", rep_mir.clashes);
    let mir_keys = [
        rep_mir.clashes[0].element_a.sync_key.as_str(),
        rep_mir.clashes[0].element_b.sync_key.as_str(),
    ];
    assert!(mir_keys.contains(&"wall/neg") && mir_keys.contains(&"fam/mir"));

    // 5. Face-touching without penetration (bar ends at X=3000, wall face starts at X=3000) -> 0 clashes
    let ir_touch = json!({
        "schema_version": "0.3",
        "units": "mm",
        "family_definitions": [long_bar_def],
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            { "sync_key": "wall/touch", "kind": "wall", "level": "Level 1", "thickness_mm": 200.0, "height": 3000.0, "curve": { "type": "line", "start": [3100.0, -1000.0, 0.0], "end": [3100.0, 1000.0, 0.0] } },
            { "sync_key": "fam/touch", "kind": "family_instance", "family_ref": "test/long_bar", "type_ref": "Std", "level": "Level 1", "location": [0.0, 0.0, 0.0] }
        ]
    });
    let rep_touch = run_clash_detection(&bodies_from_ir(&ir_touch, "test"), &ClashMatrixConfig::default());
    assert_eq!(rep_touch.clashes.len(), 0, "Exact face touch without penetration must NOT clash: {:?}", rep_touch.clashes);

    // 6. Missing geometry produces warning and skips body (no fake 500x500x500 cube)
    let ir_missing = json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            { "sync_key": "wall/w1", "kind": "wall", "level": "Level 1", "thickness_mm": 200.0, "height": 3000.0, "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [5000.0, 0.0, 0.0] } },
            { "sync_key": "fam/ghost", "kind": "family_instance", "family_name": "MissingFam", "type_name": "A", "level": "Level 1", "location": [1000.0, 0.0, 0.0] }
        ]
    });
    let res_missing = bodies_from_ir_with_diagnostics(&ir_missing, "test", None, None);
    assert_eq!(res_missing.bodies.len(), 1, "Only wall body should be built");
    assert_eq!(res_missing.warnings.len(), 1);
    assert!(res_missing.warnings[0].contains("fam/ghost"));

    // 7. Wall-hosted insert oriented along host wall (Y-axis wall) hits pipe at its real frame, not its host wall
    let door_def = json!({
        "key": "test/wide_door",
        "name": "WideDoor",
        "category": "OST_Doors",
        "hosting": "wall_opening",
        "types": [{ "key": "Std", "name": "Std", "values": {} }],
        "parametric": {
            "forms": [{
                "id": "leaf",
                "kind": "box_extrusion",
                "x0": "-1000", "x1": "1000",
                "y0": "-60", "y1": "60",
                "z0": "0", "z1": "2100"
            }]
        }
    });
    let ir_hosted = json!({
        "schema_version": "0.3",
        "units": "mm",
        "family_definitions": [door_def],
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            { "sync_key": "wall/y_host", "kind": "wall", "level": "Level 1", "thickness_mm": 200.0, "height": 3000.0, "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [0.0, 6000.0, 0.0] } },
            { "sync_key": "door/y_ins", "kind": "family_instance", "family_ref": "test/wide_door", "type_ref": "Std", "level": "Level 1", "host_sync_key": "wall/y_host", "location": [0.0, 3000.0, 0.0], "sill_height": 0.0 },
            // Pipe passes through Y=3800 (800mm from door insertion point along host wall Y axis, well outside old 250mm cube!)
            { "sync_key": "pipe/hit_door", "kind": "pipe", "level": "Level 1", "diameter_mm": 100.0, "curve": { "type": "line", "start": [-500.0, 3800.0, 1000.0], "end": [500.0, 3800.0, 1000.0] } }
        ]
    });
    let rep_hosted = run_clash_detection(&bodies_from_ir(&ir_hosted, "test"), &ClashMatrixConfig::default());
    assert!(
        rep_hosted.clashes.iter().any(|c| {
            let ks = [c.element_a.sync_key.as_str(), c.element_b.sync_key.as_str()];
            ks.contains(&"door/y_ins") && ks.contains(&"pipe/hit_door")
        }),
        "Hosted wide door must clash with pipe crossing at Y=3800: {:?}",
        rep_hosted.clashes
    );
    assert!(
        !rep_hosted.clashes.iter().any(|c| {
            let ks = [c.element_a.sync_key.as_str(), c.element_b.sync_key.as_str()];
            ks.contains(&"door/y_ins") && ks.contains(&"wall/y_host")
        }),
        "Hosted door must NOT clash with its own host wall: {:?}",
        rep_hosted.clashes
    );

    // 8. Cross-model --set-a vs --set-b with family_definitions
    let ir_set_a = json!({
        "schema_version": "0.3",
        "units": "mm",
        "family_definitions": [long_bar_def],
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            { "sync_key": "fam/a_long", "kind": "family_instance", "family_ref": "test/long_bar", "type_ref": "Std", "level": "Level 1", "location": [0.0, 0.0, 0.0] }
        ]
    });
    let ir_set_b = json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            { "sync_key": "wall/b_far", "kind": "wall", "level": "Level 1", "thickness_mm": 200.0, "height": 3000.0, "curve": { "type": "line", "start": [2700.0, -1000.0, 0.0], "end": [2700.0, 1000.0, 0.0] } }
        ]
    });
    let mut cross_bodies = bodies_from_ir(&ir_set_a, "set_a");
    cross_bodies.extend(bodies_from_ir(&ir_set_b, "set_b"));
    let mut cross_cfg = ClashMatrixConfig::default();
    cross_cfg.rules.push(ClashRule {
        name: "set_a vs set_b".into(),
        mode: "hard".into(),
        tolerance_mm: 5.0,
        clearance_mm: 0.0,
        severity: None,
        exclude: false,
        set_a: SetFilter { sources: vec!["set_a".into()], ..Default::default() },
        set_b: SetFilter { sources: vec!["set_b".into()], ..Default::default() },
    });
    let rep_cross = run_clash_detection(&cross_bodies, &cross_cfg);
    assert_eq!(rep_cross.clashes.len(), 1, "Cross-set long family vs wall must clash: {:?}", rep_cross.clashes);

    // 9. Performance sanity: 2000 cached family instances build & check quickly
    let mut many_els = vec![json!({ "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 })];
    for i in 0..2000usize {
        let x = (i % 50) as f64 * 4000.0;
        let y = (i / 50) as f64 * 4000.0;
        many_els.push(json!({
            "sync_key": format!("fam/inst_{}", i),
            "kind": "family_instance",
            "family_ref": "test/long_bar",
            "type_ref": "Std",
            "level": "Level 1",
            "location": [x, y, 0.0]
        }));
    }
    let ir_many = json!({
        "schema_version": "0.3",
        "units": "mm",
        "family_definitions": [long_bar_def],
        "elements": many_els
    });
    let t0 = std::time::Instant::now();
    let many_bodies = bodies_from_ir(&ir_many, "perf");
    let rep_many = run_clash_detection(&many_bodies, &ClashMatrixConfig::default());
    let elapsed_ms = t0.elapsed().as_millis();
    assert_eq!(many_bodies.len(), 2000);
    assert_eq!(rep_many.clashes.len(), 0);
    assert!(elapsed_ms < 5000, "2000 family instances took too long: {}ms", elapsed_ms);
}

#[test]
fn arc104_arc_wall_clash_follows_curve_not_chord() {
    // 60 deg arc wall from [0, 5000] to [10000, 5000] bulging toward -Y: mid = [5000, 3660.254]
    let ir = json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            {
                "sync_key": "wall/arc",
                "kind": "wall",
                "level": "Level 1",
                "thickness_mm": 290.0,
                "height": 3000.0,
                "curve": {
                    "type": "arc",
                    "start": [0.0, 5000.0, 0.0],
                    "mid": [5000.0, 3660.254, 0.0],
                    "end": [10000.0, 5000.0, 0.0]
                }
            },
            // Pipe piercing straight across chord midpoint [5000, 5000, 1500] -> curved wall bows 1340mm away, so NO clash!
            {
                "sync_key": "pipe/chord_miss",
                "kind": "pipe",
                "level": "Level 1",
                "diameter_mm": 150.0,
                "curve": { "type": "line", "start": [5000.0, 4700.0, 1500.0], "end": [5000.0, 5300.0, 1500.0] }
            },
            // Pipe piercing straight across real arc midpoint [5000, 3660, 1500] -> MUST hard clash!
            {
                "sync_key": "pipe/arc_hit",
                "kind": "pipe",
                "level": "Level 1",
                "diameter_mm": 150.0,
                "curve": { "type": "line", "start": [5000.0, 3300.0, 1500.0], "end": [5000.0, 4000.0, 1500.0] }
            }
        ]
    });

    let bodies = bodies_from_ir(&ir, "test");
    let rep = run_clash_detection(&bodies, &ClashMatrixConfig::default());
    assert_eq!(rep.clashes.len(), 1, "Only pipe/arc_hit must clash with arc wall: {:?}", rep.clashes);
    let ks = [
        rep.clashes[0].element_a.sync_key.as_str(),
        rep.clashes[0].element_b.sync_key.as_str(),
    ];
    assert!(ks.contains(&"wall/arc") && ks.contains(&"pipe/arc_hit"), "got {:?}", ks);
}

#[test]
fn arc114_thin_wall_20mm_thin_slab_12mm_system_types_and_default_warning() {
    // Window frame spans Y = [-50, +50] (depth 100mm), X = [1000, 2000], Z = [900, 2100]
    let win_def = json!({
        "key": "fam/win",
        "name": "Win",
        "category": "OST_Windows",
        "types": [{ "key": "Std", "name": "Std", "values": {} }],
        "parametric": {
            "forms": [{
                "id": "frame",
                "kind": "box_extrusion",
                "x0": "-500", "x1": "500",
                "y0": "-50", "y1": "50",
                "z0": "0", "z1": "1200"
            }]
        }
    });

    // 1. Glass railing wall 20mm (explicit thickness_mm=20 AND via system_types=20) at 11mm clearance from window:
    //    Window outer face at Y=+50; 11mm gap -> glass inner face at Y=+61, centerline at Y=+71 (Y=[61..81]).
    //    Before fix: 20mm was rejected (< 30mm) -> defaulted to 200mm (Y=[-29..+171]) -> 79mm false critical clash!
    let ir_clear = json!({
        "schema_version": "0.3",
        "units": "mm",
        "system_types": [
            { "kind": "wall", "name": "GlassGuard", "thickness_mm": 20.0 },
            { "kind": "ceiling", "name": "GypsumBoard", "layers": [{ "function": "finish", "material": "Gypsum", "thickness_mm": 12.0 }] }
        ],
        "family_definitions": [win_def],
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 0.0 },
            { "sync_key": "win/1", "kind": "family_instance", "family_ref": "fam/win", "type_ref": "Std", "level": "L1", "location": [1500.0, 0.0, 900.0] },
            // Explicit thickness_mm: 20
            { "sync_key": "wall/glass_explicit", "kind": "wall", "level": "L1", "thickness_mm": 20.0, "height": 1200.0, "curve": { "type": "line", "start": [500.0, 71.0, 900.0], "end": [2500.0, 71.0, 900.0] } },
            // From system_types (no thickness_mm on element, no digits in type_name)
            { "sync_key": "wall/glass_systype", "kind": "wall", "level": "L1", "type_name": "GlassGuard", "height": 1200.0, "curve": { "type": "line", "start": [500.0, -71.0, 900.0], "end": [2500.0, -71.0, 900.0] } },
            // 12mm ceiling from system_types at Z=2800 (occupies [2788..2800]); pipe at Z=2750, diam 50 (top at 2775 -> 13mm clear!)
            {
                "sync_key": "ceil/12mm",
                "kind": "ceiling",
                "level": "L1",
                "offset": 2800.0,
                "type_name": "GypsumBoard",
                "boundary": [
                    { "type": "line", "start": [0, 2000, 2800], "end": [4000, 2000, 2800] },
                    { "type": "line", "start": [4000, 2000, 2800], "end": [4000, 5000, 2800] },
                    { "type": "line", "start": [4000, 5000, 2800], "end": [0, 5000, 2800] },
                    { "type": "line", "start": [0, 5000, 2800], "end": [0, 2000, 2800] }
                ]
            },
            { "sync_key": "pipe/below_ceil", "kind": "pipe", "level": "L1", "diameter_mm": 50.0, "curve": { "type": "line", "start": [500.0, 3500.0, 2750.0], "end": [3500.0, 3500.0, 2750.0] } }
        ]
    });
    let res_clear = bodies_from_ir_with_diagnostics(&ir_clear, "test", None, None);
    let rep_clear = run_clash_detection(&res_clear.bodies, &ClashMatrixConfig::default());
    assert!(
        rep_clear.clashes.is_empty(),
        "20mm glass walls at 11mm clearance and 12mm ceiling at 13mm clearance must have 0 clashes: {:?}",
        rep_clear.clashes
    );
    assert!(
        res_clear.warnings.is_empty(),
        "explicit / system_types thicknesses must not emit default-thickness warnings: {:?}",
        res_clear.warnings
    );

    // 2. Same 20mm wall REALLY overlapping window by 10mm (centerline Y=+50 -> inner face Y=+40 vs window Y=+50) -> 1 clash!
    //    AND wall with NO thickness anywhere -> emits default-thickness warning containing its sync_key!
    let ir_hit = json!({
        "schema_version": "0.3",
        "units": "mm",
        "family_definitions": [win_def],
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 0.0 },
            { "sync_key": "win/1", "kind": "family_instance", "family_ref": "fam/win", "type_ref": "Std", "level": "L1", "location": [1500.0, 0.0, 900.0] },
            { "sync_key": "wall/glass_hit", "kind": "wall", "level": "L1", "thickness_mm": 20.0, "height": 1200.0, "curve": { "type": "line", "start": [500.0, 50.0, 900.0], "end": [2500.0, 50.0, 900.0] } },
            { "sync_key": "wall/no_thick_default", "kind": "wall", "level": "L1", "type_name": "UnknownWall", "height": 3000.0, "curve": { "type": "line", "start": [0.0, 10000.0, 0.0], "end": [3000.0, 10000.0, 0.0] } }
        ]
    });
    let res_hit = bodies_from_ir_with_diagnostics(&ir_hit, "test", None, None);
    let rep_hit = run_clash_detection(&res_hit.bodies, &ClashMatrixConfig::default());
    assert_eq!(rep_hit.clashes.len(), 1, "20mm wall piercing window by 10mm must yield 1 clash: {:?}", rep_hit.clashes);
    assert!(
        res_hit.warnings.iter().any(|w| w.contains("wall/no_thick_default")),
        "expected default-thickness warning mentioning wall/no_thick_default, got {:?}",
        res_hit.warnings
    );
}
