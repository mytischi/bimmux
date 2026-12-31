use super::super::compare::ExpectedGeom;
use super::super::expected_geom::{build_expected_element, parts_bbox};
use super::super::normalize::{collect_slab_top_z_by_key, normalize_ir_for_geom};
use super::*;
use bimmux_geom::{axis_box, IrV03Context};
use serde_json::json;
use std::collections::HashMap;

#[test]
fn arc224_wall_with_negative_and_positive_base_offset_does_not_double_add() {
    let wall_elements = json!([
        {
            "sync_key": "wall/neg",
            "kind": "wall",
            "level": "Level 2",
            "base_offset": -100.0,
            "thickness_mm": 200.0,
            "height": 3100.0,
            "curve": { "type": "line", "start": [0.0, 0.0, 4900.0], "end": [5000.0, 0.0, 4900.0] }
        },
        {
            "sync_key": "wall/pos",
            "kind": "wall",
            "level": "Level 1",
            "base_offset": 2770.0,
            "thickness_mm": 200.0,
            "height": 500.0,
            "curve": { "type": "line", "start": [0.0, 3000.0, 2770.0], "end": [4000.0, 3000.0, 2770.0] }
        }
    ]);

    let revit_neg = axis_box([0.0, -100.0, 4900.0], [5000.0, 100.0, 8000.0]);
    let revit_pos = axis_box([0.0, 2900.0, 2770.0], [4000.0, 3100.0, 3270.0]);

    // Case A: levels present in IR
    let mut els_with_lvls = vec![
        json!({ "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 }),
        json!({ "sync_key": "lvl/2", "kind": "level", "name": "Level 2", "elevation": 5000.0 }),
    ];
    els_with_lvls.extend(wall_elements.as_array().unwrap().iter().cloned());
    let ir_with_lvls = json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": els_with_lvls
    });
    let snap_with_lvls = RevitVerifySnapshot {
        document: "WallOffsetWithLevels".to_string(),
        elements: vec![
            RevitElementSnapshot { sync_key: "lvl/1".into(), element_id: 1, kind: "level".into(), ..Default::default() },
            RevitElementSnapshot { sync_key: "lvl/2".into(), element_id: 2, kind: "level".into(), ..Default::default() },
            raw_mesh_to_revit_element("wall/neg", 10, "wall", &revit_neg, [0.0; 3], &[]),
            raw_mesh_to_revit_element("wall/pos", 11, "wall", &revit_pos, [0.0; 3], &[]),
        ],
        ..Default::default()
    };
    let rep_a = verify_ir_against_revit(&ir_with_lvls, &snap_with_lvls, &VerifyOptions::default());
    assert!(rep_a.passed, "walls with levels in IR must not double-add base_offset: {:?}", rep_a);
    assert_eq!(rep_a.summary.matched_ok, 2);

    // Case B: levels NOT present in IR
    let ir_no_lvls = json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": wall_elements
    });
    let snap_no_lvls = RevitVerifySnapshot {
        document: "WallOffsetNoLevels".to_string(),
        elements: vec![
            raw_mesh_to_revit_element("wall/neg", 10, "wall", &revit_neg, [0.0; 3], &[]),
            raw_mesh_to_revit_element("wall/pos", 11, "wall", &revit_pos, [0.0; 3], &[]),
        ],
        ..Default::default()
    };
    let rep_b = verify_ir_against_revit(&ir_no_lvls, &snap_no_lvls, &VerifyOptions::default());
    assert!(rep_b.passed, "walls without levels in IR must not double-add base_offset: {:?}", rep_b);
    assert_eq!(rep_b.summary.matched_ok, 2);

    // Case C: fallback wall path (no sync_key -> absent from host_walls) with and without level
    let wall_no_key = json!({
        "kind": "wall",
        "level": "Level 2",
        "base_offset": -100.0,
        "thickness_mm": 200.0,
        "height": 3100.0,
        "curve": { "type": "line", "start": [0.0, 0.0, 4900.0], "end": [5000.0, 0.0, 4900.0] }
    });
    let empty_doc = json!({ "schema_version": "0.3", "units": "mm", "elements": [] });
    let empty_ctx = IrV03Context::from_doc(&empty_doc, 1.0, &HashMap::new());
    for lvl_map in [HashMap::from([("level 2".to_string(), 5000.0)]), HashMap::new()] {
        let ExpectedGeom::Comparable { parts, .. } = build_expected_element(
            &wall_no_key,
            "el_0",
            "wall",
            1.0,
            &lvl_map,
            &empty_ctx,
            &HashMap::new(),
            &HashMap::new(),
        ) else {
            panic!("expected comparable wall");
        };
        let bb = parts_bbox(&parts).unwrap();
        assert!((bb[2] - 4900.0).abs() < 1e-3, "min_z={} expected 4900", bb[2]);
        assert!((bb[5] - 8000.0).abs() < 1e-3, "max_z={} expected 8000", bb[5]);
    }
}

