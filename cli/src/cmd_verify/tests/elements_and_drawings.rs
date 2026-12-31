use super::super::compare::ExpectedGeom;
use super::super::expected_geom::build_expected_element;
use super::*;
use bimmux_geom::{
    build_property_line_mesh, build_toposolid_mesh, extruded_polygon_prism_with_holes,
    mesh_signed_volume, IrV03Context,
};
use serde_json::{json, Value};
use std::collections::HashMap;

#[test]
fn sloped_toposolid_with_hole_verifies_exact_bbox_and_volume() {
    let ir = json!({
        "schema_version": "0.3",
        "units": "mm",
        "system_types": [
            {
                "kind": "toposolid",
                "name": "Lawn",
                "thickness_mm": 200.0,
                "layers": [
                    { "function": "structure", "material": "Grass", "thickness_mm": 200.0 }
                ]
            }
        ],
        "elements": [
            { "kind": "level", "sync_key": "lvl/1", "name": "Level 1", "elevation": 0.0 },
            {
                "kind": "toposolid",
                "sync_key": "site/terrain",
                "level": "Level 1",
                "type_name": "Lawn",
                "boundary": [
                    { "type": "line", "start": [0.0, 0.0, 0.0], "end": [10000.0, 0.0, 0.0] },
                    { "type": "line", "start": [10000.0, 0.0, 0.0], "end": [10000.0, 8000.0, 0.0] },
                    { "type": "line", "start": [10000.0, 8000.0, 0.0], "end": [0.0, 8000.0, 0.0] },
                    { "type": "line", "start": [0.0, 8000.0, 0.0], "end": [0.0, 0.0, 0.0] }
                ],
                "openings": [
                    {
                        "boundary": [
                            { "type": "line", "start": [4000.0, 3000.0, 0.0], "end": [6000.0, 3000.0, 0.0] },
                            { "type": "line", "start": [6000.0, 3000.0, 0.0], "end": [6000.0, 5000.0, 0.0] },
                            { "type": "line", "start": [6000.0, 5000.0, 0.0], "end": [4000.0, 5000.0, 0.0] },
                            { "type": "line", "start": [4000.0, 5000.0, 0.0], "end": [4000.0, 3000.0, 0.0] }
                        ]
                    }
                ],
                "points": [
                    [0.0, 0.0, -1000.0],
                    [0.0, 8000.0, -1000.0],
                    [10000.0, 0.0, 0.0],
                    [10000.0, 8000.0, 0.0],
                    [4000.0, 3000.0, -600.0],
                    [6000.0, 3000.0, -400.0],
                    [6000.0, 5000.0, -400.0],
                    [4000.0, 5000.0, -600.0]
                ]
            }
        ]
    });

    let outer = vec![[0.0, 0.0], [10000.0, 0.0], [10000.0, 8000.0], [0.0, 8000.0]];
    let hole = vec![[4000.0, 3000.0], [6000.0, 3000.0], [6000.0, 5000.0], [4000.0, 5000.0]];
    let sloped_mesh = build_toposolid_mesh(
        &outer,
        std::slice::from_ref(&hole),
        &ir["elements"][1],
        1.0,
        0.0,
        200.0,
    )
    .expect("sloped toposolid mesh");
    let lvl_snap = RevitElementSnapshot {
        sync_key: "lvl/1".to_string(),
        element_id: 800,
        kind: "level".to_string(),
        ..Default::default()
    };
    let sloped_snap = RevitVerifySnapshot {
        document: "TerrainDoc".to_string(),
        elements: vec![
            lvl_snap.clone(),
            raw_mesh_to_revit_element(
                "site/terrain",
                801,
                "toposolid",
                &sloped_mesh,
                [0.0; 3],
                &["Grass"],
            ),
        ],
        ..Default::default()
    };

    let rep = verify_ir_against_revit(&ir, &sloped_snap, &VerifyOptions::default());
    assert!(rep.passed, "sloped terrain verify should pass: {:?}", rep);
    assert_eq!(rep.summary.matched_ok, 1);
    assert_eq!(rep.summary.volume_compared, 1);
    assert_eq!(rep.summary.materials_compared, 1);
    assert_eq!(rep.summary.materials_mismatch, 0);

    // Verify that a flat prism snapshot at -200..0 fails bbox verification against the sloped IR.
    let flat_mesh =
        extruded_polygon_prism_with_holes(&outer, std::slice::from_ref(&hole), -200.0, 0.0)
            .unwrap();
    let flat_snap = RevitVerifySnapshot {
        document: "TerrainDoc".to_string(),
        elements: vec![
            lvl_snap,
            raw_mesh_to_revit_element(
                "site/terrain",
                801,
                "toposolid",
                &flat_mesh,
                [0.0; 3],
                &["Grass"],
            ),
        ],
        ..Default::default()
    };
    let flat_rep = verify_ir_against_revit(&ir, &flat_snap, &VerifyOptions::default());
    assert!(!flat_rep.passed, "flat prism must not match sloped terrain");
    assert_eq!(flat_rep.summary.differing, 1);
}

