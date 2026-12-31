use super::*;

#[test]
fn room_boundary_order_is_stable_across_calls() {
    // ARC-124: HashSet iteration order used to shift the first vertex and change content_hash.
    let segs = [
        ([0.0, 0.0], [6000.0, 0.0], 200.0),
        ([6000.0, 0.0], [6000.0, 4000.0], 200.0),
        ([6000.0, 4000.0], [0.0, 4000.0], 200.0),
        ([0.0, 4000.0], [0.0, 0.0], 200.0),
        ([3000.0, 0.0], [3000.0, 4000.0], 100.0),
    ];
    let first = compute_room_boundary_polygon([1000.0, 1000.0], &segs, true).expect("enclosed room");
    for _ in 0..32 {
        let next = compute_room_boundary_polygon([1000.0, 1000.0], &segs, true).expect("enclosed room");
        assert_eq!(first.0, next.0);
    }
}

#[test]
fn converts_minimal_bimcraft_project_to_ir_v03() {
    let project = json!({
        "uid": 424242,
        "materials": {
            "Brick": { "color": [178, 92, 70], "density": 1800.0 }
        },
        "types": {
            "wall": {
                "Ext 300": {
                    "thickness": 300.0,
                    "layers": [
                        { "function": "finish", "material": "mat-guid-1", "thickness": 100.0 },
                        { "function": "structure", "material": "mat-guid-1", "thickness": 200.0 }
                    ]
                }
            }
        },
        "library": {
            "1": { "kind": "material", "name": "Brick", "guid": "mat-guid-1" },
            "2": { "kind": "type:wall", "name": "Ext 300", "guid": "wtype-1" },
            "3": { "kind": "family", "name": "Single Door", "guid": "fam-door-1" },
            "4": { "kind": "family-type", "name": "Single Door: 900 x 2100", "guid": "ftype-door-1" }
        },
        "families": {
            "Single Door": {
                "category": "door",
                "parameters": [
                    { "name": "Width", "kind": "length", "value": 900.0 },
                    { "name": "Height", "kind": "length", "value": 2100.0 },
                    { "name": "Frame Width", "kind": "length", "value": 50.0 }
                ],
                "types": {
                    "900 x 2100": { "Width": 900.0, "Height": 2100.0 }
                },
                "symbols": [
                    {
                        "line": [["-Width / 2 + Frame Width", "Wall Thickness / 2"], ["-Width / 2 + Frame Width", "Wall Thickness / 2 + Width - 2 * Frame Width"]],
                        "subcategory": "Opening"
                    },
                    {
                        "arc": { "centre": ["-Width / 2 + Frame Width", "Wall Thickness / 2"], "radius": "Width - 2 * Frame Width", "from": 0.0, "to": 90.0 },
                        "subcategory": "Opening"
                    }
                ]
            }
        },
        "elements": {
            "100000": { "guid": "lvl-guid-01", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "100001": { "guid": "wall-guid-01", "category": "wall", "type": "wtype-1", "level": "lvl-guid-01", "start": [0.0, 0.0], "end": [6000.0, 0.0], "height": 3000.0, "base_offset": 150.0 },
            "100002": { "guid": "door-guid-01", "category": "door", "family": "fam-door-1", "type": "ftype-door-1", "host": "wall-guid-01", "offset": 2000.0, "sill": 0.0, "mark": "D-01", "flip_facing": false, "flip_hand": false },
            "100003": { "guid": "nested-guid-01", "category": "nested", "host": "door-guid-01" }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();

    assert_eq!(ir["schema_version"], "0.3");
    assert_eq!(ir["source"]["tool"], "bimcraft");
    assert_eq!(ir["source"]["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(ir["materials"].as_array().unwrap().len(), 1);
    assert_eq!(ir["system_types"].as_array().unwrap().len(), 1);
    assert_eq!(ir["family_definitions"].as_array().unwrap().len(), 1);

    let fdef = &ir["family_definitions"][0];
    assert_eq!(fdef["category"], "OST_Doors");
    assert_eq!(fdef["hosting"], "wall_opening");
    let syms = fdef["symbols_2d"].as_array().unwrap();
    assert_eq!(syms.len(), 2);
    assert_eq!(syms[0]["type"], "line");
    assert!((syms[0]["start"][0].as_f64().unwrap() - (-400.0)).abs() < 1e-6);
    assert_eq!(syms[1]["type"], "arc");
    assert!((syms[1]["radius"].as_f64().unwrap() - 800.0).abs() < 1e-6);

    // Nested element must be excluded (only level + wall + door = 3 elements)
    let els = ir["elements"].as_array().unwrap();
    assert_eq!(els.len(), 3);
    let door = els.iter().find(|e| e["kind"] == "family_instance").unwrap();
    assert_eq!(door["sill_height"], 150.0);
    assert_eq!(door["location"][0], 2000.0);
    assert_eq!(door["location"][2], 150.0);
    assert_eq!(door["parameters"]["Mark"], "D-01");
}

#[test]
fn lossless_roundtrip_write_zip_and_read_back_preserves_sync_key_and_unique_id() {
    let pulled_ir = json!({
        "schema_version": "0.3",
        "units": "mm",
        "source": { "id": "revit:tower", "tool": "revit" },
        "elements": [
            {
                "sync_key": "revit/level/1001",
                "kind": "level",
                "name": "Level 1",
                "elevation": 0.0,
                "revit": { "unique_id": "uid-lvl-001" }
            },
            {
                "sync_key": "studio/wall/core_north",
                "kind": "wall",
                "level": "Level 1",
                "type_name": "Exterior 300mm",
                "height": 3200.0,
                "base_offset": 0.0,
                "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [6000.0, 0.0, 0.0] },
                "parameters": { "Mark": "W-01" },
                "revit": { "unique_id": "7a8b9c0d-1111-2222-3333-444455556666-0001002a" }
            },
            {
                "sync_key": "studio/door/main_entry",
                "kind": "family_instance",
                "family_name": "Single Door",
                "type_name": "900 x 2100",
                "level": "Level 1",
                "host_sync_key": "studio/wall/core_north",
                "location": [2500.0, 0.0, 0.0],
                "sill_height": 0.0,
                "revit": { "unique_id": "7a8b9c0d-1111-2222-3333-444455556666-0001009b", "category": "Doors" }
            }
        ]
    });

    let (project, written, updated) =
        convert_ir_to_bimc_project(&pulled_ir, None, Some("Tower RT")).unwrap();
    assert_eq!(written, 3);
    assert_eq!(updated, 0);
    assert_eq!(project["parameters"]["bimmux_sync_key"]["read_only"], true);
    assert_eq!(project["parameters"]["revit_unique_id"]["read_only"], true);

    // Write as real BIMCraft ZIP container and read back!
    let tmp = std::env::temp_dir().join("bimmux_stage3_roundtrip_test.bimc");
    write_bimc_file(&tmp, &project, false).unwrap();
    let reloaded = read_bimc_json(&tmp).unwrap();
    let _ = fs::remove_file(&tmp);

    let mut rt_ir = convert_bimc_project(&reloaded, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut rt_ir).unwrap();

    let els = rt_ir["elements"].as_array().unwrap();
    let wall = els.iter().find(|e| e["kind"] == "wall").unwrap();
    assert_eq!(wall["sync_key"], "studio/wall/core_north");
    assert_eq!(wall["revit"]["unique_id"], "7a8b9c0d-1111-2222-3333-444455556666-0001002a");
    assert_eq!(wall["parameters"]["Mark"], "W-01");
    assert!(wall["parameters"].get("bimmux_sync_key").is_none());

    let door = els.iter().find(|e| e["kind"] == "family_instance").unwrap();
    assert_eq!(door["sync_key"], "studio/door/main_entry");
    assert_eq!(door["revit"]["unique_id"], "7a8b9c0d-1111-2222-3333-444455556666-0001009b");
    assert_eq!(door["host_sync_key"], "studio/wall/core_north");

    // Verify --base merge updates existing wall in-place without duplicating elements
    let (merged, m_written, m_updated) =
        convert_ir_to_bimc_project(&pulled_ir, Some(reloaded), None).unwrap();
    assert_eq!(m_written, 3);
    assert_eq!(m_updated, 3);
    assert_eq!(merged["elements"].as_object().unwrap().len(), 3);
}

#[test]
fn reads_room_areas_custom_params_mass_and_property_line() {
    let project = json!({
        "format": 22,
        "room_area": "centerline",
        "types": {
            "wall": {
                "Ext200": { "thickness": 200.0 }
            }
        },
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "2": { "guid": "lvl-2", "category": "level", "name": "Level 2", "elevation": 3000.0 },
            "3": { "guid": "lvl-3", "category": "level", "name": "Level 3", "elevation": 6000.0 },
            // 6m x 4m room split into two 3m x 4m rooms by a roomseparator at x=3000
            "10": { "guid": "w1", "category": "wall", "type": "Ext200", "level": "lvl-1", "start": [0.0, 0.0], "end": [6000.0, 0.0] },
            "11": { "guid": "w2", "category": "wall", "type": "Ext200", "level": "lvl-1", "start": [6000.0, 0.0], "end": [6000.0, 4000.0] },
            "12": { "guid": "w3", "category": "wall", "type": "Ext200", "level": "lvl-1", "start": [6000.0, 4000.0], "end": [0.0, 4000.0] },
            "13": { "guid": "w4", "category": "wall", "type": "Ext200", "level": "lvl-1", "start": [0.0, 4000.0], "end": [0.0, 0.0] },
            "14": { "guid": "rs1", "category": "roomseparator", "level": "lvl-1", "start": [3000.0, 0.0], "end": [3000.0, 4000.0] },
            "20": {
                "guid": "rm1",
                "category": "room",
                "level": "lvl-1",
                "top_level": "lvl-2",
                "limit_offset": 0.0,
                "point": [1500.0, 2000.0],
                "name": "Living",
                "number": "101",
                "params": { "Apt_No": "A-01", "Apt_Type": "1К", "Area_Coeff": 1.0 }
            },
            "21": {
                "guid": "rm2",
                "category": "room",
                "level": "lvl-1",
                "top_level": "lvl-2",
                "limit_offset": 0.0,
                "point": [4500.0, 2000.0],
                "name": "Loggia",
                "number": "102",
                "params": { "Apt_No": "A-01", "Apt_Type": "1К", "Area_Coeff": 0.5 }
            },
            "30": {
                "guid": "ms1",
                "category": "mass",
                "name": "Tower A",
                "level": "lvl-1",
                "top_level": "lvl-3",
                "boundary": [[0.0, 0.0], [10000.0, 0.0], [10000.0, 10000.0], [0.0, 10000.0]],
                "params": { "Zone_Purpose": "Residential" }
            },
            "40": {
                "guid": "pl1",
                "category": "propertyline",
                "name": "Site Lot 1",
                "level": "lvl-1",
                "points": [[0.0, 0.0], [20000.0, 0.0], [20000.0, 15000.0], [0.0, 15000.0]]
            }
        }
    });

    let ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    let els = ir["elements"].as_array().unwrap();

    let rm1 = els.iter().find(|e| e["kind"] == "room" && e["name"] == "Living").unwrap();
    assert!((rm1["area_m2"].as_f64().unwrap() - 12.0).abs() < 0.05, "rm1={:?}", rm1);
    assert!((rm1["volume_m3"].as_f64().unwrap() - 36.0).abs() < 0.1);
    assert_eq!(rm1["parameters"]["Apt_No"], "A-01");
    assert_eq!(rm1["parameters"]["Apt_Type"], "1К");
    assert_eq!(rm1["parameters"]["Area_Coeff"], 1.0);

    let rm2 = els.iter().find(|e| e["kind"] == "room" && e["name"] == "Loggia").unwrap();
    assert!((rm2["area_m2"].as_f64().unwrap() - 12.0).abs() < 0.05);
    assert_eq!(rm2["parameters"]["Area_Coeff"], 0.5);

    let mass = els.iter().find(|e| e["kind"] == "mass").unwrap();
    // 10m x 10m across 2 levels (0m, 3m) = 200 m2 total slices, 600 m3 volume
    assert!((mass["area_m2"].as_f64().unwrap() - 200.0).abs() < 0.1);
    assert!((mass["volume_m3"].as_f64().unwrap() - 600.0).abs() < 0.1);
    assert_eq!(mass["mass_slices"].as_array().unwrap().len(), 2);
    assert_eq!(mass["parameters"]["Zone_Purpose"], "Residential");

    let plot = els.iter().find(|e| e["kind"] == "property_line").unwrap();
    assert!((plot["area_m2"].as_f64().unwrap() - 300.0).abs() < 0.1);
}

#[test]
fn arc105_unsupported_3d_categories_emit_warn_with_ids() {
    let project = json!({
        "uid": 10501,
        "elements": {
            "100000": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "100001": { "guid": "lvl-2", "category": "level", "name": "Level 2", "elevation": 3000.0 },
            "100002": { "guid": "cs-1", "category": "curtain_system", "level": "lvl-1" },
            "100003": { "guid": "st-1", "category": "sculpted_terrain", "level": "lvl-1" },
            "100004": { "guid": "st-2", "category": "sculpted_terrain", "level": "lvl-1" },
            "100006": { "guid": "dim-1", "category": "dimension" }
        }
    });

    let ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    let diags = ir["diagnostics"].as_array().unwrap();

    let find_warn = |cat: &str| {
        diags.iter().find(|d| {
            d["level"] == "warn"
                && d["code"] == "BIMCRAFT_UNSUPPORTED_3D_CATEGORY"
                && d["metrics"]["category"] == cat
        })
    };

    let w_cs = find_warn("curtain_system").expect("expected warn for curtain_system");
    assert_eq!(w_cs["metrics"]["bimcraft_ids"], json!(["100002"]));
    assert!(w_cs["message"].as_str().unwrap().contains("100002"));

    let w_terrain = find_warn("sculpted_terrain").expect("expected warn for sculpted_terrain");
    assert_eq!(w_terrain["metrics"]["bimcraft_ids"], json!(["100003", "100004"]));

    // Only the 2D dimension should be counted as non-3D skipped
    let info_skip = diags
        .iter()
        .find(|d| d["code"] == "BIMCRAFT_SKIPPED_NON_MODEL")
        .expect("expected info for 2D dimension");
    assert_eq!(info_skip["level"], "info");
    assert_eq!(info_skip["metrics"]["skipped"], 1);
}

#[test]
fn arc138_level_and_grid_default_keys_are_stable_across_rebuilds_and_never_collide() {
    let build = |prefix: &str| {
        json!({
            "uid": 13801,
            "elements": {
                "1": { "guid": format!("{prefix}-l1"), "category": "level", "name": "Этаж 1", "elevation": 0.0 },
                "2": { "guid": format!("{prefix}-l2"), "category": "level", "name": "Этаж 2", "elevation": 3300.0 },
                "3": { "guid": format!("{prefix}-l3"), "category": "level", "name": "Level 1", "elevation": 6600.0 },
                "4": { "guid": format!("{prefix}-l4"), "category": "level", "name": "Level_1", "elevation": 9900.0 },
                "5": { "guid": format!("{prefix}-l5"), "category": "level", "name": "Level 1", "elevation": 13200.0 },
                "6": { "guid": format!("{prefix}-l6"), "category": "level", "name": "Кровля", "elevation": 16500.0, "params": { "bimmux_sync_key": "custom/level/roof" } },
                "10": { "guid": format!("{prefix}-g1"), "category": "grid", "name": "1", "start": [0.0, 0.0], "end": [0.0, 10000.0] },
                "11": { "guid": format!("{prefix}-g2"), "category": "grid", "name": "1.1", "start": [3000.0, 0.0], "end": [3000.0, 10000.0] },
                "12": { "guid": format!("{prefix}-g3"), "category": "grid", "name": "A", "start": [0.0, 0.0], "end": [10000.0, 0.0] },
                "13": { "guid": format!("{prefix}-g4"), "category": "grid", "name": "А", "start": [0.0, 6000.0], "end": [10000.0, 6000.0] },
                "14": { "guid": format!("{prefix}-g5"), "category": "grid", "name": "Б1-1", "start": [0.0, 9000.0], "end": [10000.0, 9000.0] },
                "15": { "guid": format!("{prefix}-g6"), "category": "grid", "name": "Grid/1", "start": [6000.0, 0.0], "end": [6000.0, 10000.0] },
                "16": { "guid": format!("{prefix}-g7"), "category": "grid", "name": "Grid:1", "start": [9000.0, 0.0], "end": [9000.0, 10000.0] },
                "17": { "guid": format!("{prefix}-g8"), "category": "grid", "name": "1", "start": [12000.0, 0.0], "end": [12000.0, 10000.0] }
            }
        })
    };

    let mut ir_a = convert_bimc_project(&build("build-a-guid"), None, None, "internal", None, false).unwrap();
    let mut ir_b = convert_bimc_project(&build("build-b-guid"), None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir_a).unwrap();
    validate_and_enrich_ir(&mut ir_b).unwrap();

    let keys_of = |doc: &Value| -> Vec<(String, String, String)> {
        doc["elements"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| {
                (
                    e["extensions"]["bimcraft_id"].as_str().unwrap().to_string(),
                    e["kind"].as_str().unwrap().to_string(),
                    e["sync_key"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    };

    let ka = keys_of(&ir_a);
    let kb = keys_of(&ir_b);
    assert_eq!(ka.len(), 14);
    assert_eq!(ka, kb, "all 14 level/grid keys must match across rebuilds with new GUIDs");

    // All keys must be strictly unique (no collisions across Cyrillic/Latin, space/underscore, slash/colon, or duplicate names).
    let unique: HashSet<&str> = ka.iter().map(|(_, _, k)| k.as_str()).collect();
    assert_eq!(unique.len(), ka.len(), "duplicate keys found: {:?}", ka);

    // Explicit bimmux_sync_key still wins.
    let roof = ka.iter().find(|(id, _, _)| id == "6").unwrap();
    assert_eq!(roof.2, "custom/level/roof");

    // Pure ASCII safe names stay clean and readable; Cyrillic gets transliterated + hash.
    let g_lat_a = ka.iter().find(|(id, _, _)| id == "12").unwrap();
    let g_cyr_a = ka.iter().find(|(id, _, _)| id == "13").unwrap();
    assert_eq!(g_lat_a.2, "bimcraft/grid/A");
    assert!(g_cyr_a.2.starts_with("bimcraft/grid/A_"), "cyrillic grid key={}", g_cyr_a.2);
    assert_ne!(g_lat_a.2, g_cyr_a.2);

    let l_cyr = ka.iter().find(|(id, _, _)| id == "1").unwrap();
    assert!(l_cyr.2.starts_with("bimcraft/level/Etazh_1_"), "cyrillic level key={}", l_cyr.2);
}

#[test]
fn arc136_room_boundary_is_curve_loop_with_lines_and_arcs() {
    let project = json!({
        "uid": 13601,
        "room_area": "centerline",
        "types": {
            "wall": { "W200": { "thickness": 200.0 } }
        },
        "library": {
            "1": { "kind": "type:wall", "name": "W200", "guid": "wt-200" }
        },
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            // Straight 4m x 3m room
            "10": { "guid": "w1", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [0.0, 0.0], "end": [4000.0, 0.0] },
            "11": { "guid": "w2", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [4000.0, 0.0], "end": [4000.0, 3000.0] },
            "12": { "guid": "w3", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [4000.0, 3000.0], "end": [0.0, 3000.0] },
            "13": { "guid": "w4", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [0.0, 3000.0], "end": [0.0, 0.0] },
            "14": { "guid": "rm-rect", "category": "room", "level": "lvl-1", "point": [2000.0, 1500.0], "name": "RectRoom", "number": "101" },
            // Bay room with one -90 deg curved wall on top
            "20": { "guid": "bw1", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [10000.0, 0.0], "end": [14000.0, 0.0] },
            "21": { "guid": "bw2", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [14000.0, 0.0], "end": [14000.0, 4000.0] },
            "22": { "guid": "bw3", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [10000.0, 4000.0], "end": [14000.0, 4000.0], "arc": -90.0 },
            "23": { "guid": "bw4", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [10000.0, 4000.0], "end": [10000.0, 0.0] },
            "24": { "guid": "rm-bay", "category": "room", "level": "lvl-1", "point": [12000.0, 2000.0], "name": "BayRoom", "number": "102" }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();
    let els = ir["elements"].as_array().unwrap();

    let assert_closed_curve_loop = |bnd: &[Value]| {
        assert!(!bnd.is_empty());
        for (i, seg) in bnd.iter().enumerate() {
            let kind = seg["type"].as_str().expect("curve segment must have type");
            assert!(kind == "line" || kind == "arc", "unexpected curve type: {kind}");
            assert_eq!(seg["start"].as_array().unwrap().len(), 3);
            assert_eq!(seg["end"].as_array().unwrap().len(), 3);
            if kind == "arc" {
                assert_eq!(seg["mid"].as_array().unwrap().len(), 3);
            }
            let next = &bnd[(i + 1) % bnd.len()];
            let e = seg["end"].as_array().unwrap();
            let s = next["start"].as_array().unwrap();
            let gap = (0..3)
                .map(|k| (e[k].as_f64().unwrap() - s[k].as_f64().unwrap()).powi(2))
                .sum::<f64>()
                .sqrt();
            assert!(gap < 1e-3, "open gap {gap} between segments {i} and {}", (i + 1) % bnd.len());
        }
    };

    let rect = els.iter().find(|e| e["kind"] == "room" && e["name"] == "RectRoom").unwrap();
    let rect_bnd = rect["boundary"].as_array().unwrap();
    assert_eq!(rect_bnd.len(), 4, "rect_bnd={:?}", rect_bnd);
    assert!(rect_bnd.iter().all(|s| s["type"] == "line"));
    assert_closed_curve_loop(rect_bnd);

    let bay = els.iter().find(|e| e["kind"] == "room" && e["name"] == "BayRoom").unwrap();
    let bay_bnd = bay["boundary"].as_array().unwrap();
    assert_closed_curve_loop(bay_bnd);
    let arc_count = bay_bnd.iter().filter(|s| s["type"] == "arc").count();
    let line_count = bay_bnd.iter().filter(|s| s["type"] == "line").count();
    assert_eq!(arc_count, 1, "expected 1 arc segment in bay room boundary: {:?}", bay_bnd);
    assert_eq!(line_count, 3, "expected 3 line segments in bay room boundary: {:?}", bay_bnd);
}

#[test]
fn arc152_unenclosed_room_diagnostic_and_area_scheme_roundtrip() {
    let project = json!({
        "uid": 15201,
        "library": {
            "1": { "kind": "type:wall", "name": "W200", "guid": "wt-200" }
        },
        "types": {
            "wall": { "W200": { "thickness": 200.0 } }
        },
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            // Three walls + one non-room-bounding storefront leaves Room 101 unenclosed
            "2": { "guid": "w-1", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [0.0, 0.0], "end": [5000.0, 0.0], "height": 3000.0 },
            "3": { "guid": "w-2", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [5000.0, 0.0], "end": [5000.0, 4000.0], "height": 3000.0 },
            "4": { "guid": "w-3", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [5000.0, 4000.0], "end": [0.0, 4000.0], "height": 3000.0 },
            "5": { "guid": "w-4", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [0.0, 4000.0], "end": [0.0, 0.0], "height": 3000.0, "room_bounding": false },
            "6": { "guid": "rm-open", "category": "room", "level": "lvl-1", "point": [2500.0, 2000.0], "name": "Open Hall", "number": "101" },
            // Explicit area polygon with scheme and hole
            "7": {
                "guid": "ar-1",
                "category": "area",
                "level": "lvl-1",
                "name": "Gross Zone",
                "number": "A1",
                "area_scheme": "Gross Building",
                "boundary": [[0.0, 0.0], [10000.0, 0.0], [10000.0, 5000.0], [0.0, 5000.0]],
                "openings": [[[1000.0, 1000.0], [2000.0, 1000.0], [2000.0, 2000.0], [1000.0, 2000.0]]]
            }
        }
    });

    let ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    let diags = ir["diagnostics"].as_array().expect("diagnostics array");
    let unenclosed = diags
        .iter()
        .find(|d| d["code"] == "BIMCRAFT_ROOMS_UNENCLOSED")
        .expect("BIMCRAFT_ROOMS_UNENCLOSED warning");
    assert_eq!(unenclosed["metrics"]["unenclosed_rooms"], 1);

    let els = ir["elements"].as_array().unwrap();
    let area = els
        .iter()
        .find(|e| e["kind"] == "area" && e["name"] == "Gross Zone")
        .expect("area element");
    assert_eq!(area["area_scheme"], "Gross Building");
    assert_eq!(area["parameters"]["AreaScheme"], "Gross Building");
    // 50 m2 outer - 1 m2 opening = 49 m2
    assert!((area["area_m2"].as_f64().unwrap() - 49.0).abs() < 0.01);
    assert_eq!(area["boundary"].as_array().unwrap().len(), 4);
    assert_eq!(area["openings"].as_array().unwrap().len(), 1);

    // BIMCraft has no area element: neither the IR area nor one left in the base project is written.
    let res = convert_ir_to_bimc_project_with_diagnostics(&ir, Some(project), None).unwrap();
    assert!(res.written >= 2);
    assert_eq!(res.skipped, 1);
    let elems = res.project["elements"].as_object().unwrap();
    assert!(elems.values().all(|e| e["category"] != "area"));
    let dropped = res
        .diagnostics
        .iter()
        .find(|d| d["code"] == "BIMCRAFT_WRITE_ELEMENTS_DROPPED")
        .expect("area reported");
    assert!(dropped["message"].as_str().unwrap().contains("BIMCraft has no area element"));
    assert!(res.diagnostics.iter().any(|d| d["code"] == "BIMCRAFT_BASE_AREAS_REMOVED"));
}

#[test]
fn arc212_non_model_tags_of_bimcraft_are_not_reported_as_unsupported_3d() {
    let tags = [
        "line", "region", "planview", "detail", "image", "table", "detailgroup", "repeatingdetail",
        "northarrow", "dimension3d", "rebardetail", "panelschedule", "text", "detail_line",
    ];
    let mut elements = Map::new();
    for (i, tag) in tags.iter().enumerate() {
        elements.insert(i.to_string(), json!({ "guid": format!("g-{i}"), "category": tag }));
    }
    let project = json!({ "uid": 21202, "elements": elements });
    let ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    let diags = ir["diagnostics"].as_array().unwrap();
    assert!(!diags.iter().any(|d| d["message"].as_str().unwrap_or("").contains("unsupported 3D")));
    let skipped = diags.iter().find(|d| d["code"] == "BIMCRAFT_SKIPPED_NON_MODEL").unwrap();
    assert_eq!(skipped["metrics"]["skipped"], tags.len());
}

#[test]
fn arc153_floor_structural_flag_propagates_and_prevents_gfa_double_count() {
    let project = json!({
        "uid": 15301,
        "library": {
            "1": { "kind": "type:floor", "name": "Concrete Slab 200", "guid": "ft-slab" },
            "2": { "kind": "type:floor", "name": "Floor Layer 50", "guid": "ft-finish" }
        },
        "types": {
            "floor": {
                "Concrete Slab 200": { "thickness": 200.0 },
                "Floor Layer 50": { "thickness": 50.0 }
            }
        },
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "2": {
                "guid": "fl-struct",
                "category": "floor",
                "type": "ft-slab",
                "level": "lvl-1",
                "offset": -50.0,
                "structural": true,
                "boundary": [[0.0, 0.0], [10000.0, 0.0], [10000.0, 8000.0], [0.0, 8000.0]]
            },
            "3": {
                "guid": "fl-finish",
                "category": "floor",
                "type": "ft-finish",
                "level": "lvl-1",
                "offset": 0.0,
                "boundary": [[0.0, 0.0], [10000.0, 0.0], [10000.0, 8000.0], [0.0, 8000.0]]
            }
        }
    });

    let ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    let els = ir["elements"].as_array().unwrap();
    let fl_struct = els
        .iter()
        .find(|e| e["extensions"]["bimcraft_id"] == "2")
        .unwrap();
    let fl_finish = els
        .iter()
        .find(|e| e["extensions"]["bimcraft_id"] == "3")
        .unwrap();
    assert_eq!(fl_struct["structural"], json!(true));
    assert_eq!(fl_finish["structural"], json!(false));

    // Verify metrics engine GFA anti-double-count uses the propagated structural flags -> 80 m2, not 160 m2
    let rules = bimmux_workspace::config::default_international_classify_rules();
    let dash = bimmux_workspace::config::DashboardConfig::default();
    let report = bimmux_workspace::metrics::compute_metrics_report(
        &ir,
        "iso-9836",
        &rules,
        &dash,
        3000.0,
        &std::collections::HashSet::new(),
        None,
        false,
        true,
        None,
    )
    .unwrap();
    let gfa = report.metrics.iter().find(|m| m.id == "gfa").unwrap();
    assert!(
        (gfa.value.unwrap() - 80.0).abs() < 0.05,
        "expected GFA=80 m2 without finish double-count, got {:?}",
        gfa.value
    );

    // Roundtrip IR -> BIMCraft preserves structural: true and omits false
    let (rt_bimc, _, _) = convert_ir_to_bimc_project(&ir, None, None).unwrap();
    let rt_floors: Vec<&Value> = rt_bimc["elements"]
        .as_object()
        .unwrap()
        .values()
        .filter(|e| e["category"] == "floor")
        .collect();
    assert_eq!(rt_floors.len(), 2);
    assert_eq!(
        rt_floors
            .iter()
            .filter(|f| f.get("structural").and_then(Value::as_bool) == Some(true))
            .count(),
        1
    );
}

#[test]
fn arc162_low_positive_heights_pass_unchanged_and_non_positive_warns() {
    let project = json!({
        "uid": 16201,
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "L1", "elevation": 0.0 },
            "2": { "guid": "lvl-2", "category": "level", "name": "L2", "elevation": 3000.0 },
            // Positive heights < 100 mm (including < 10 mm) must pass through unchanged
            "3": { "guid": "w-5", "category": "wall", "level": "lvl-1", "start": [0.0, 0.0], "end": [3000.0, 0.0], "height": 5.0 },
            "4": { "guid": "w-14", "category": "wall", "level": "lvl-1", "start": [0.0, 1000.0], "end": [3000.0, 1000.0], "height": 14.2, "base_offset": 3000.0 },
            "5": { "guid": "w-99", "category": "wall", "level": "lvl-1", "start": [0.0, 2000.0], "end": [3000.0, 2000.0], "height": 99.0 },
            "6": { "guid": "c-40", "category": "column", "level": "lvl-1", "at": [1000.0, 3000.0], "height": 40.0 },
            "7": { "guid": "m-35", "category": "mass", "level": "lvl-1", "boundary": [[0.0, 4000.0], [1000.0, 4000.0], [1000.0, 5000.0], [0.0, 5000.0]], "height": 35.0 },
            // Zero and negative heights must emit warnings naming each element
            "8": { "guid": "w-zero", "category": "wall", "level": "lvl-1", "start": [0.0, 6000.0], "end": [3000.0, 6000.0], "height": 0.0 },
            "9": { "guid": "w-neg", "category": "wall", "level": "lvl-1", "start": [0.0, 7000.0], "end": [3000.0, 7000.0], "height": -25.0 },
            "10": { "guid": "c-inv", "category": "column", "level": "lvl-2", "top_level": "lvl-1", "at": [2000.0, 3000.0], "height": 3000.0 },
            "11": { "guid": "m-zero", "category": "mass", "level": "lvl-1", "boundary": [[0.0, 8000.0], [1000.0, 8000.0], [1000.0, 9000.0], [0.0, 9000.0]], "height": 0.0 }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();
    let els = ir["elements"].as_array().unwrap();

    let by_id = |id: &str| els.iter().find(|e| e["extensions"]["bimcraft_id"] == id);
    assert!((by_id("3").unwrap()["height"].as_f64().unwrap() - 5.0).abs() < 1e-6);
    assert!((by_id("4").unwrap()["height"].as_f64().unwrap() - 14.2).abs() < 1e-6);
    assert!((by_id("5").unwrap()["height"].as_f64().unwrap() - 99.0).abs() < 1e-6);
    assert!((by_id("6").unwrap()["height"].as_f64().unwrap() - 40.0).abs() < 1e-6);
    assert!((by_id("7").unwrap()["height"].as_f64().unwrap() - 35.0).abs() < 1e-6);

    // Zero/negative elements must not be silently clamped into positive elements
    assert!(by_id("8").is_none());
    assert!(by_id("9").is_none());
    assert!(by_id("10").is_none());
    assert!(by_id("11").is_none());

    // Each zero/negative element produces a warn diagnostic naming its bimcraft_id and sync_key
    let warns: Vec<&Value> = ir["diagnostics"]
        .as_array()
        .expect("diagnostics")
        .iter()
        .filter(|d| d["code"] == "BIMCRAFT_NON_POSITIVE_HEIGHT" && d["level"] == "warn")
        .collect();
    assert_eq!(warns.len(), 4, "expected 4 non-positive height warnings, got {:?}", warns);
    for id in ["8", "9", "10", "11"] {
        assert!(
            warns.iter().any(|w| {
                w["metrics"]["bimcraft_id"] == id
                    && w["message"].as_str().is_some_and(|m| m.contains(id))
            }),
            "missing warning naming element id {}",
            id
        );
    }
}

#[test]
fn property_line_follows_the_terrain_and_keeps_its_corners_on_write() {
    let project = json!({
        "format_version": 1,
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "L1", "elevation": 0.0 },
            "2": {
                "guid": "topo-1", "category": "toposolid", "level": "lvl-1",
                "boundary": [[0.0, 0.0], [10000.0, 0.0], [10000.0, 10000.0], [0.0, 10000.0]],
                "shape": { "points": [{ "at": [0.0, 0.0], "z": 0.0 }, { "at": [10000.0, 0.0], "z": 0.0 },
                                      { "at": [10000.0, 10000.0], "z": 0.0 }, { "at": [0.0, 10000.0], "z": 0.0 },
                                      { "at": [5000.0, 0.0], "z": 600.0 }, { "at": [5000.0, 10000.0], "z": 600.0 }] }
            },
            "3": {
                "guid": "plot-1", "category": "propertyline", "name": "Lot", "level": "lvl-1",
                "points": [[1000.0, 1000.0], [9000.0, 1000.0], [9000.0, 9000.0], [1000.0, 9000.0]]
            }
        }
    });
    let ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    let plot = ir["elements"].as_array().unwrap().iter().find(|e| e["kind"] == "property_line").unwrap().clone();
    let ring = plot["boundary"].as_array().unwrap();
    let top = ring.iter().map(|p| p[2].as_f64().unwrap()).fold(f64::MIN, f64::max);
    assert!((top - 600.0).abs() < 6.0, "{ring:?}");
    assert!(ring.len() > 4, "{ring:?}");

    let fresh = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    let written = fresh.project["elements"].as_object().unwrap().values()
        .find(|e| e["category"] == "propertyline").unwrap().clone();
    assert_eq!(written["points"].as_array().unwrap().len(), 4, "{written}");

    // BIMCraft has no arcs in a property line: an arc is written as points, not as one chord.
    let mut round = ir.clone();
    let plot = round["elements"].as_array_mut().unwrap().iter_mut().find(|e| e["kind"] == "property_line").unwrap();
    plot["boundary"] = json!([
        { "type": "arc", "start": [0, 0, 0], "mid": [5000, 5000, 0], "end": [10000, 0, 0] },
        { "type": "line", "start": [10000, 0, 0], "end": [0, 0, 0] }
    ]);
    let fresh = convert_ir_to_bimc_project_with_diagnostics(&round, None, None).unwrap();
    let written = fresh.project["elements"].as_object().unwrap().values()
        .find(|e| e["category"] == "propertyline").unwrap().clone();
    let top = written["points"].as_array().unwrap().iter().map(|p| p[1].as_f64().unwrap()).fold(f64::MIN, f64::max);
    assert!((top - 5000.0).abs() < 1.0, "{written}");
}

#[test]
fn arc183_leafless_openings_and_property_line_roundtrip() {
    let project = json!({
        "uid": 18311,
        "library": {
            "1": { "kind": "type:wall", "name": "W200", "guid": "tw-200" },
            "2": { "kind": "family", "name": "DoorOpening", "guid": "f-do" },
            "3": { "kind": "family-type", "name": "DoorOpening: 1100 x 2200", "guid": "ft-do" },
            "4": { "kind": "family", "name": "WinOpening", "guid": "f-wo" },
            "5": { "kind": "family-type", "name": "WinOpening: 1500 x 1200", "guid": "ft-wo" }
        },
        "types": {
            "wall": { "W200": { "thickness": 200.0 } },
            "floor": {},
            "door": {},
            "window": {}
        },
        "families": {
            "DoorOpening": {
                "category": "door",
                "parameters": [
                    { "name": "Width", "kind": "length", "value": 1100.0 },
                    { "name": "Height", "kind": "length", "value": 2200.0 }
                ],
                "types": { "1100 x 2200": { "Width": 1100.0, "Height": 2200.0 } },
                "forms": []
            },
            "WinOpening": {
                "category": "window",
                "parameters": [
                    { "name": "Width", "kind": "length", "value": 1500.0 },
                    { "name": "Height", "kind": "length", "value": 1200.0 }
                ],
                "types": { "1500 x 1200": { "Width": 1500.0, "Height": 1200.0 } },
                "forms": []
            }
        },
        "elements": {
            "100001": { "guid": "lvl-1", "category": "level", "name": "L1", "elevation": 0.0 },
            "100002": { "guid": "w-1", "category": "wall", "type": "tw-200", "level": "lvl-1", "start": [0.0, 0.0], "end": [8000.0, 0.0], "height": 3000.0 },
            "100003": { "guid": "op-d", "category": "door", "family": "f-do", "type": "ft-do", "host": "w-1", "offset": 2000.0, "sill": 0.0, "mark": "OP-D1" },
            "100004": { "guid": "op-w", "category": "window", "family": "f-wo", "type": "ft-wo", "host": "w-1", "offset": 5500.0, "sill": 900.0, "mark": "OP-W1" },
            "100005": { "guid": "pl-1", "category": "propertyline", "name": "Lot Alpha", "level": "lvl-1", "points": [[0.0, 0.0], [10000.0, 0.0], [10000.0, 5000.0], [0.0, 5000.0]] }
        }
    });

    let ir1 = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    let fresh = convert_ir_to_bimc_project_with_diagnostics(&ir1, None, None).unwrap();
    assert_eq!(fresh.skipped, 0);
    assert_eq!(fresh.empty_body, 0, "leafless openings are intentionally form-less and must not trigger empty_body");

    let elems = fresh.project["elements"].as_object().unwrap();
    let door_op = elems.values().find(|e| e["category"] == "door").unwrap();
    assert!((door_op["offset"].as_f64().unwrap() - 2000.0).abs() < 1e-3);
    assert!((door_op["sill"].as_f64().unwrap() - 0.0).abs() < 1e-3);
    assert_eq!(door_op["mark"], "OP-D1");
    let win_op = elems.values().find(|e| e["category"] == "window").unwrap();
    assert!((win_op["offset"].as_f64().unwrap() - 5500.0).abs() < 1e-3);
    assert!((win_op["sill"].as_f64().unwrap() - 900.0).abs() < 1e-3);
    assert_eq!(win_op["mark"], "OP-W1");

    let pl = elems.values().find(|e| e["category"] == "propertyline").unwrap();
    assert_eq!(pl["name"], "Lot Alpha");
    assert_eq!(pl["points"].as_array().unwrap().len(), 4);
    assert!(pl.get("params").is_none(), "PropertyLine has deny_unknown_fields and no params");

    // Re-read preserves both leafless openings and the property line
    let ir2 = convert_bimc_project(&fresh.project, None, None, "internal", None, false).unwrap();
    let els2 = ir2["elements"].as_array().unwrap();
    assert_eq!(els2.iter().filter(|e| e["kind"] == "opening").count(), 2);
    let pl2 = els2.iter().find(|e| e["kind"] == "property_line").unwrap();
    assert_eq!(pl2["name"], "Lot Alpha");
    assert!((pl2["area_m2"].as_f64().unwrap() - 50.0).abs() < 1e-3);
}