#[test]
fn arc224_window_and_door_hosted_in_offset_wall_match_revit_elevation() {
    let fdefs = json!([
        {
            "key": "f/win",
            "name": "SimpleWindow",
            "category": "OST_Windows",
            "hosting": "wall_opening",
            "parameters": [
                { "name": "Width", "default": { "value": 1200.0, "unit": "mm" } },
                { "name": "Height", "default": { "value": 1500.0, "unit": "mm" } }
            ],
            "parametric": {
                "forms": [{
                    "id": "frame",
                    "kind": "box_extrusion",
                    "x0": "-Width / 2", "x1": "Width / 2",
                    "y0": "-100", "y1": "100",
                    "z0": "0", "z1": "Height"
                }]
            }
        },
        {
            "key": "f/door",
            "name": "SimpleDoor",
            "category": "OST_Doors",
            "hosting": "wall_opening",
            "parameters": [
                { "name": "Width", "default": { "value": 900.0, "unit": "mm" } },
                { "name": "Height", "default": { "value": 2100.0, "unit": "mm" } }
            ],
            "parametric": {
                "forms": [{
                    "id": "leaf",
                    "kind": "box_extrusion",
                    "x0": "-Width / 2", "x1": "Width / 2",
                    "y0": "-50", "y1": "50",
                    "z0": "0", "z1": "Height"
                }]
            }
        }
    ]);

    let core_elements = json!([
        {
            "sync_key": "wall/W1",
            "kind": "wall",
            "level": "Level 2",
            "base_offset": -100.0,
            "thickness_mm": 200.0,
            "height": 3100.0,
            "curve": { "type": "line", "start": [0.0, 0.0, 4900.0], "end": [6000.0, 0.0, 4900.0] }
        },
        {
            "sync_key": "win/1",
            "kind": "family_instance",
            "family_ref": "f/win",
            "level": "Level 2",
            "host_sync_key": "wall/W1",
            "location": [2000.0, 0.0, 5900.0],
            "sill_height": 900.0
        },
        {
            "sync_key": "door/1",
            "kind": "family_instance",
            "family_ref": "f/door",
            "level": "Level 2",
            "host_sync_key": "wall/W1",
            "location": [4500.0, 0.0, 5000.0],
            "sill_height": 0.0
        }
    ]);

    // Ground truth Revit geometry:
    // Wall Z=[4900, 8000], gross vol = 6000*200*3100 = 3_720_000_000 mm^3
    // Window opening [1400..2600] x [5900..7400] -> vol = 1200*200*1500 = 360_000_000 mm^3
    // Door opening   [4050..4950] x [5000..7100] -> vol = 900*200*2100  = 378_000_000 mm^3
    // Net wall vol = 2_982_000_000 mm^3
    let wall_box = axis_box([0.0, -100.0, 4900.0], [6000.0, 100.0, 8000.0]);
    let mut wall_snap = raw_mesh_to_revit_element("wall/W1", 20, "wall", &wall_box, [0.0; 3], &[]);
    wall_snap.solid_volume_mm3 = Some(2_982_000_000.0);

    let win_box = axis_box([1400.0, -100.0, 5900.0], [2600.0, 100.0, 7400.0]);
    let win_snap = raw_mesh_to_revit_element("win/1", 21, "window", &win_box, [0.0; 3], &[]);

    let door_box = axis_box([4050.0, -50.0, 5000.0], [4950.0, 50.0, 7100.0]);
    let door_snap = raw_mesh_to_revit_element("door/1", 22, "door", &door_box, [0.0; 3], &[]);

    for include_level in [true, false] {
        let mut elements = Vec::new();
        let mut snap_els = vec![wall_snap.clone(), win_snap.clone(), door_snap.clone()];
        if include_level {
            elements.push(json!({ "sync_key": "lvl/2", "kind": "level", "name": "Level 2", "elevation": 5000.0 }));
            snap_els.push(RevitElementSnapshot {
                sync_key: "lvl/2".into(),
                element_id: 2,
                kind: "level".into(),
                ..Default::default()
            });
        }
        elements.extend(core_elements.as_array().unwrap().iter().cloned());

        let ir = json!({
            "schema_version": "0.3",
            "units": "mm",
            "family_definitions": fdefs,
            "elements": elements
        });
        let snap = RevitVerifySnapshot {
            document: format!("HostedOffset_{include_level}"),
            elements: snap_els,
            ..Default::default()
        };

        let rep = verify_ir_against_revit(&ir, &snap, &VerifyOptions::default());
        assert!(
            rep.passed,
            "hosted door/window in offset wall (include_level={include_level}) must pass: {:?}",
            rep
        );
        assert_eq!(rep.summary.matched_ok, 3);
    }
}