#[test]
fn site_boundary_is_compared_by_position_and_reported_when_missing() {
    let ir = json!({
        "schema_version": "0.3", "units": "mm", "source": { "id": "sample" },
        "elements": [{ "sync_key": "site/plot", "kind": "property_line", "height": 1000.0,
            "boundary": [[0.0, 0.0, 0.0], [9000.0, 0.0, 300.0], [9000.0, 6000.0, 500.0], [0.0, 6000.0, 200.0]] }]
    });
    let mesh = build_property_line_mesh(&ir["elements"][0], 1.0).unwrap();
    let check = |elements: Vec<RevitElementSnapshot>| {
        let snap = RevitVerifySnapshot { document: "Site".to_string(), elements, ..Default::default() };
        verify_ir_against_revit(&ir, &snap, &VerifyOptions::default())
    };
    let same = check(vec![raw_mesh_to_revit_element("site/plot", 7, "property_line", &mesh, [0.0; 3], &[])]);
    assert!(same.passed, "{same:?}");
    assert_eq!((same.summary.matched_ok, same.summary.volume_compared), (1, 0));

    let mut low = mesh.clone();
    low.0.iter_mut().for_each(|p| p[2] -= 50.0);
    let moved = check(vec![raw_mesh_to_revit_element("site/plot", 7, "property_line", &low, [0.0; 3], &[])]);
    assert_eq!(moved.differing[0].reasons, ["bbox"]);
    assert_eq!(check(Vec::new()).summary.missing_in_revit, 1);
}

#[test]
fn railing_is_compared_with_the_geometry_and_materials_of_its_type() {
    let ir = json!({
        "schema_version": "0.3", "units": "mm", "source": { "id": "sample" },
        "system_types": [{ "kind": "railing", "name": "Picket 900", "railing": {
            "height_mm": 900.0,
            "rails": [{ "name": "Top Rail", "width_mm": 60.0, "depth_mm": 40.0, "height_mm": 900.0, "material": "Steel" }],
            "posts": [{ "name": "Post", "kind": "post", "width_mm": 50.0, "depth_mm": 50.0, "spacing_mm": 1000.0,
                        "top_rail": "Top Rail", "material": "Oak" }]
        }}],
        "elements": [{ "sync_key": "rail/1", "kind": "railing", "type_name": "Picket 900",
            "path": [{ "type": "line", "start": [0.0, 0.0, 0.0], "end": [3000.0, 0.0, 0.0] }] }]
    });
    let ctx = IrV03Context::from_doc(&ir, 1.0, &HashMap::new());
    let el = &ir["elements"][0];
    let geom = build_expected_element(
        el,
        "rail/1",
        "railing",
        1.0,
        &HashMap::new(),
        &ctx,
        &HashMap::new(),
        &HashMap::new(),
    );
    let ExpectedGeom::Comparable { parts, expected_materials, .. } = geom else {
        panic!("a typed railing must be compared");
    };
    let zs = || parts.iter().flat_map(|m| m.0.iter().map(|v| v[2]));
    assert!((zs().fold(f64::MIN, f64::max) - 900.0).abs() < 1e-6);
    assert!(zs().fold(f64::MAX, f64::min).abs() < 1e-6);
    // Rail 60x40x3000 and four posts 50x50 up to the bottom of the rail.
    let volume: f64 = parts.iter().map(|m| mesh_signed_volume(m).abs()).sum();
    assert!((volume - (7_200_000.0 + 4.0 * 50.0 * 50.0 * 860.0)).abs() < 1_000.0, "{volume}");
    assert_eq!(expected_materials, ["Oak", "Steel"]);
}

