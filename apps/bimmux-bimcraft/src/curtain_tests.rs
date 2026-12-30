use super::*;
use crate::curtain_source;

fn test_types_multi_mullion() -> (CurtainTypes, Vec<Value>) {
    let std_bar = json!({ "type": "m-std" });
    let corner_bar = json!({ "type": "m-corner" });
    let types = json!({
        "mullion": {
            "Mullion_Rect_50x150": {
                "profile": { "kind": "rectangular", "width": 50.0, "depth": 150.0 },
                "offset_y": 0.0,
                "material": "mat-al"
            },
            "Mullion_Corner_L": {
                "profile": { "kind": "rectangular", "width": 120.0, "depth": 150.0 },
                "offset_y": 0.0,
                "material": "mat-al"
            }
        },
        "curtain_panel": {
            "Panel_Glass": { "thickness": 24.0, "offset": 0.0, "material": "mat-gl" },
            "Panel_Solid": { "thickness": 40.0, "offset": 0.0, "material": "mat-al" }
        },
        "wall": {
            "CW_Standard": {
                "thickness": 150.0,
                "curtain": {
                    "columns": { "segments": [1000.0, 1000.0] },
                    "rows": { "segments": [1500.0, 1500.0] },
                    "panels": [["p-gl", "p-gl"], ["p-gl", "p-gl"]],
                    "vertical": [[std_bar, std_bar], [std_bar, std_bar]],
                    "horizontal": [[std_bar, std_bar], [std_bar, std_bar]],
                    "borders": {
                        "left": std_bar,
                        "right": std_bar,
                        "bottom": std_bar,
                        "top": std_bar
                    },
                    "continuous": "vertical"
                }
            },
            "CW_Mixed": {
                "thickness": 150.0,
                "curtain": {
                    "columns": { "segments": [1000.0, 1000.0] },
                    "rows": { "segments": [3000.0] },
                    "panels": [["p-gl", "p-gl"]],
                    "vertical": [[std_bar, corner_bar]],
                    "horizontal": [[std_bar, std_bar]],
                    "borders": {
                        "left": std_bar,
                        "right": corner_bar,
                        "bottom": std_bar,
                        "top": std_bar
                    }
                }
            }
        }
    });
    let names = HashMap::from([
        ("m-std".to_string(), "Mullion_Rect_50x150".to_string()),
        ("m-corner".to_string(), "Mullion_Corner_L".to_string()),
        ("p-gl".to_string(), "Panel_Glass".to_string()),
        ("p-sol".to_string(), "Panel_Solid".to_string()),
        ("mat-al".to_string(), "Aluminum".to_string()),
        ("mat-gl".to_string(), "Glass".to_string()),
    ]);
    let used = HashSet::from(["CW_Standard".to_string(), "CW_Mixed".to_string()]);
    let mut system_types = Vec::new();
    let ct = CurtainTypes::read(
        types.as_object().unwrap(),
        &names,
        &used,
        &mut system_types,
    );
    (ct, system_types)
}

#[test]
fn reads_per_segment_mullions_removed_segments_and_joins_without_simplification_warning() {
    let (ct, system_types) = test_types_multi_mullion();
    assert!(
        ct.warnings.is_empty(),
        "mixed mullions and secondary mullion types must not warn: {:?}",
        ct.warnings
    );
    assert!(
        system_types
            .iter()
            .any(|s| s["kind"] == "mullion" && s["name"] == "Mullion_Corner_L"),
        "secondary mullion type must be registered in system_types"
    );

    let wall = json!({
        "curtain": {
            "parts": [
                { "at": { "part": "vertical", "column": 0, "row": 0 }, "type": "m-corner" },
                { "at": { "part": "vertical", "column": 2, "row": 1 }, "type": "m-corner" },
                { "at": { "part": "horizontal", "column": 1, "row": 1 }, "type": "m-corner" },
                { "at": { "part": "panel", "column": 0, "row": 1 }, "type": null }
            ],
            "removed": [
                { "part": "vertical", "column": 1, "row": 0 },
                { "part": "horizontal", "column": 0, "row": 1 }
            ],
            "joins": [
                { "column": 1, "row": 1, "continuous": "horizontal" }
            ]
        }
    });

    let plan = ct.plan("CW_Standard", &wall, 2000.0, 3000.0, 1.0).unwrap();
    assert!(
        plan.notes.is_empty(),
        "fully supported curtain overrides must produce zero simplification notes: {:?}",
        plan.notes
    );

    assert_eq!(
        plan.spec["mullion_types"],
        json!([
            { "column": 0, "row": 0, "side": "left", "type": "Mullion_Corner_L" },
            { "column": 1, "row": 1, "side": "right", "type": "Mullion_Corner_L" },
            { "column": 1, "row": 1, "side": "bottom", "type": "Mullion_Corner_L" }
        ])
    );
    assert_eq!(
        plan.spec["removed_grid_segments"],
        json!([
            { "axis": "u", "line_index": 0, "segment_index": 0 },
            { "axis": "v", "line_index": 0, "segment_index": 0 }
        ])
    );
    assert!(
        plan.spec.get("remove_mullions").is_none(),
        "removed interior grid segments must not be duplicated in remove_mullions"
    );
    assert_eq!(
        plan.spec["mullion_joins"],
        json!([{ "u_index": 1, "v_index": 1, "continuous": "horizontal" }])
    );
    assert_eq!(
        plan.spec["panels"],
        json!([{ "column": 0, "row": 1, "type": "Empty" }])
    );

    // Cell (0, 0) uses the wider Mullion_Corner_L (120 mm) on left border and has no right/top interior mullion.
    let c00 = plan.cell(0, 0).unwrap();
    assert_eq!(c00.left, 120.0);
    assert_eq!(c00.width, 1000.0 - 120.0);
}