#[test]
fn arc224_railing_with_base_offset_does_not_double_add() {
    let sys_types = json!([{
        "kind": "railing",
        "name": "Guard 1000",
        "railing": {
            "height_mm": 1000.0,
            "rails": [{ "name": "Top Rail", "width_mm": 50.0, "depth_mm": 50.0, "height_mm": 1000.0 }],
            "posts": [{ "name": "Post", "kind": "post", "width_mm": 50.0, "depth_mm": 50.0, "spacing_mm": 1000.0, "top_rail": "Top Rail" }]
        }
    }]);

    // Test typed AND untyped railings across:
    // (1) level present + path.z already includes base_offset (5450)
    // (2) level present + path.z on level datum (5000, BIMCraft convention)
    // (3) level present + path.z == 0 (hand-authored)
    // (4) level absent  + path.z already includes base_offset (5450)
    let cases: &[(&str, bool, f64, f64, f64, f64)] = &[
        ("with_lvl_abs_z", true, 5000.0, 450.0, 5450.0, 5450.0),
        ("with_lvl_datum_z", true, 5000.0, 450.0, 5000.0, 5450.0),
        ("with_lvl_zero_z", true, 5000.0, 450.0, 0.0, 5450.0),
        ("with_lvl_neg_to_zero", true, 450.0, -450.0, 0.0, 0.0),
        ("no_lvl_abs_z", false, 5000.0, 450.0, 5450.0, 5450.0),
        ("no_lvl_zero_z", false, 0.0, 450.0, 0.0, 450.0),
    ];

    for &(label, has_lvl, lvl_elev, base_off, path_z, expected_min_z) in cases {
        for is_typed in [true, false] {
            let mut elements = Vec::new();
            if has_lvl {
                elements.push(json!({ "sync_key": "lvl/2", "kind": "level", "name": "Level 2", "elevation": lvl_elev }));
            }
            let mut rail = json!({
                "sync_key": "rail/1",
                "kind": "railing",
                "level": "Level 2",
                "base_offset": base_off,
                "height": 1000.0,
                "path": [{ "type": "line", "start": [0.0, 0.0, path_z], "end": [3000.0, 0.0, path_z] }]
            });
            if is_typed {
                rail["type_name"] = json!("Guard 1000");
            }
            elements.push(rail);

            let ir = json!({
                "schema_version": "0.3",
                "units": "mm",
                "system_types": if is_typed { sys_types.clone() } else { json!([]) },
                "elements": elements
            });

            let mut level_z = HashMap::new();
            if has_lvl {
                level_z.insert("level 2".to_string(), lvl_elev);
            }
            let norm_ir = normalize_ir_for_geom(&ir, 1.0, &level_z);
            let ctx = IrV03Context::from_doc(&norm_ir, 1.0, &level_z);
            let rail_el = ir["elements"].as_array().unwrap().last().unwrap();
            let ExpectedGeom::Comparable { parts, .. } = build_expected_element(
                rail_el,
                "rail/1",
                "railing",
                1.0,
                &level_z,
                &ctx,
                &HashMap::new(),
                &HashMap::new(),
            ) else {
                panic!("{label} (typed={is_typed}) must produce comparable railing");
            };
            let bb = parts_bbox(&parts).expect("railing bbox");
            assert!(
                (bb[2] - expected_min_z).abs() < 1e-2,
                "{label} (typed={is_typed}): min_z={} expected {}",
                bb[2],
                expected_min_z
            );
            assert!(
                (bb[5] - (expected_min_z + 1000.0)).abs() < 1e-2,
                "{label} (typed={is_typed}): max_z={} expected {}",
                bb[5],
                expected_min_z + 1000.0
            );
        }
    }
}