#[test]
fn v04_verify_reports_drawings_not_verified_without_missing_3d_solids() {
    let ir_v04 = json!({
        "schema_version": "0.4",
        "units": "mm",
        "annotation_types": [{ "kind": "text", "name": "Note 2.5", "size_mm": 2.5 }],
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 }
        ],
        "drawings": {
            "complete": true,
            "views": [
                { "sync_key": "view/p1", "kind": "floor_plan", "name": "Level 1", "level": "Level 1", "primary": true },
                { "sync_key": "view/s1", "kind": "section", "name": "A", "line": { "start": [0.0, 0.0], "end": [5000.0, 0.0] } }
            ],
            "items": [
                { "sync_key": "item/n1", "kind": "text_note", "view_key": "view/p1", "at": [100.0, 200.0], "text": "Hi", "type_name": "Note 2.5" }
            ]
        }
    });
    let snap = RevitVerifySnapshot {
        document: "DrawingsDoc".to_string(),
        elements: vec![RevitElementSnapshot {
            sync_key: "lvl/1".to_string(),
            element_id: 101,
            kind: "level".to_string(),
            ..Default::default()
        }],
        ..Default::default()
    };

    let rep = verify_ir_against_revit(&ir_v04, &snap, &VerifyOptions::default());
    assert!(rep.passed, "drawings must not fail 3D verification: {:?}", rep);
    assert_eq!(rep.summary.missing_in_revit, 0);
    assert_eq!(
        rep.drawings,
        Some(DrawingsVerifyStatus {
            views: 2,
            items: 1,
            status: "not_verified".to_string(),
        })
    );
    let serialized = serde_json::to_value(&rep).unwrap();
    assert_eq!(
        serialized["drawings"],
        json!({ "views": 2, "items": 1, "status": "not_verified" })
    );

    // v0.3 doc without drawings omits the drawings key completely
    let ir_v03 = json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 }
        ]
    });
    let rep03 = verify_ir_against_revit(&ir_v03, &snap, &VerifyOptions::default());
    assert!(rep03.drawings.is_none());
    assert!(serde_json::to_value(&rep03).unwrap().get("drawings").is_none());
}

#[test]
fn arc213_room_separator_is_non_solid_and_verified_by_presence() {
    let ir = json!({
        "schema_version": "0.3",
        "units": "mm",
        "source": { "id": "sample" },
        "elements": [
            { "sync_key": "level/L1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            {
                "sync_key": "sep/1",
                "kind": "room_separator",
                "level": "Level 1",
                "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [3000.0, 0.0, 0.0] }
            }
        ]
    });

    let lvl_snap = RevitElementSnapshot {
        sync_key: "level/L1".to_string(),
        element_id: 1,
        kind: "level".to_string(),
        has_geometry: false,
        ..Default::default()
    };
    let sep_snap = RevitElementSnapshot {
        sync_key: "sep/1".to_string(),
        element_id: 2,
        kind: "room_separator".to_string(),
        has_geometry: false,
        ..Default::default()
    };

    let present_snap = RevitVerifySnapshot {
        document: "SepDoc".to_string(),
        elements: vec![lvl_snap.clone(), sep_snap],
        ..Default::default()
    };
    let rep_ok = verify_ir_against_revit(&ir, &present_snap, &VerifyOptions::default());
    assert!(rep_ok.passed, "tracked non-solid room_separator must pass verify: {:?}", rep_ok);
    assert!(rep_ok.differing.is_empty());
    assert_eq!(rep_ok.summary.missing_in_revit, 0);

    let missing_snap = RevitVerifySnapshot {
        document: "SepDoc".to_string(),
        elements: vec![lvl_snap],
        ..Default::default()
    };
    let rep_missing = verify_ir_against_revit(&ir, &missing_snap, &VerifyOptions::default());
    assert!(!rep_missing.passed);
    assert_eq!(rep_missing.summary.missing_in_revit, 1);
}