#[test]
fn reads_mixed_pattern_mullions_as_per_segment_overrides() {
    let (ct, _) = test_types_multi_mullion();
    let plan = ct.plan("CW_Mixed", &json!({}), 2000.0, 3000.0, 1.0).unwrap();
    assert!(plan.notes.is_empty(), "mixed pattern must not warn: {:?}", plan.notes);
    assert_eq!(
        plan.spec["mullion_types"],
        json!([{ "column": 1, "row": 0, "side": "left", "type": "Mullion_Corner_L" }])
    );
}

#[test]
fn keeps_simplification_note_only_for_truly_unsupported_features() {
    let (ct, _) = test_types_multi_mullion();
    let wall = json!({
        "curtain": {
            "parts": [
                { "at": { "part": "vertical", "column": 1, "row": 0 }, "type": "Unknown_Mullion" }
            ],
            "walled": [[0, 0]]
        }
    });
    let plan = ct.plan("CW_Standard", &wall, 2000.0, 3000.0, 1.0).unwrap();
    assert_eq!(plan.notes.len(), 2, "expected notes for unknown mullion and walled cell: {:?}", plan.notes);
}

#[test]
fn curtain_source_writes_ir_mullion_types_removed_segments_and_joins_and_roundtrips() {
    let mut project = json!({
        "types": {
            "mullion": {
                "Mullion_Rect_50x150": {
                    "profile": { "kind": "rectangular", "width": 50.0, "depth": 150.0 },
                    "offset_x": 0.0,
                    "offset_y": 0.0,
                    "material": ""
                },
                "Mullion_Corner_L": {
                    "profile": { "kind": "rectangular", "width": 120.0, "depth": 150.0 },
                    "offset_x": 0.0,
                    "offset_y": 0.0,
                    "material": ""
                }
            },
            "curtain_panel": {
                "Panel_Glass": { "thickness": 24.0, "offset": 0.0, "material": "" },
                "Panel_Solid": { "thickness": 40.0, "offset": 0.0, "material": "" }
            }
        },
        "library": {}
    })
    .as_object()
    .unwrap()
    .clone();

    fn fake_mat(_proj: &mut Map<String, Value>, _next: &mut u64, name: &str) -> String {
        format!("mat:{name}")
    }
    fn fake_lib(lib: &mut Map<String, Value>, next: &mut u64, kind: &str, name: &str) -> String {
        for entry in lib.values() {
            if entry.get("kind").and_then(Value::as_str) == Some(kind)
                && entry.get("name").and_then(Value::as_str) == Some(name)
            {
                if let Some(g) = entry.get("guid").and_then(Value::as_str) {
                    return g.to_string();
                }
            }
        }
        *next += 1;
        let guid = format!("g-{kind}-{name}");
        lib.insert(
            next.to_string(),
            json!({ "guid": guid, "kind": kind, "name": name }),
        );
        guid
    }

    let ir_wall = json!({
        "sync_key": "cw/test",
        "kind": "wall",
        "type_name": "CW_Standard",
        "curtain": {
            "columns": [1000.0, 1000.0],
            "rows": [1500.0, 1500.0],
            "mullion_types": [
                { "column": 0, "row": 0, "side": "left", "type": "Mullion_Corner_L" },
                { "column": 1, "row": 1, "side": "right", "type": "Mullion_Corner_L" }
            ],
            "panels": [
                { "column": 1, "row": 0, "type": "Panel_Solid" },
                { "column": 0, "row": 1, "type": "Empty" }
            ],
            "removed_grid_segments": [
                { "axis": "v", "line_index": 0, "segment_index": 0 }
            ],
            "mullion_joins": [
                { "u_index": 1, "v_index": 1, "continuous": "horizontal" }
            ]
        }
    });

    let mut next_id = 100u64;
    let written = curtain_source::restore_edits(
        &mut project,
        &mut next_id,
        &ir_wall,
        fake_mat,
        fake_lib,
    )
    .unwrap()
    .expect("synthesized edits should be returned");

    assert_eq!(
        written["removed"],
        json!([{ "part": "vertical", "column": 1, "row": 0 }])
    );
    assert_eq!(
        written["joins"],
        json!([{ "column": 1, "row": 1, "continuous": "horizontal" }])
    );
    let parts = written["parts"].as_array().unwrap();
    assert!(parts.contains(&json!({
        "at": { "part": "vertical", "column": 0, "row": 0 },
        "type": "g-type:mullion-Mullion_Corner_L"
    })));
    assert!(parts.contains(&json!({
        "at": { "part": "vertical", "column": 2, "row": 1 },
        "type": "g-type:mullion-Mullion_Corner_L"
    })));
    assert!(parts.contains(&json!({
        "at": { "part": "panel", "column": 1, "row": 0 },
        "type": "g-type:curtainpanel-Panel_Solid"
    })));
    assert!(parts.contains(&json!({
        "at": { "part": "panel", "column": 0, "row": 1 },
        "type": null
    })));
}