#[test]
fn arc224_floor_ceiling_roof_with_offset_do_not_double_add() {
    let rect_loop = |z: f64| {
        json!([
            { "type": "line", "start": [0.0, 0.0, z], "end": [4000.0, 0.0, z] },
            { "type": "line", "start": [4000.0, 0.0, z], "end": [4000.0, 3000.0, z] },
            { "type": "line", "start": [4000.0, 3000.0, z], "end": [0.0, 3000.0, z] },
            { "type": "line", "start": [0.0, 3000.0, z], "end": [0.0, 0.0, z] }
        ])
    };

    // Case A: Level 2 (5000) IN IR; boundary.z ALREADY includes offset (+200 -> 5200)
    let ir_with_lvl = json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": [
            { "sync_key": "lvl/2", "kind": "level", "name": "Level 2", "elevation": 5000.0 },
            { "sync_key": "floor/1", "kind": "floor", "level": "Level 2", "offset": 200.0, "thickness_mm": 200.0, "boundary": rect_loop(5200.0) },
            { "sync_key": "ceil/1", "kind": "ceiling", "level": "Level 2", "offset": 200.0, "thickness_mm": 50.0, "boundary": rect_loop(5200.0) },
            { "sync_key": "roof/1", "kind": "roof", "level": "Level 2", "offset": 200.0, "thickness_mm": 300.0, "boundary": rect_loop(5200.0) }
        ]
    });
    let snap_with_lvl = RevitVerifySnapshot {
        document: "SlabsWithLevel".into(),
        elements: vec![
            RevitElementSnapshot { sync_key: "lvl/2".into(), element_id: 1, kind: "level".into(), ..Default::default() },
            raw_mesh_to_revit_element("floor/1", 10, "floor", &axis_box([0.0, 0.0, 5000.0], [4000.0, 3000.0, 5200.0]), [0.0; 3], &[]),
            raw_mesh_to_revit_element("ceil/1", 11, "ceiling", &axis_box([0.0, 0.0, 5200.0], [4000.0, 3000.0, 5250.0]), [0.0; 3], &[]),
            raw_mesh_to_revit_element("roof/1", 12, "roof", &axis_box([0.0, 0.0, 5200.0], [4000.0, 3000.0, 5500.0]), [0.0; 3], &[]),
        ],
        ..Default::default()
    };
    let rep_a = verify_ir_against_revit(&ir_with_lvl, &snap_with_lvl, &VerifyOptions::default());
    assert!(rep_a.passed, "slabs with level in IR must pass: {:?}", rep_a);
    assert_eq!(rep_a.summary.matched_ok, 3);

    // Case B: Level NOT in IR; boundary.z = 2900 already includes offset = 200 (must stay 2900, NOT 3100!)
    let ir_no_lvl = json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": [
            { "sync_key": "floor/1", "kind": "floor", "level": "Level 2", "offset": 200.0, "thickness_mm": 200.0, "boundary": rect_loop(2900.0) },
            { "sync_key": "ceil/1", "kind": "ceiling", "level": "Level 2", "offset": 200.0, "thickness_mm": 50.0, "boundary": rect_loop(2900.0) },
            { "sync_key": "roof/1", "kind": "roof", "level": "Level 2", "offset": 200.0, "thickness_mm": 300.0, "boundary": rect_loop(2900.0) }
        ]
    });
    let snap_no_lvl = RevitVerifySnapshot {
        document: "SlabsNoLevel".into(),
        elements: vec![
            raw_mesh_to_revit_element("floor/1", 10, "floor", &axis_box([0.0, 0.0, 2700.0], [4000.0, 3000.0, 2900.0]), [0.0; 3], &[]),
            raw_mesh_to_revit_element("ceil/1", 11, "ceiling", &axis_box([0.0, 0.0, 2900.0], [4000.0, 3000.0, 2950.0]), [0.0; 3], &[]),
            raw_mesh_to_revit_element("roof/1", 12, "roof", &axis_box([0.0, 0.0, 2900.0], [4000.0, 3000.0, 3200.0]), [0.0; 3], &[]),
        ],
        ..Default::default()
    };
    let rep_b = verify_ir_against_revit(&ir_no_lvl, &snap_no_lvl, &VerifyOptions::default());
    assert!(rep_b.passed, "slabs without level in IR must not double-add offset: {:?}", rep_b);
    assert_eq!(rep_b.summary.matched_ok, 3);
}