#[test]
fn cli_parses_verify_drawings_standalone_and_with_ir() {
    use crate::cli_args::{command_name, Cli, Commands};
    use clap::Parser;

    let cli_standalone = Cli::try_parse_from([
        "bimmux",
        "--target",
        "2026",
        "--doc",
        "SampleModel",
        "verify",
        "--drawings",
        "--json",
    ])
    .unwrap();
    assert!(cli_standalone.json);
    assert_eq!(cli_standalone.target.as_deref(), Some("2026"));
    assert_eq!(cli_standalone.doc.as_deref(), Some("SampleModel"));
    assert_eq!(command_name(&cli_standalone.command), "drawing_qa");
    match cli_standalone.command {
        Commands::Verify(ref v) => {
            assert!(v.drawings);
            assert!(v.input.is_none());
            assert!(v.origin.is_none());
        }
        _ => panic!("expected Commands::Verify"),
    }

    let cli_combined = Cli::try_parse_from([
        "bimmux",
        "verify",
        "--drawings",
        "--origin",
        "internal",
        "model.ir.json",
    ])
    .unwrap();
    assert_eq!(command_name(&cli_combined.command), "verify");
    match cli_combined.command {
        Commands::Verify(ref v) => {
            assert!(v.drawings);
            assert_eq!(v.input.as_deref(), Some(std::path::Path::new("model.ir.json")));
            assert_eq!(v.origin.as_deref(), Some("internal"));
        }
        _ => panic!("expected Commands::Verify"),
    }
}

