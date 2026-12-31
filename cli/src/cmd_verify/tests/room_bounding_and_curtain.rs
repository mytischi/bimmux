use super::*;
use bimmux_geom::{axis_box, curtain_parts, mesh_signed_volume, IrV03Context};
use serde_json::json;
use std::collections::HashMap;

#[test]
fn arc234_verify_detects_room_bounding_mismatch_and_passes_when_matching() {
    let ir = json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": [
            {
                "sync_key": "wall/non_rb_mismatch",
                "kind": "wall",
                "thickness_mm": 200.0,
                "height": 3000.0,
                "room_bounding": false,
                "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [4000.0, 0.0, 0.0] }
            },
            {
                "sync_key": "wall/non_rb_match",
                "kind": "wall",
                "thickness_mm": 200.0,
                "height": 3000.0,
                "room_bounding": false,
                "curve": { "type": "line", "start": [0.0, 2000.0, 0.0], "end": [4000.0, 2000.0, 0.0] }
            },
            {
                "sync_key": "wall/default_true_match",
                "kind": "wall",
                "thickness_mm": 200.0,
                "height": 3000.0,
                "curve": { "type": "line", "start": [0.0, 4000.0, 0.0], "end": [4000.0, 4000.0, 0.0] }
            },
            {
                "sync_key": "floor/default_true_mismatch",
                "kind": "floor",
                "thickness_mm": 200.0,
                "offset": 0.0,
                "boundary": [
                    { "type": "line", "start": [0.0, 0.0, 0.0], "end": [4000.0, 0.0, 0.0] },
                    { "type": "line", "start": [4000.0, 0.0, 0.0], "end": [4000.0, 3000.0, 0.0] },
                    { "type": "line", "start": [4000.0, 3000.0, 0.0], "end": [0.0, 3000.0, 0.0] },
                    { "type": "line", "start": [0.0, 3000.0, 0.0], "end": [0.0, 0.0, 0.0] }
                ]
            },
            {
                "sync_key": "col/lib_non_rb_mismatch",
                "kind": "column",
                "level": "L1",
                "type_name": "UnknownLibCol",
                "room_bounding": false,
                "base_point": [1000.0, 1000.0, 0.0],
                "height": 3000.0
            }
        ]
    });

    let wall_a_mesh = axis_box([0.0, -100.0, 0.0], [4000.0, 100.0, 3000.0]);
    let wall_b_mesh = axis_box([0.0, 1900.0, 0.0], [4000.0, 2100.0, 3000.0]);
    let wall_c_mesh = axis_box([0.0, 3900.0, 0.0], [4000.0, 4100.0, 3000.0]);
    let floor_mesh = axis_box([0.0, 0.0, -200.0], [4000.0, 3000.0, 0.0]);
    let col_mesh = axis_box([800.0, 800.0, 0.0], [1200.0, 1200.0, 3000.0]);

    let mut r_wall_mismatch = raw_mesh_to_revit_element(
        "wall/non_rb_mismatch",
        501,
        "wall",
        &wall_a_mesh,
        [0.0; 3],
        &[],
    );
    r_wall_mismatch.room_bounding = Some(true); // IR expects false

    let mut r_wall_match = raw_mesh_to_revit_element(
        "wall/non_rb_match",
        502,
        "wall",
        &wall_b_mesh,
        [0.0; 3],
        &[],
    );
    r_wall_match.room_bounding = Some(false); // matches false == false

    let mut r_wall_default = raw_mesh_to_revit_element(
        "wall/default_true_match",
        503,
        "wall",
        &wall_c_mesh,
        [0.0; 3],
        &[],
    );
    r_wall_default.room_bounding = Some(true); // matches default true == true

    let mut r_floor_mismatch = raw_mesh_to_revit_element(
        "floor/default_true_mismatch",
        504,
        "floor",
        &floor_mesh,
        [0.0; 3],
        &[],
    );
    r_floor_mismatch.room_bounding = Some(false); // IR omitted (default true), Revit has false

    let mut r_col_mismatch = raw_mesh_to_revit_element(
        "col/lib_non_rb_mismatch",
        505,
        "column",
        &col_mesh,
        [0.0; 3],
        &[],
    );
    r_col_mismatch.room_bounding = Some(true); // IR expects false even on LibraryUnknown column

    let snap = RevitVerifySnapshot {
        document: "RoomBoundingCheck".into(),
        elements: vec![
            r_wall_mismatch.clone(),
            r_wall_match.clone(),
            r_wall_default.clone(),
            r_floor_mismatch.clone(),
            r_col_mismatch.clone(),
        ],
        ..Default::default()
    };

    let rep = verify_ir_against_revit(&ir, &snap, &VerifyOptions::default());
    assert!(!rep.passed);
    assert_eq!(rep.summary.matched_ok, 2);
    assert_eq!(rep.summary.room_bounding_compared, 5);
    assert_eq!(rep.summary.room_bounding_mismatch, 3);
    assert_eq!(rep.summary.differing, 3);

    let d_wall = rep
        .differing
        .iter()
        .find(|d| d.sync_key == "wall/non_rb_mismatch")
        .expect("wall mismatch");
    assert_eq!(d_wall.reasons, vec!["room_bounding".to_string()]);
    assert_eq!(d_wall.ir_room_bounding, Some(false));
    assert_eq!(d_wall.revit_room_bounding, Some(true));

    let d_floor = rep
        .differing
        .iter()
        .find(|d| d.sync_key == "floor/default_true_mismatch")
        .expect("floor mismatch");
    assert_eq!(d_floor.reasons, vec!["room_bounding".to_string()]);
    assert_eq!(d_floor.ir_room_bounding, Some(true));
    assert_eq!(d_floor.revit_room_bounding, Some(false));

    let d_col = rep
        .differing
        .iter()
        .find(|d| d.sync_key == "col/lib_non_rb_mismatch")
        .expect("column mismatch");
    assert_eq!(d_col.reasons, vec!["room_bounding".to_string()]);
    assert_eq!(d_col.ir_room_bounding, Some(false));
    assert_eq!(d_col.revit_room_bounding, Some(true));

    // Now fix all three flags in the snapshot -> verify passes cleanly!
    r_wall_mismatch.room_bounding = Some(false);
    r_floor_mismatch.room_bounding = Some(true);
    r_col_mismatch.room_bounding = Some(false);
    let snap_ok = RevitVerifySnapshot {
        document: "RoomBoundingCheckOk".into(),
        elements: vec![
            r_wall_mismatch,
            r_wall_match,
            r_wall_default,
            r_floor_mismatch,
            r_col_mismatch,
        ],
        ..Default::default()
    };
    let rep_ok = verify_ir_against_revit(&ir, &snap_ok, &VerifyOptions::default());
    assert!(rep_ok.passed, "matching room_bounding flags must pass: {:?}", rep_ok);
    assert_eq!(rep_ok.summary.matched_ok, 4);
    assert_eq!(rep_ok.summary.room_bounding_compared, 5);
    assert_eq!(rep_ok.summary.room_bounding_mismatch, 0);
    assert!(rep_ok.differing.is_empty());
}