#[test]
fn arc224_hand_authored_zero_z_ir_still_applies_level_plus_offset() {
    let rect_zero = json!([
        { "type": "line", "start": [0.0, 0.0, 0.0], "end": [4000.0, 0.0, 0.0] },
        { "type": "line", "start": [4000.0, 0.0, 0.0], "end": [4000.0, 3000.0, 0.0] },
        { "type": "line", "start": [4000.0, 3000.0, 0.0], "end": [0.0, 3000.0, 0.0] },
        { "type": "line", "start": [0.0, 3000.0, 0.0], "end": [0.0, 0.0, 0.0] }
    ]);
    let ir = json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 3000.0 },
            {
                "sync_key": "wall/hand",
                "kind": "wall",
                "level": "Level 1",
                "base_offset": 100.0,
                "thickness_mm": 200.0,
                "height": 3000.0,
                "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [4000.0, 0.0, 0.0] }
            },
            {
                "sync_key": "floor/hand",
                "kind": "floor",
                "level": "Level 1",
                "offset": 100.0,
                "thickness_mm": 200.0,
                "boundary": rect_zero
            },
            {
                "sync_key": "col/hand_zero",
                "kind": "column",
                "level": "Level 1",
                "base_offset": 100.0,
                "width_mm": 400.0,
                "depth_mm": 400.0,
                "height": 3000.0,
                "base_point": [1000.0, 1000.0, 0.0]
            },
            {
                "sync_key": "col/hand_lvl",
                "kind": "column",
                "level": "Level 1",
                "base_offset": 100.0,
                "width_mm": 400.0,
                "depth_mm": 400.0,
                "height": 3000.0,
                "base_point": [2000.0, 1000.0, 3000.0]
            },
            {
                "sync_key": "col/abs",
                "kind": "column",
                "level": "Level 1",
                "base_offset": 100.0,
                "width_mm": 400.0,
                "depth_mm": 400.0,
                "height": 3000.0,
                "base_point": [3000.0, 1000.0, 3100.0]
            }
        ]
    });

    let snap = RevitVerifySnapshot {
        document: "HandAuthoredZeroZ".into(),
        elements: vec![
            RevitElementSnapshot { sync_key: "lvl/1".into(), element_id: 1, kind: "level".into(), ..Default::default() },
            raw_mesh_to_revit_element("wall/hand", 10, "wall", &axis_box([0.0, -100.0, 3100.0], [4000.0, 100.0, 6100.0]), [0.0; 3], &[]),
            raw_mesh_to_revit_element("floor/hand", 11, "floor", &axis_box([0.0, 0.0, 2900.0], [4000.0, 3000.0, 3100.0]), [0.0; 3], &[]),
            raw_mesh_to_revit_element("col/hand_zero", 12, "column", &axis_box([800.0, 800.0, 3100.0], [1200.0, 1200.0, 6100.0]), [0.0; 3], &[]),
            raw_mesh_to_revit_element("col/hand_lvl", 13, "column", &axis_box([1800.0, 800.0, 3100.0], [2200.0, 1200.0, 6100.0]), [0.0; 3], &[]),
            raw_mesh_to_revit_element("col/abs", 14, "column", &axis_box([2800.0, 800.0, 3100.0], [3200.0, 1200.0, 6100.0]), [0.0; 3], &[]),
        ],
        ..Default::default()
    };

    let rep = verify_ir_against_revit(&ir, &snap, &VerifyOptions::default());
    assert!(rep.passed, "hand-authored Z=0 IR with level+offset must still pass: {:?}", rep);
    assert_eq!(rep.summary.matched_ok, 5);
}