#[test]
fn drawing_qa_parse_exit_codes_and_formatting_cover_pass_warn_and_error() {
    // 1. Clean pass
    let pass_payload = json!({
        "ok": true,
        "passed": true,
        "document": "SampleHouse",
        "summary": {
            "errors": 0,
            "warnings": 0,
            "sheets_checked": 2,
            "views_checked": 5
        },
        "findings": [],
        "door_hinges": [
            {
                "sync_key": "door/D01",
                "element_id": 1001,
                "level": "Level 1",
                "host_wall_sync_key": "wall/W01",
                "hinge_xy_mm": [1200.0, 0.0],
                "hinge_side": "start"
            }
        ]
    });
    let pass_rep = parse_drawing_qa_result(&pass_payload).unwrap();
    assert!(pass_rep.passed);
    assert_eq!(drawing_qa_exit_code(&pass_rep), EXIT_OK);
    let pass_text = format_drawing_qa_human(&pass_rep);
    assert!(pass_text.contains("DRAWING QA PASSED on 'SampleHouse'"));
    assert!(pass_text.contains("sheets=2, views=5, errors=0, warnings=0, door_hinges=1"));
    assert!(pass_text.contains("door_hinges: 1 checked (1 resolved)"));

    // 2. Warnings only -> passes (exit 0), prints R4 warning
    let warn_payload = json!({
        "ok": true,
        "passed": true,
        "document": "SampleHouse",
        "summary": {
            "errors": 0,
            "warnings": 1,
            "sheets_checked": 1,
            "views_checked": 3
        },
        "findings": [
            {
                "source": "drawing_qa",
                "rule": "R4",
                "severity": "warning",
                "code": "DRAWING_QA_ANNOTATION_OVERLAP",
                "view_name": "Level 1",
                "sync_key": "item/tag/1",
                "message": "Annotations overlap by 4.20 mm2 in view 'Level 1'."
            }
        ],
        "door_hinges": []
    });
    let warn_rep = parse_drawing_qa_result(&warn_payload).unwrap();
    assert!(warn_rep.passed);
    assert_eq!(warn_rep.summary.warnings, 1);
    assert_eq!(drawing_qa_exit_code(&warn_rep), EXIT_OK);
    let warn_text = format_drawing_qa_human(&warn_rep);
    assert!(warn_text.contains("DRAWING QA PASSED"));
    assert!(warn_text.contains("[WARNING] R4 DRAWING_QA_ANNOTATION_OVERLAP"));

    // 3. Errors -> fails (exit 2), prints R1 error
    let err_payload = json!({
        "ok": true,
        "passed": false,
        "document": "SampleHouse",
        "summary": {
            "errors": 1,
            "warnings": 0,
            "sheets_checked": 1,
            "views_checked": 2
        },
        "findings": [
            {
                "source": "drawing_qa",
                "rule": "R1",
                "severity": "error",
                "code": "DRAWING_QA_VIEWPORT_OUT_OF_SHEET",
                "sheet_number": "A-101",
                "sync_key": "item/vp/1",
                "message": "Viewport extends outside sheet 'A-101'."
            }
        ],
        "door_hinges": []
    });
    let err_rep = parse_drawing_qa_result(&err_payload).unwrap();
    assert!(!err_rep.passed);
    assert_eq!(err_rep.summary.errors, 1);
    assert_eq!(drawing_qa_exit_code(&err_rep), EXIT_VALIDATION_OR_DIFF);
    let err_text = format_drawing_qa_human(&err_rep);
    assert!(err_text.contains("DRAWING QA FAILED"));
    assert!(err_text.contains("[ERROR] R1 DRAWING_QA_VIEWPORT_OUT_OF_SHEET"));
    assert!(err_text.contains("sheet=A-101"));

    // 4. Fail-closed when summary.errors > 0 even if raw passed==true
    let inconsistent_a = json!({
        "ok": true,
        "passed": true,
        "document": "SampleHouse",
        "summary": { "errors": 1, "warnings": 0, "sheets_checked": 1, "views_checked": 1 },
        "findings": [],
        "door_hinges": []
    });
    let rep_a = parse_drawing_qa_result(&inconsistent_a).unwrap();
    assert!(!rep_a.passed);
    assert_eq!(drawing_qa_exit_code(&rep_a), EXIT_VALIDATION_OR_DIFF);

    // 5. Fail-closed when passed==false even if summary.errors == 0
    let inconsistent_b = json!({
        "ok": true,
        "passed": false,
        "document": "SampleHouse",
        "summary": { "errors": 0, "warnings": 0, "sheets_checked": 1, "views_checked": 1 },
        "findings": [],
        "door_hinges": []
    });
    let rep_b = parse_drawing_qa_result(&inconsistent_b).unwrap();
    assert!(!rep_b.passed);
    assert_eq!(drawing_qa_exit_code(&rep_b), EXIT_VALIDATION_OR_DIFF);
}