#[test]
fn reads_custom_profile_curves_with_arcs_dual_offsets_and_per_segment_orientation_without_shift_warning() {
    let std_bar = json!({ "type": "m-l" });
    let arc_bar = json!({ "type": "m-arc" });
    let types = json!({
        "mullion": {
            "Mullion_L_Profile": {
                "profile": {
                    "kind": "custom",
                    "curves": [
                        { "type": "line", "start": [0.0, 0.0], "end": [120.0, 0.0] },
                        { "type": "line", "start": [120.0, 0.0], "end": [120.0, 40.0] },
                        { "type": "line", "start": [120.0, 40.0], "end": [40.0, 40.0] },
                        { "type": "line", "start": [40.0, 40.0], "end": [40.0, 120.0] },
                        { "type": "line", "start": [40.0, 120.0], "end": [0.0, 120.0] },
                        { "type": "line", "start": [0.0, 120.0], "end": [0.0, 0.0] }
                    ]
                },
                "offset_x": 15.0,
                "offset_y": 10.0,
                "angle": 15.0,
                "material": "mat-al"
            },
            "Mullion_Bevel_Arc": {
                "profile": {
                    "kind": "custom",
                    "sketch": [
                        { "start": [-25.0, -60.0], "end": [25.0, -60.0] },
                        { "start": [25.0, -60.0], "end": [25.0, 40.0] },
                        { "start": [25.0, 40.0], "end": [-25.0, 40.0], "turn": 180.0 },
                        { "start": [-25.0, 40.0], "end": [-25.0, -60.0] }
                    ]
                },
                "offset_x": -10.0,
                "offset_y": 20.0,
                "material": "mat-al"
            }
        },
        "curtain_panel": {
            "Panel_Glass": { "thickness": 24.0, "offset": 0.0, "material": "mat-gl" }
        },
        "wall": {
            "CW_Corner": {
                "thickness": 150.0,
                "curtain": {
                    "columns": { "segments": [1200.0, 1200.0] },
                    "rows": { "segments": [3000.0] },
                    "panels": [["p-gl", "p-gl"]],
                    "vertical": [[std_bar, arc_bar]],
                    "horizontal": [[std_bar, std_bar]],
                    "borders": {
                        "left": std_bar,
                        "right": std_bar,
                        "bottom": std_bar,
                        "top": std_bar
                    }
                }
            }
        }
    });
    let names = HashMap::from([
        ("m-l".to_string(), "Mullion_L_Profile".to_string()),
        ("m-arc".to_string(), "Mullion_Bevel_Arc".to_string()),
        ("p-gl".to_string(), "Panel_Glass".to_string()),
        ("mat-al".to_string(), "Aluminum".to_string()),
        ("mat-gl".to_string(), "Glass".to_string()),
    ]);
    let used = HashSet::from(["CW_Corner".to_string()]);
    let mut system_types = Vec::new();
    let ct = CurtainTypes::read(types.as_object().unwrap(), &names, &used, &mut system_types);

    // Dual-axis offset_x is now preserved; BIMCRAFT_CURTAIN_MULLION_SHIFT must NOT fire.
    assert!(
        ct.warnings.is_empty(),
        "expected zero warnings when offset_x is preserved: {:?}",
        ct.warnings
    );

    let l_def = system_types
        .iter()
        .find(|s| s["kind"] == "mullion" && s["name"] == "Mullion_L_Profile")
        .expect("Mullion_L_Profile system type");
    assert_eq!(l_def["width_mm"], json!(120.0));
    assert_eq!(l_def["depth_mm"], json!(120.0));
    assert_eq!(l_def["offset_x_mm"], json!(15.0));
    assert_eq!(l_def["offset_y_mm"], json!(10.0));
    assert_eq!(l_def["offset_mm"], json!(10.0));
    assert_eq!(l_def["angle_deg"], json!(15.0));
    assert_eq!(l_def["profile_curves"].as_array().unwrap().len(), 6);
    assert!(l_def["profile_polygon"].as_array().unwrap().len() >= 6);

    let arc_def = system_types
        .iter()
        .find(|s| s["kind"] == "mullion" && s["name"] == "Mullion_Bevel_Arc")
        .expect("Mullion_Bevel_Arc system type");
    assert_eq!(arc_def["offset_x_mm"], json!(-10.0));
    assert_eq!(arc_def["offset_y_mm"], json!(20.0));
    assert_eq!(arc_def["offset_mm"], json!(20.0));
    let arc_curves = arc_def["profile_curves"].as_array().unwrap();
    assert_eq!(arc_curves.len(), 4);
    assert_eq!(arc_curves[2]["type"], json!("arc"));
    assert_eq!(arc_curves[2]["mid"], json!([0.0, 65.0]));
    assert!(arc_def["profile_polygon"].as_array().unwrap().len() > 6);

    // Per-segment orientation on same default mullion type (right border mirrored + rotated)
    let wall = json!({
        "curtain": {
            "parts": [
                {
                    "at": { "part": "vertical", "column": 2, "row": 0 },
                    "type": "m-l",
                    "rotation_deg": 90.0,
                    "mirrored": true
                }
            ]
        }
    });
    let plan = ct.plan("CW_Corner", &wall, 2400.0, 3000.0, 1.0).unwrap();
    let mt = plan.spec["mullion_types"].as_array().unwrap();
    assert!(
        mt.contains(&json!({
            "column": 1,
            "row": 0,
            "side": "right",
            "type": "Mullion_L_Profile",
            "rotation_deg": 90.0,
            "mirrored": true
        })),
        "expected mirrored corner override in mullion_types: {mt:?}"
    );

    // Round-trip write back to BIMCraft via curtain_source
    let mut out_proj = json!({ "types": {}, "library": {} }).as_object().unwrap().clone();
    fn fake_mat(_p: &mut Map<String, Value>, _n: &mut u64, name: &str) -> String {
        format!("mat:{name}")
    }
    fn fake_lib(lib: &mut Map<String, Value>, next: &mut u64, kind: &str, name: &str) -> String {
        for entry in lib.values() {
            if entry.get("kind").and_then(Value::as_str) == Some(kind)
                && entry.get("name").and_then(Value::as_str) == Some(name)
            {
                if let Some(g) = entry.get("guid").and_then(Value::as_str) {
                    return g.to_string();
                }
            }
        }
        *next += 1;
        let guid = format!("g-{kind}-{name}");
        lib.insert(next.to_string(), json!({ "guid": guid, "kind": kind, "name": name }));
        guid
    }

    let mut next_id = 1u64;
    curtain_source::apply_mullion_system_types(
        &mut out_proj,
        &mut next_id,
        &system_types,
        fake_mat,
        fake_lib,
    );
    let written_arc = &out_proj["types"]["mullion"]["Mullion_Bevel_Arc"];
    assert_eq!(written_arc["offset_x"], json!(-10.0));
    assert_eq!(written_arc["offset_y"], json!(20.0));
    assert_eq!(written_arc["profile"]["kind"], json!("custom"));
    assert_eq!(written_arc["profile"]["curves"][2]["type"], json!("arc"));

    let ir_wall = json!({
        "sync_key": "cw/corner",
        "kind": "wall",
        "type_name": "CW_Corner",
        "curtain": plan.spec
    });
    let written_edits = curtain_source::restore_edits(
        &mut out_proj,
        &mut next_id,
        &ir_wall,
        fake_mat,
        fake_lib,
    )
    .unwrap()
    .expect("synthesized edits");
    let written_parts = written_edits["parts"].as_array().unwrap();
    assert!(
        written_parts.contains(&json!({
            "at": { "part": "vertical", "column": 2, "row": 0 },
            "type": "g-type:mullion-Mullion_L_Profile",
            "rotation_deg": 90.0,
            "mirrored": true
        })),
        "expected rotation_deg & mirrored preserved on write: {written_parts:?}"
    );
}