#[test]
fn arc224_stair_and_ramp_without_level_do_not_double_add_base_offset() {
    let ir = json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": [
            {
                "sync_key": "stair/1",
                "kind": "stair",
                "level": "Level 2",
                "base_offset": 200.0,
                "height": 1500.0,
                "width": 1200.0,
                "riser_count": 10,
                "start": [0.0, 0.0, 5200.0],
                "end": [2700.0, 0.0, 5200.0]
            },
            {
                "sync_key": "ramp/1",
                "kind": "ramp",
                "level": "Level 2",
                "base_offset": 200.0,
                "width": 1500.0,
                "thickness": 200.0,
                "height": 500.0,
                "curve": { "type": "line", "start": [0.0, 4000.0, 5200.0], "end": [6000.0, 4000.0, 5700.0] }
            }
        ]
    });

    let empty_lvls = HashMap::new();
    let norm_ir = normalize_ir_for_geom(&ir, 1.0, &empty_lvls);
    let ctx = IrV03Context::from_doc(&norm_ir, 1.0, &empty_lvls);

    let ExpectedGeom::Comparable { parts: stair_parts, .. } = build_expected_element(
        &ir["elements"][0],
        "stair/1",
        "stair",
        1.0,
        &empty_lvls,
        &ctx,
        &HashMap::new(),
        &HashMap::new(),
    ) else {
        panic!("expected stair");
    };
    let sbb = parts_bbox(&stair_parts).unwrap();
    assert!((sbb[2] - 5200.0).abs() < 1.0, "stair min_z={} expected 5200", sbb[2]);

    let ExpectedGeom::Comparable { parts: ramp_parts, .. } = build_expected_element(
        &ir["elements"][1],
        "ramp/1",
        "ramp",
        1.0,
        &empty_lvls,
        &ctx,
        &HashMap::new(),
        &HashMap::new(),
    ) else {
        panic!("expected ramp");
    };
    let rbb = parts_bbox(&ramp_parts).unwrap();
    assert!((rbb[5] - 5700.0).abs() < 1.0, "ramp max_z={} expected 5700", rbb[5]);
}