#[test]
fn arc235_verify_curtain_wall_composition_mismatch_and_match() {
    let ir = json!({
        "schema_version": "0.4",
        "units": "mm",
        "system_types": [
            { "kind": "mullion", "name": "M50x120", "width_mm": 50.0, "depth_mm": 120.0, "material": "Aluminum" },
            { "kind": "curtain_panel", "name": "Glazing40", "thickness_mm": 40.0, "material": "Glass" },
            {
                "kind": "wall",
                "name": "Storefront_40",
                "curtain": {
                    "panel": "Glazing40",
                    "mullions": {
                        "left": "M50x120",
                        "right": "M50x120",
                        "bottom": "M50x120",
                        "top": "M50x120",
                        "vertical": "M50x120",
                        "horizontal": "M50x120"
                    }
                }
            }
        ],
        "elements": [
            {
                "sync_key": "cw/facade_1",
                "kind": "wall",
                "type_name": "Storefront_40",
                "height": 3000.0,
                "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [2000.0, 0.0, 0.0] },
                "curtain": {
                    "columns": [1000.0, 1000.0],
                    "rows": [2200.0, 800.0]
                }
            }
        ]
    });

    let lvl_z = HashMap::new();
    let ctx = IrV03Context::from_doc(&ir, 1.0, &lvl_z);
    let hw = &ctx.host_walls["cw/facade_1"];
    let cparts = curtain_parts(&ir["elements"][0], &ctx.curtain, 1.0).unwrap();
    let mut verts = Vec::new();
    let mut indices = Vec::new();
    let mut vol = 0.0;
    for part in cparts {
        let m = part.mesh(hw.p0, hw.dir_xy);
        let base = (verts.len() / 3) as u32;
        for &[x, y, z] in &m.0 {
            verts.extend_from_slice(&[x, y, z]);
        }
        for &[a, b, c] in &m.1 {
            indices.extend_from_slice(&[base + a, base + b, base + c]);
        }
        vol += mesh_signed_volume(&m).abs();
    }

    // Case 1: Live Revit wall type is missing mullions and uses 25 mm glass -> verify MUST fail!
    let mismatched_snap = RevitVerifySnapshot {
        document: "CurtainMismatchDoc".to_string(),
        elements: vec![RevitElementSnapshot {
            sync_key: "cw/facade_1".to_string(),
            element_id: 701,
            kind: "wall".to_string(),
            type_name: "Storefront_40".to_string(),
            has_geometry: true,
            is_curtain_wall: true,
            curtain_type_info: Some(CurtainTypeInfoSnapshot {
                type_name: "Storefront_40".to_string(),
                panel_type: Some("Glazed".to_string()),
                panel_thickness_mm: Some(25.0),
                v_interior_mullion: None,
                v_border1_mullion: None,
                v_border2_mullion: None,
                h_interior_mullion: None,
                h_border1_mullion: None,
                h_border2_mullion: None,
                ..Default::default()
            }),
            solid_volume_mm3: Some(vol),
            materials: vec!["Aluminum".to_string(), "Glass".to_string()],
            vertices: verts.clone(),
            indices: indices.clone(),
            ..Default::default()
        }],
        ..Default::default()
    };

    let rep_fail = verify_ir_against_revit(&ir, &mismatched_snap, &VerifyOptions::default());
    assert!(!rep_fail.passed, "mismatched curtain type composition must fail verify");
    assert_eq!(rep_fail.differing.len(), 1);
    let diff = &rep_fail.differing[0];
    assert!(diff.reasons.iter().any(|r| r == "curtain_type"));
    let joined = diff.curtain_type_mismatches.join(" | ");
    assert!(joined.contains("v_interior_mullion"), "expected v_interior mismatch: {joined}");
    assert!(joined.contains("h_interior_mullion"), "expected h_interior mismatch: {joined}");
    assert!(joined.contains("panel_type: expected 'Glazing40', got 'Glazed'"), "expected panel_type mismatch: {joined}");
    assert!(joined.contains("panel_thickness_mm: expected 40.0 mm, got 25.0 mm"), "expected thickness mismatch: {joined}");

    // Case 2: Live Revit wall type matches mullions, panel type (with family prefix), and 40 mm thickness -> PASS!
    let matching_snap = RevitVerifySnapshot {
        document: "CurtainMatchDoc".to_string(),
        elements: vec![RevitElementSnapshot {
            sync_key: "cw/facade_1".to_string(),
            element_id: 701,
            kind: "wall".to_string(),
            type_name: "Storefront_40".to_string(),
            has_geometry: true,
            is_curtain_wall: true,
            curtain_type_info: Some(CurtainTypeInfoSnapshot {
                type_name: "Storefront_40".to_string(),
                panel_type: Some("System Panel: Glazing40".to_string()),
                panel_thickness_mm: Some(40.2), // within 1.0 mm tolerance
                v_interior_mullion: Some("M50x120".to_string()),
                v_border1_mullion: Some("M50x120".to_string()),
                v_border2_mullion: Some("M50x120".to_string()),
                h_interior_mullion: Some("M50x120".to_string()),
                h_border1_mullion: Some("M50x120".to_string()),
                h_border2_mullion: Some("M50x120".to_string()),
                ..Default::default()
            }),
            solid_volume_mm3: Some(vol),
            materials: vec!["Aluminum".to_string(), "Glass".to_string()],
            vertices: verts,
            indices,
            ..Default::default()
        }],
        ..Default::default()
    };

    let rep_ok = verify_ir_against_revit(&ir, &matching_snap, &VerifyOptions::default());
    assert!(rep_ok.passed, "matching curtain type composition must pass verify: {:?}", rep_ok);
    assert_eq!(rep_ok.summary.matched_ok, 1);
    assert!(rep_ok.differing.is_empty());

    // Case 3: `kind: "curtain_wall"` (LibraryUnknown path) STILL flags curtain_type mismatch!
    let ir_no_grid = json!({
        "schema_version": "0.4",
        "units": "mm",
        "system_types": [
            { "kind": "curtain_panel", "name": "Glazing40", "thickness_mm": 40.0 },
            {
                "kind": "wall",
                "name": "Storefront_40",
                "curtain": {
                    "panel": "Glazing40",
                    "mullions": { "vertical": "M50x120" }
                }
            }
        ],
        "elements": [
            {
                "sync_key": "cw/no_grid",
                "kind": "curtain_wall",
                "type_name": "Storefront_40",
                "height": 3000.0,
                "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [2000.0, 0.0, 0.0] }
            }
        ]
    });
    let box_mesh = axis_box([0.0, -50.0, 0.0], [2000.0, 50.0, 3000.0]);
    let mut no_grid_el = raw_mesh_to_revit_element("cw/no_grid", 702, "wall", &box_mesh, [0.0; 3], &[]);
    no_grid_el.type_name = "Storefront_40".to_string();
    no_grid_el.is_curtain_wall = true;
    no_grid_el.curtain_type_info = Some(CurtainTypeInfoSnapshot {
        type_name: "Storefront_40".to_string(),
        panel_type: Some("Glazed".to_string()),
        panel_thickness_mm: Some(25.0),
        ..Default::default()
    });
    let no_grid_snap = RevitVerifySnapshot {
        document: "CurtainNoGrid".to_string(),
        elements: vec![no_grid_el],
        ..Default::default()
    };
    let rep_no_grid = verify_ir_against_revit(&ir_no_grid, &no_grid_snap, &VerifyOptions::default());
    assert!(!rep_no_grid.passed, "curtain_wall must fail on mismatched curtain_type_info");
    assert_eq!(rep_no_grid.differing.len(), 1);
    assert_eq!(rep_no_grid.differing[0].reasons, vec!["curtain_type".to_string()]);
}