#[test]
fn drawing_qa_attach_updates_verify_report_and_extracts_expected_tags() {
    let ir_v04 = json!({
        "schema_version": "0.4",
        "units": "mm",
        "coord_system": { "origin": "survey" },
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 }
        ],
        "drawings": {
            "complete": true,
            "views": [
                { "sync_key": "view/p1", "kind": "floor_plan", "name": "Level 1", "level": "Level 1", "primary": true }
            ],
            "items": [
                { "sync_key": "item/tag/D1", "kind": "tag", "view_key": "view/p1", "target_key": "door/D1", "at": [100.0, 200.0], "measured_text": "D-01" },
                { "sync_key": "item/note/1", "kind": "text_note", "view_key": "view/p1", "at": [0.0, 0.0], "text": "Note", "type_name": "Note 2.5" }
            ]
        }
    });

    let tags = extract_expected_tags_from_ir(&ir_v04);
    assert_eq!(tags.len(), 1);
    assert_eq!(tags.get("item/tag/D1").and_then(Value::as_str), Some("D-01"));
    assert_eq!(
        resolve_drawing_qa_origin(None, Some(&ir_v04)).unwrap(),
        "survey"
    );
    assert_eq!(
        resolve_drawing_qa_origin(Some("internal"), Some(&ir_v04)).unwrap(),
        "internal"
    );
    assert!(resolve_drawing_qa_origin(Some("bogus"), None).is_err());

    let snap = RevitVerifySnapshot {
        document: "DrawingsDoc".to_string(),
        elements: vec![RevitElementSnapshot {
            sync_key: "lvl/1".to_string(),
            element_id: 101,
            kind: "level".to_string(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let mut rep = verify_ir_against_revit(&ir_v04, &snap, &VerifyOptions::default());
    assert!(rep.passed);
    assert_eq!(rep.drawings.as_ref().unwrap().status, "not_verified");

    let qa_fail = parse_drawing_qa_result(&json!({
        "ok": true,
        "passed": false,
        "document": "DrawingsDoc",
        "summary": { "errors": 1, "warnings": 0, "sheets_checked": 1, "views_checked": 1 },
        "findings": [{ "rule": "R3", "severity": "error", "code": "DRAWING_QA_UNCROPPED_PLACED_PLAN", "message": "Uncropped plan" }],
        "door_hinges": []
    }))
    .unwrap();

    attach_drawing_qa(&mut rep, qa_fail);
    assert!(!rep.passed);
    assert_eq!(rep.drawings.as_ref().unwrap().status, "failed");
    assert!(rep.drawing_qa.is_some());
}

#[test]
fn arc254_verify_warns_when_non_assignable_family_category_falls_back_to_generic_model() {
    let ir = json!({
        "schema_version": "0.3",
        "units": "mm",
        "family_definitions": [
            {
                "key": "sample/Stair_Flight_Fam",
                "name": "Stair_Flight_Fam",
                "category": "OST_Stairs",
                "parametric": {
                    "forms": [{
                        "kind": "box_extrusion",
                        "x0": "0", "x1": "1200",
                        "y0": "0", "y1": "3000",
                        "z0": "0", "z1": "3000"
                    }]
                }
            },
            {
                "key": "sample/Column_Custom",
                "name": "Column_Custom",
                "category": "OST_Columns",
                "parametric": {
                    "forms": [{
                        "kind": "box_extrusion",
                        "x0": "-200", "x1": "200",
                        "y0": "-200", "y1": "200",
                        "z0": "0", "z1": "3000"
                    }]
                }
            }
        ],
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            {
                "sync_key": "stair/custom_1",
                "kind": "family_instance",
                "family_ref": "sample/Stair_Flight_Fam",
                "family_name": "Stair_Flight_Fam",
                "level": "Level 1",
                "location": [0.0, 0.0, 0.0]
            },
            {
                "sync_key": "col/custom_1",
                "kind": "family_instance",
                "family_ref": "sample/Column_Custom",
                "family_name": "Column_Custom",
                "level": "Level 1",
                "location": [5000.0, 0.0, 0.0]
            }
        ]
    });

    let stair_box = bimmux_geom::axis_box([0.0, 0.0, 0.0], [1200.0, 3000.0, 3000.0]);
    let mut stair_snap = raw_mesh_to_revit_element(
        "stair/custom_1",
        901,
        "family_instance",
        &stair_box,
        [0.0; 3],
        &[],
    );
    stair_snap.category = "OST_GenericModel".to_string();

    let col_box = bimmux_geom::axis_box([4800.0, -200.0, 0.0], [5200.0, 200.0, 3000.0]);
    let mut col_snap = raw_mesh_to_revit_element(
        "col/custom_1",
        902,
        "column",
        &col_box,
        [0.0; 3],
        &[],
    );
    col_snap.category = "OST_Columns".to_string();

    let snap = RevitVerifySnapshot {
        document: "CategoryFallbackDoc".to_string(),
        elements: vec![
            RevitElementSnapshot {
                sync_key: "lvl/1".to_string(),
                element_id: 900,
                kind: "level".to_string(),
                ..Default::default()
            },
            stair_snap,
            col_snap,
        ],
        ..Default::default()
    };

    let rep = verify_ir_against_revit(&ir, &snap, &VerifyOptions::default());
    assert!(rep.passed, "geometry matches so verify should still pass: {rep:?}");
    assert_eq!(rep.summary.matched_ok, 2);
    assert_eq!(rep.warnings.len(), 1, "expected 1 category fallback warning: {:?}", rep.warnings);
    let w = &rep.warnings[0];
    assert_eq!(w.code, "FAMILY_CATEGORY_NOT_ASSIGNABLE");
    assert_eq!(w.severity, "warning");
    assert_eq!(w.sync_key, "stair/custom_1");
    assert_eq!(w.family.as_deref(), Some("Stair_Flight_Fam"));
    assert_eq!(w.requested_category.as_deref(), Some("OST_Stairs"));
    assert_eq!(w.actual_category.as_deref(), Some("OST_GenericModel"));
    assert!(w.message.contains("OST_Stairs"));
    assert!(w.message.contains("OST_GenericModel"));
    let rec = w.recommendation.as_deref().unwrap_or("");
    assert!(rec.contains("kind: \"stair\""), "expected native stair suggestion: {rec}");

    // Inline component_family requesting OST_Walls that fell back to OST_GenericModel also warns
    let ir_inline = json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            {
                "sync_key": "comp/wall_box",
                "kind": "component_family",
                "family_name": "Wall_Box_Fam",
                "category": "OST_Walls",
                "level": "Level 1",
                "mesh": {
                    "vertices": [[0,0,0],[1000,0,0],[1000,200,0],[0,200,0],[0,0,2500],[1000,0,2500],[1000,200,2500],[0,200,2500]],
                    "faces": [[0,3,2],[0,2,1],[4,5,6],[4,6,7],[0,1,5],[0,5,4],[1,2,6],[1,6,5],[2,3,7],[2,7,6],[3,0,4],[3,4,7]]
                }
            }
        ]
    });
    let wall_box = bimmux_geom::axis_box([0.0, 0.0, 0.0], [1000.0, 200.0, 2500.0]);
    let mut comp_snap = raw_mesh_to_revit_element(
        "comp/wall_box",
        903,
        "family_instance",
        &wall_box,
        [0.0; 3],
        &[],
    );
    comp_snap.category = "OST_GenericModel".to_string();
    let snap_inline = RevitVerifySnapshot {
        document: "InlineFallbackDoc".to_string(),
        elements: vec![
            RevitElementSnapshot {
                sync_key: "lvl/1".to_string(),
                element_id: 900,
                kind: "level".to_string(),
                ..Default::default()
            },
            comp_snap,
        ],
        ..Default::default()
    };
    let rep_inline = verify_ir_against_revit(&ir_inline, &snap_inline, &VerifyOptions::default());
    assert_eq!(rep_inline.warnings.len(), 1);
    assert_eq!(rep_inline.warnings[0].code, "FAMILY_CATEGORY_NOT_ASSIGNABLE");
    assert_eq!(rep_inline.warnings[0].requested_category.as_deref(), Some("OST_Walls"));
    assert_eq!(rep_inline.warnings[0].actual_category.as_deref(), Some("OST_GenericModel"));
}