#[test]
fn arc227_verify_pitched_gable_roof_matches_exact_bbox_and_volume() {
    let ir = json!({
        "schema_version": "0.4",
        "units": "mm",
        "elements": [
            { "sync_key": "lvl/L2", "kind": "level", "name": "Level 2", "elevation": 3000.0 },
            {
                "sync_key": "roof/gable_1",
                "kind": "roof",
                "level": "Level 2",
                "offset": 0.0,
                "thickness_mm": 250.0,
                "boundary": [
                    { "type": "line", "start": [0.0, 0.0, 3000.0], "end": [8000.0, 0.0, 3000.0] },
                    { "type": "line", "start": [8000.0, 0.0, 3000.0], "end": [8000.0, 6000.0, 3000.0] },
                    { "type": "line", "start": [8000.0, 6000.0, 3000.0], "end": [0.0, 6000.0, 3000.0] },
                    { "type": "line", "start": [0.0, 6000.0, 3000.0], "end": [0.0, 0.0, 3000.0] }
                ],
                "edge_slopes": [
                    { "defines_slope": true, "slope_deg": 30.0 },
                    { "defines_slope": false },
                    { "defines_slope": true, "slope_deg": 30.0 },
                    { "defines_slope": false }
                ]
            }
        ]
    });

    let roof_el = &ir["elements"][1];
    let expected_mesh = bimmux_geom::build_roof_mesh_from_ir(roof_el, &[], 1.0, 3000.0, 250.0)
        .expect("pitched roof mesh");
    let dz = 250.0 / 30.0_f64.to_radians().cos();
    let expected_top = 3000.0 + 3000.0 * 30.0_f64.to_radians().tan() + dz;
    let expected_vol = 8000.0 * 6000.0 * dz;

    let snap = RevitVerifySnapshot {
        document: "GableRoofVerify".into(),
        elements: vec![
            RevitElementSnapshot {
                sync_key: "lvl/L2".into(),
                element_id: 1,
                kind: "level".into(),
                ..Default::default()
            },
            raw_mesh_to_revit_element(
                "roof/gable_1",
                10,
                "roof",
                &expected_mesh,
                [0.0; 3],
                &[],
            ),
        ],
        ..Default::default()
    };

    let rep = verify_ir_against_revit(&ir, &snap, &VerifyOptions::default());
    assert!(rep.passed, "pitched gable roof must pass verify: {:?}", rep);
    assert_eq!(rep.summary.matched_ok, 1);

    // Also check collect_slab_top_z_by_key skips edge_slopes-only pitched roof.
    let mut level_z = HashMap::new();
    level_z.insert("level 2".to_string(), 3000.0);
    let ctx = IrV03Context::from_doc(&ir, 1.0, &level_z);
    let flat_tops = collect_slab_top_z_by_key(ir["elements"].as_array().unwrap(), 1.0, &level_z, &ctx);
    assert!(
        !flat_tops.contains_key("roof/gable_1"),
        "edge_slopes-only pitched roof must not be treated as a flat roof top"
    );

    let ExpectedGeom::Comparable { parts, .. } = build_expected_element(
        roof_el,
        "roof/gable_1",
        "roof",
        1.0,
        &level_z,
        &ctx,
        &HashMap::new(),
        &HashMap::new(),
    ) else {
        panic!("expected comparable roof");
    };
    let bb = parts_bbox(&parts).unwrap();
    assert!((bb[2] - 3000.0).abs() < 0.2, "min_z={}", bb[2]);
    assert!((bb[5] - expected_top).abs() < 0.2, "max_z={} expected={expected_top}", bb[5]);
    let vol = parts.iter().map(|p| bimmux_geom::mesh_signed_volume(p).abs()).sum::<f64>();
    assert!(
        (vol - expected_vol).abs() / expected_vol < 1e-4,
        "vol={vol} expected={expected_vol}"
    );
}