#[test]
fn verify_checks_curtain_mullion_and_panel_counts_by_type() {
    let ir = json!({
        "schema_version": "0.4",
        "units": "mm",
        "system_types": [
            { "kind": "mullion", "name": "Mullion_Rect_50x150", "width_mm": 50.0, "depth_mm": 150.0 },
            { "kind": "mullion", "name": "Mullion_Corner_L", "width_mm": 120.0, "depth_mm": 150.0 },
            { "kind": "curtain_panel", "name": "Panel_Glass", "thickness_mm": 24.0 },
            {
                "kind": "wall",
                "name": "CW_Standard",
                "curtain": {
                    "panel": "Panel_Glass",
                    "mullions": {
                        "left": "Mullion_Rect_50x150",
                        "right": "Mullion_Rect_50x150",
                        "bottom": "Mullion_Rect_50x150",
                        "top": "Mullion_Rect_50x150",
                        "vertical": "Mullion_Rect_50x150",
                        "horizontal": "Mullion_Rect_50x150"
                    }
                }
            }
        ],
        "elements": [
            {
                "sync_key": "cw/counts",
                "kind": "wall",
                "type_name": "CW_Standard",
                "height": 3000.0,
                "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [2000.0, 0.0, 0.0] },
                "curtain": {
                    "columns": [1000.0, 1000.0],
                    "rows": [1500.0, 1500.0],
                    "mullion_types": [
                        { "column": 0, "row": 0, "side": "left", "type": "Mullion_Corner_L" }
                    ],
                    "removed_grid_segments": [
                        { "axis": "v", "line_index": 0, "segment_index": 0 }
                    ]
                }
            }
        ]
    });

    let v03_ctx = IrV03Context::from_doc(&ir, 1.0, &HashMap::new());
    let cw_el = &ir["elements"][0];
    let boxes = curtain_parts(cw_el, &v03_ctx.curtain, 1.0).unwrap();
    let mut combined_verts = Vec::new();
    let mut combined_tris = Vec::new();
    for part in boxes {
        let (v, t) = part.mesh([0.0, 0.0, 0.0], [1.0, 0.0]);
        let base = combined_verts.len() as u32;
        combined_verts.extend(v);
        combined_tris.extend(t.into_iter().map(|[a, b, c]| [a + base, b + base, c + base]));
    }
    let combined = (combined_verts, combined_tris);

    // Case 1: Matching counts pass.
    let mut el_ok = raw_mesh_to_revit_element("cw/counts", 801, "wall", &combined, [0.0; 3], &[]);
    el_ok.type_name = "CW_Standard".to_string();
    el_ok.is_curtain_wall = true;
    el_ok.curtain_type_info = Some(CurtainTypeInfoSnapshot {
        type_name: "CW_Standard".to_string(),
        panel_type: Some("System Panel: Panel_Glass".to_string()),
        panel_thickness_mm: Some(24.0),
        v_interior_mullion: Some("Mullion_Rect_50x150".to_string()),
        v_border1_mullion: Some("Mullion_Rect_50x150".to_string()),
        v_border2_mullion: Some("Mullion_Rect_50x150".to_string()),
        h_interior_mullion: Some("Mullion_Rect_50x150".to_string()),
        h_border1_mullion: Some("Mullion_Rect_50x150".to_string()),
        h_border2_mullion: Some("Mullion_Rect_50x150".to_string()),
        has_part_counts: true,
        mullion_counts_by_type: HashMap::from([
            ("Mullion_Corner_L".to_string(), 1),
            ("Mullion_Rect_50x150".to_string(), 10),
        ]),
        panel_counts_by_type: HashMap::from([("System Panel: Panel_Glass".to_string(), 3)]),
    });
    let snap_ok = RevitVerifySnapshot {
        document: "CurtainCountsOk".to_string(),
        elements: vec![el_ok.clone()],
        ..Default::default()
    };
    let rep_ok = verify_ir_against_revit(&ir, &snap_ok, &VerifyOptions::default());
    assert!(rep_ok.passed, "matching curtain counts must pass: {:?}", rep_ok);

    // Case 2: Missing corner mullion override and unmerged panels fail with concrete count diffs.
    let mut el_bad = el_ok;
    el_bad.curtain_type_info = Some(CurtainTypeInfoSnapshot {
        type_name: "CW_Standard".to_string(),
        panel_type: Some("System Panel: Panel_Glass".to_string()),
        panel_thickness_mm: Some(24.0),
        v_interior_mullion: Some("Mullion_Rect_50x150".to_string()),
        v_border1_mullion: Some("Mullion_Rect_50x150".to_string()),
        v_border2_mullion: Some("Mullion_Rect_50x150".to_string()),
        h_interior_mullion: Some("Mullion_Rect_50x150".to_string()),
        h_border1_mullion: Some("Mullion_Rect_50x150".to_string()),
        h_border2_mullion: Some("Mullion_Rect_50x150".to_string()),
        has_part_counts: true,
        mullion_counts_by_type: HashMap::from([("Mullion_Rect_50x150".to_string(), 12)]),
        panel_counts_by_type: HashMap::from([("System Panel: Panel_Glass".to_string(), 4)]),
    });
    let snap_bad = RevitVerifySnapshot {
        document: "CurtainCountsBad".to_string(),
        elements: vec![el_bad],
        ..Default::default()
    };
    let rep_bad = verify_ir_against_revit(&ir, &snap_bad, &VerifyOptions::default());
    assert!(!rep_bad.passed, "mismatched curtain part counts must fail");
    assert_eq!(rep_bad.differing.len(), 1);
    assert!(rep_bad.differing[0].reasons.contains(&"curtain_type".to_string()));
    let joined = rep_bad.differing[0].curtain_type_mismatches.join(" | ");
    assert!(joined.contains("mullion_count['Mullion_Corner_L']: expected 1, got 0"), "{joined}");
    assert!(joined.contains("mullion_count['Mullion_Rect_50x150']: expected 10, got 12"), "{joined}");
    assert!(joined.contains("panel_count['Panel_Glass']: expected 3, got 4"), "{joined}");
}