#[test]
fn arc250_extrusion_roof_verifies_bbox_volume_and_skips_flat_slab_top_z() {
    let r = 3000.0_f64;
    let thick = 30.0_f64;
    let len = 8000.0_f64;
    let ir = json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": [
            { "sync_key": "lvl/L2", "kind": "level", "name": "Level 2", "elevation": 3000.0 },
            {
                "sync_key": "roof/Roof_Vault",
                "kind": "roof",
                "level": "Level 2",
                "offset": 0.0,
                "thickness_mm": thick,
                "extrusion": {
                    "origin": [0.0, 0.0, 3000.0],
                    "u_axis": [1.0, 0.0, 0.0],
                    "normal": [0.0, 1.0, 0.0],
                    "extrusion_start": 0.0,
                    "extrusion_end": len,
                    "profile": [
                        {
                            "type": "arc",
                            "start": [0.0, 0.0, 3000.0],
                            "mid": [3000.0, 0.0, 6000.0],
                            "end": [6000.0, 0.0, 3000.0]
                        }
                    ]
                }
            }
        ]
    });

    let roof_el = &ir["elements"][1];
    let expected_mesh = bimmux_geom::build_roof_mesh_from_ir(roof_el, &[], 1.0, 3000.0, thick)
        .expect("extrusion roof mesh");

    let snap = RevitVerifySnapshot {
        document: "ExtrusionRoofVerify".into(),
        elements: vec![
            RevitElementSnapshot {
                sync_key: "lvl/L2".into(),
                element_id: 1,
                kind: "level".into(),
                ..Default::default()
            },
            raw_mesh_to_revit_element(
                "roof/Roof_Vault",
                20,
                "roof",
                &expected_mesh,
                [0.0; 3],
                &[],
            ),
        ],
        ..Default::default()
    };

    let rep = verify_ir_against_revit(&ir, &snap, &VerifyOptions::default());
    assert!(rep.passed, "extrusion roof must pass verify (not no_ir_mesh): {:?}", rep);
    assert_eq!(rep.summary.matched_ok, 1);
    assert!(
        !rep.skipped.iter().any(|s| s.sync_key == "roof/Roof_Vault"),
        "extrusion roof must not be skipped: {:?}",
        rep.skipped
    );

    // collect_slab_top_z_by_key must skip extrusion roofs (never treat them as flat slabs).
    let mut level_z = HashMap::new();
    level_z.insert("level 2".to_string(), 3000.0);
    let ctx = IrV03Context::from_doc(&ir, 1.0, &level_z);
    let flat_tops =
        collect_slab_top_z_by_key(ir["elements"].as_array().unwrap(), 1.0, &level_z, &ctx);
    assert!(
        !flat_tops.contains_key("roof/roof_vault"),
        "extrusion roof must not be treated as a flat roof top"
    );

    let ExpectedGeom::Comparable { parts, .. } = build_expected_element(
        roof_el,
        "roof/Roof_Vault",
        "roof",
        1.0,
        &level_z,
        &ctx,
        &HashMap::new(),
        &HashMap::new(),
    ) else {
        panic!("expected comparable extrusion roof");
    };
    let bb = parts_bbox(&parts).unwrap();
    assert!((bb[2] - 3000.0).abs() < 1.0, "min_z={}", bb[2]);
    assert!((bb[5] - 6000.0).abs() < 1.0, "max_z={}", bb[5]);
    let expected_vol = 0.5 * std::f64::consts::PI * (r * r - (r - thick) * (r - thick)) * len;
    let vol = parts.iter().map(|p| bimmux_geom::mesh_signed_volume(p).abs()).sum::<f64>();
    assert!(
        (vol - expected_vol).abs() / expected_vol < 5e-3,
        "vol={vol} expected={expected_vol}"
    );
}