#[test]
fn verify_skips_omitted_curtain_type_specs_and_normalizes_empty_panel_alias() {
    // Case 1: system_types[].curtain omits `panel` -> must NOT fail on panel_count['Glazed'].
    let ir_no_panel = json!({
        "schema_version": "0.4",
        "units": "mm",
        "system_types": [
            { "kind": "mullion", "name": "Mullion_Rect_50x150", "width_mm": 50.0, "depth_mm": 150.0 },
            {
                "kind": "wall",
                "name": "CW_NoPanel",
                "curtain": {
                    "mullions": {
                        "left": "Mullion_Rect_50x150",
                        "right": "Mullion_Rect_50x150",
                        "bottom": "Mullion_Rect_50x150",
                        "top": "Mullion_Rect_50x150"
                    }
                }
            }
        ],
        "elements": [
            {
                "sync_key": "cw/no_panel",
                "kind": "wall",
                "type_name": "CW_NoPanel",
                "height": 3000.0,
                "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [1000.0, 0.0, 0.0] },
                "curtain": { "columns": [1000.0], "rows": [3000.0] }
            }
        ]
    });
    let ctx1 = IrV03Context::from_doc(&ir_no_panel, 1.0, &HashMap::new());
    let boxes1 = curtain_parts(&ir_no_panel["elements"][0], &ctx1.curtain, 1.0).unwrap();
    let (mut v1, mut t1) = (Vec::new(), Vec::new());
    for part in boxes1 {
        let (pv, pt) = part.mesh([0.0, 0.0, 0.0], [1.0, 0.0]);
        let base = v1.len() as u32;
        v1.extend(pv);
        t1.extend(pt.into_iter().map(|[a, b, c]| [a + base, b + base, c + base]));
    }
    let mut el1 = raw_mesh_to_revit_element("cw/no_panel", 811, "wall", &(v1, t1), [0.0; 3], &[]);
    el1.type_name = "CW_NoPanel".to_string();
    el1.is_curtain_wall = true;
    el1.curtain_type_info = Some(CurtainTypeInfoSnapshot {
        type_name: "CW_NoPanel".to_string(),
        panel_type: Some("Glazed".to_string()),
        v_border1_mullion: Some("Mullion_Rect_50x150".to_string()),
        v_border2_mullion: Some("Mullion_Rect_50x150".to_string()),
        h_border1_mullion: Some("Mullion_Rect_50x150".to_string()),
        h_border2_mullion: Some("Mullion_Rect_50x150".to_string()),
        has_part_counts: true,
        mullion_counts_by_type: HashMap::from([("Mullion_Rect_50x150".to_string(), 4)]),
        panel_counts_by_type: HashMap::from([("Glazed".to_string(), 1)]),
        ..Default::default()
    });
    let rep1 = verify_ir_against_revit(
        &ir_no_panel,
        &RevitVerifySnapshot { document: "NoPanel".to_string(), elements: vec![el1], ..Default::default() },
        &VerifyOptions::default(),
    );
    assert!(rep1.passed, "omitted wall type panel must not fail verify: {:?}", rep1);

    // Case 2: system_types[].curtain omits `mullions` and uses `"Empty Panel"` alias -> must PASS!
    let ir_no_mullions = json!({
        "schema_version": "0.4",
        "units": "mm",
        "system_types": [
            { "kind": "curtain_panel", "name": "Panel_Glass", "thickness_mm": 24.0 },
            {
                "kind": "wall",
                "name": "CW_NoMullions",
                "curtain": { "panel": "Panel_Glass" }
            }
        ],
        "elements": [
            {
                "sync_key": "cw/no_mullions",
                "kind": "wall",
                "type_name": "CW_NoMullions",
                "height": 3000.0,
                "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [2000.0, 0.0, 0.0] },
                "curtain": {
                    "columns": [1000.0, 1000.0],
                    "rows": [3000.0],
                    "panels": [{ "column": 1, "row": 0, "type": "Empty Panel" }]
                }
            }
        ]
    });
    let ctx2 = IrV03Context::from_doc(&ir_no_mullions, 1.0, &HashMap::new());
    let boxes2 = curtain_parts(&ir_no_mullions["elements"][0], &ctx2.curtain, 1.0).unwrap();
    let (mut v2, mut t2) = (Vec::new(), Vec::new());
    for part in boxes2 {
        let (pv, pt) = part.mesh([0.0, 0.0, 0.0], [1.0, 0.0]);
        let base = v2.len() as u32;
        v2.extend(pv);
        t2.extend(pt.into_iter().map(|[a, b, c]| [a + base, b + base, c + base]));
    }
    let mut el2 = raw_mesh_to_revit_element("cw/no_mullions", 812, "wall", &(v2, t2), [0.0; 3], &[]);
    el2.type_name = "CW_NoMullions".to_string();
    el2.is_curtain_wall = true;
    el2.curtain_type_info = Some(CurtainTypeInfoSnapshot {
        type_name: "CW_NoMullions".to_string(),
        panel_type: Some("Panel_Glass".to_string()),
        panel_thickness_mm: Some(24.0),
        has_part_counts: true,
        mullion_counts_by_type: HashMap::from([("Mullion_Rect_50x150".to_string(), 6)]),
        panel_counts_by_type: HashMap::from([
            ("Panel_Glass".to_string(), 1),
            ("Empty".to_string(), 1),
        ]),
        ..Default::default()
    });
    let rep2 = verify_ir_against_revit(
        &ir_no_mullions,
        &RevitVerifySnapshot { document: "NoMullions".to_string(), elements: vec![el2], ..Default::default() },
        &VerifyOptions::default(),
    );
    assert!(rep2.passed, "omitted wall type mullions and Empty Panel alias must pass verify: {:?}", rep2);
}
