use super::*;

#[test]
fn arc111_column_top_offset_roundtrips_bimc_ir_bimc_and_defaults_old_ir_to_zero() {
    let project = json!({
        "uid": 11101,
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "2": { "guid": "lvl-2", "category": "level", "name": "Level 2", "elevation": 3800.0 },
            "3": {
                "guid": "col-1",
                "category": "structuralcolumn",
                "level": "lvl-1",
                "top_level": "lvl-2",
                "at": [1500.0, 2500.0],
                "height": 3000.0,
                "base_offset": -150.0,
                "top_offset": -250.0
            }
        }
    });

    // 1. BIMCraft -> IR preserves top_offset
    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();
    let col = ir["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["kind"] == "column")
        .unwrap();
    assert_eq!(col["top_level"].as_str(), Some("Level 2"));
    assert!(
        (col.get("top_offset").and_then(Value::as_f64).unwrap_or(f64::NAN) - (-250.0)).abs() < 1e-3,
        "expected column top_offset=-250 in IR, got {:?}",
        col.get("top_offset")
    );

    // 2. IR -> BIMCraft preserves top_level and top_offset
    let (bimc_out, _, _) = convert_ir_to_bimc_project(&ir, None, Some("roundtrip")).unwrap();
    let bimc_col = bimc_out["elements"]
        .as_object()
        .unwrap()
        .values()
        .find(|e| e["category"] == "structuralcolumn" || e["category"] == "column")
        .unwrap();
    assert!(
        bimc_col.get("top_level").and_then(Value::as_str).is_some(),
        "expected top_level GUID in written BIMCraft column: {:?}",
        bimc_col
    );
    assert!(
        (bimc_col.get("top_offset").and_then(Value::as_f64).unwrap_or(f64::NAN) - (-250.0)).abs() < 1e-3,
        "expected top_offset=-250 in written BIMCraft column: {:?}",
        bimc_col
    );

    // 3. Re-reading written BIMCraft preserves top_level, top_offset, and height
    let mut ir2 = convert_bimc_project(&bimc_out, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir2).unwrap();
    let col2 = ir2["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["kind"] == "column")
        .unwrap();
    assert_eq!(col2["top_level"].as_str(), Some("Level 2"));
    assert!((col2["top_offset"].as_f64().unwrap() - (-250.0)).abs() < 1e-3);
    assert!((col2["height"].as_f64().unwrap() - 3700.0).abs() < 1e-3);

    // 4. Legacy IR without top_offset defaults cleanly to 0
    let legacy_ir = json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            { "sync_key": "lvl/2", "kind": "level", "name": "Level 2", "elevation": 3800.0 },
            {
                "sync_key": "col/legacy",
                "kind": "column",
                "level": "Level 1",
                "top_level": "Level 2",
                "base_point": [0.0, 0.0, 0.0],
                "structural": true
            }
        ]
    });
    let (legacy_bimc, _, _) = convert_ir_to_bimc_project(&legacy_ir, None, None).unwrap();
    let legacy_col = legacy_bimc["elements"]
        .as_object()
        .unwrap()
        .values()
        .find(|e| e["category"] == "structuralcolumn" || e["category"] == "column")
        .unwrap();
    assert!((legacy_col.get("top_offset").and_then(Value::as_f64).unwrap_or(0.0)).abs() < 1e-6);
}

#[test]
fn arc116_column_emits_width_and_depth_mm_from_bimcraft_type() {
    let project = json!({
        "uid": 11601,
        "library": {
            "100": { "kind": "type:column", "name": "K1_Rect", "guid": "col-type-1" }
        },
        "types": {
            "column": {
                "K1_Rect": { "width": 600.0, "depth": 300.0, "round": false }
            }
        },
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "2": { "guid": "lvl-2", "category": "level", "name": "Level 2", "elevation": 3600.0 },
            "3": {
                "guid": "col-1",
                "category": "structuralcolumn",
                "type": "col-type-1",
                "level": "lvl-1",
                "top_level": "lvl-2",
                "at": [5000.0, 2000.0],
                "angle": 90.0,
                "base_offset": -300.0,
                "top_offset": -200.0
            }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();
    let col = ir["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["kind"] == "column")
        .unwrap();
    assert_eq!(col.get("width_mm").and_then(Value::as_f64), Some(600.0));
    assert_eq!(col.get("depth_mm").and_then(Value::as_f64), Some(300.0));
    assert_eq!(col.get("rotation_deg").and_then(Value::as_f64), Some(90.0));
}

#[test]
fn arc163_curtain_cell_leaves_stand_on_grid_plane_across_directions_flips_and_mullions() {
    // Vertical mullion depth=220 offset_y=+90 (front=200, back=20),
    // horizontal mullion depth=100 offset_y=-30 (front=20, back=80),
    // panel thickness=24 offset=+15 (front=27, back=-3).
    // Envelope: front=200, back=80, thickness=280.
    // Grid plane from wall location line:
    //   exterior-finish -> -200, interior-finish -> +80, centre -> -60.
    // Leaf family has asymmetric Y profile [-22.5, +47.5] so flip_facing shifts the bbox.
    let leaf_forms = json!([
        {
            "from": 0.0, "to": 2400.0, "material": "Metal",
            "sketch": [
                { "start": [-500.0, -22.5], "end": [-440.0, -22.5] },
                { "start": [-440.0, -22.5], "end": [-440.0, 47.5] },
                { "start": [-440.0, 47.5], "end": [-500.0, 47.5] },
                { "start": [-500.0, 47.5], "end": [-500.0, -22.5] }
            ]
        },
        {
            "from": 0.0, "to": 2400.0, "material": "Metal",
            "sketch": [
                { "start": [440.0, -22.5], "end": [500.0, -22.5] },
                { "start": [500.0, -22.5], "end": [500.0, 47.5] },
                { "start": [500.0, 47.5], "end": [440.0, 47.5] },
                { "start": [440.0, 47.5], "end": [440.0, -22.5] }
            ]
        }
    ]);
    let cos30 = 30.0_f64.to_radians().cos();
    let sin30 = 30.0_f64.to_radians().sin();
    let project = json!({
        "uid": 16301,
        "library": {
            "1": { "kind": "type:wall", "name": "CW_Two", "guid": "wt-cw" },
            "2": { "kind": "type:wall", "name": "Solid_200", "guid": "wt-solid" },
            "3": { "kind": "type:mullion", "name": "V_Deep", "guid": "m-v" },
            "4": { "kind": "type:mullion", "name": "H_Shallow", "guid": "m-h" },
            "5": { "kind": "type:curtainpanel", "name": "Glazed_Off", "guid": "p-g" },
            "6": { "kind": "family", "name": "CW door", "guid": "fam-door" },
            "7": { "kind": "family", "name": "CW window", "guid": "fam-win" }
        },
        "types": {
            "mullion": {
                "V_Deep": { "profile": { "kind": "rectangular", "width": 60.0, "depth": 220.0 }, "offset_y": 90.0 },
                "H_Shallow": { "profile": { "kind": "rectangular", "width": 40.0, "depth": 100.0 }, "offset_y": -30.0 }
            },
            "curtain_panel": {
                "Glazed_Off": { "thickness": 24.0, "offset": 15.0 }
            },
            "wall": {
                "Solid_200": { "thickness": 200.0 },
                "CW_Two": {
                    "thickness": 280.0,
                    "curtain": {
                        "columns": { "segments": [1000.0, 1000.0, 1000.0], "fit": "flexible", "justify": "start" },
                        "rows": { "segments": [2400.0], "fit": "flexible", "justify": "start" },
                        "panels": [["p-g", "p-g", "p-g"]],
                        "vertical": [[{"type": "m-v"}, {"type": "m-v"}, {"type": "m-v"}]],
                        "horizontal": [[{"type": "m-h"}, {"type": "m-h"}, {"type": "m-h"}]],
                        "borders": {
                            "left": {"type": "m-v"}, "right": {"type": "m-v"},
                            "bottom": {"type": "m-h"}, "top": {"type": "m-h"}
                        }
                    }
                }
            }
        },
        "families": {
            "CW door": {
                "category": "door",
                "parameters": [{ "name": "Width", "kind": "length" }, { "name": "Height", "kind": "length" }],
                "types": { "T": { "Width": 1000.0, "Height": 2400.0 } },
                "forms": leaf_forms
            },
            "CW window": {
                "category": "window",
                "parameters": [{ "name": "Width", "kind": "length" }, { "name": "Height", "kind": "length" }],
                "types": { "T": { "Width": 1000.0, "Height": 2400.0 } },
                "forms": leaf_forms
            }
        },
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            // Curtain wall along +X, exterior-finish -> grid plane at y = -200
            "2": {
                "guid": "cw-x", "category": "wall", "type": "wt-cw", "level": "lvl-1",
                "start": [0.0, 0.0], "end": [3000.0, 0.0], "height": 2400.0, "location": "exterior-finish",
                "curtain": { "openings": [[0, 0], [2, 0]] }
            },
            "3": {
                "guid": "win-x", "category": "window", "family": "fam-win", "type": "T",
                "host": "cw-x", "cell": { "column": 0, "row": 0 }, "flip_facing": false, "flip_hand": false
            },
            "4": {
                "guid": "door-x-flip", "category": "door", "family": "fam-door", "type": "T",
                "host": "cw-x", "cell": { "column": 2, "row": 0 }, "flip_facing": true, "flip_hand": false
            },
            // Curtain wall at 30 deg, interior-finish -> grid plane shifted +80 along left normal (-sin30, cos30)
            "5": {
                "guid": "cw-30", "category": "wall", "type": "wt-cw", "level": "lvl-1",
                "start": [0.0, 4000.0], "end": [3000.0 * cos30, 4000.0 + 3000.0 * sin30], "height": 2400.0,
                "location": "interior-finish",
                "curtain": { "openings": [[1, 0]] }
            },
            "6": {
                "guid": "door-30-flip", "category": "door", "family": "fam-door", "type": "T",
                "host": "cw-30", "cell": { "column": 1, "row": 0 }, "flip_facing": true, "flip_hand": false
            },
            // Ordinary solid wall, exterior-finish -> wall middle at y = 8000 - 100 = 7900
            "7": {
                "guid": "w-solid", "category": "wall", "type": "wt-solid", "level": "lvl-1",
                "start": [0.0, 8000.0], "end": [3000.0, 8000.0], "height": 3000.0, "location": "exterior-finish"
            },
            "8": {
                "guid": "door-solid", "category": "door", "family": "fam-door", "type": "T",
                "host": "w-solid", "offset": 1500.0, "sill": 0.0, "flip_facing": false, "flip_hand": false
            }
        }
    });

    let ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    let level_z = HashMap::from([("level 1".to_string(), 0.0)]);
    let ctx = bimmux_geom::v03::IrV03Context::from_doc(&ir, 1.0, &level_z);
    let els = ir["elements"].as_array().unwrap();
    let by_id = |id: &str| els.iter().find(|e| e["extensions"]["bimcraft_id"] == id).unwrap();

    let mesh_bbox = |el: &Value| -> ([f64; 3], [f64; 3]) {
        let parts = bimmux_geom::v03::build_family_instance_v03_parts(el, &ctx, 1.0, 0.0, [1.0; 4]);
        assert!(!parts.is_empty());
        let mut mn = [f64::INFINITY; 3];
        let mut mx = [f64::NEG_INFINITY; 3];
        for ((verts, _), _, _) in parts {
            for v in verts {
                for k in 0..3 {
                    mn[k] = mn[k].min(v[k]);
                    mx[k] = mx[k].max(v[k]);
                }
            }
        }
        (mn, mx)
    };

    // 1. Curtain wall along +X (exterior-finish): IR curve at y=-200; mullions & panels keep exact world Y.
    assert!((by_id("2")["curve"]["start"][1].as_f64().unwrap() - (-200.0)).abs() < 1e-3);
    let cw_parts = bimmux_geom::curtain::curtain_parts(by_id("2"), &ctx.curtain, 1.0).unwrap();
    let (mut cw_y_min, mut cw_y_max) = (f64::INFINITY, f64::NEG_INFINITY);
    let hw = ctx.host_walls.get(&by_id("2")["sync_key"].as_str().unwrap().to_lowercase()).unwrap();
    for p in cw_parts {
        let (verts, _) = p.mesh(hw.p0, hw.dir_xy);
        for v in verts {
            cw_y_min = cw_y_min.min(v[1]);
            cw_y_max = cw_y_max.max(v[1]);
        }
    }
    // Envelope spans [-280, 0] in world Y (exterior face at 0, interior face at -280).
    assert!((cw_y_min - (-280.0)).abs() < 1e-3 && (cw_y_max - 0.0).abs() < 1e-3, "got [{cw_y_min}, {cw_y_max}]");

    // 2. Unflipped curtain window on cw-x: y in [-200 - 22.5, -200 + 47.5] = [-222.5, -152.5].
    let (mn, mx) = mesh_bbox(by_id("3"));
    assert!((mn[1] - (-222.5)).abs() < 1e-3 && (mx[1] - (-152.5)).abs() < 1e-3, "got [{}, {}]", mn[1], mx[1]);

    // 3. Flipped curtain door on cw-x: flips around grid plane y=-200 -> [-200 - 47.5, -200 + 22.5] = [-247.5, -177.5].
    let (mn, mx) = mesh_bbox(by_id("4"));
    assert!((mn[1] - (-247.5)).abs() < 1e-3 && (mx[1] - (-177.5)).abs() < 1e-3, "got [{}, {}]", mn[1], mx[1]);

    // 4. 30-degree curtain wall (interior-finish, grid_plane = +80) with flip_facing=true:
    // Across-wall projection (p - start_loc) . left_n must span [80 - 47.5, 80 + 22.5] = [32.5, 102.5].
    let left_30 = [-sin30, cos30];
    let parts30 = bimmux_geom::v03::build_family_instance_v03_parts(by_id("6"), &ctx, 1.0, 0.0, [1.0; 4]);
    let (mut n_min, mut n_max) = (f64::INFINITY, f64::NEG_INFINITY);
    for ((verts, _), _, _) in parts30 {
        for v in verts {
            let proj = (v[0] - 0.0) * left_30[0] + (v[1] - 4000.0) * left_30[1];
            n_min = n_min.min(proj);
            n_max = n_max.max(proj);
        }
    }
    assert!((n_min - 32.5).abs() < 1e-3 && (n_max - 102.5).abs() < 1e-3, "30deg flipped got [{n_min}, {n_max}]");

    // 5. Ordinary door in solid wall (exterior-finish, thickness 200) is unchanged: middle at y=7900.
    let (mn, mx) = mesh_bbox(by_id("8"));
    assert!((mn[1] - (7900.0 - 22.5)).abs() < 1e-3 && (mx[1] - (7900.0 + 47.5)).abs() < 1e-3, "solid got [{}, {}]", mn[1], mx[1]);
}

#[test]
fn arc159_structural_column_reads_types_structural_column_and_roundtrips() {
    let project = json!({
        "uid": 15901,
        "library": {
            "100": { "kind": "type:structuralcolumn", "name": "Pylon_Long", "guid": "sc-type-1" },
            "101": { "kind": "type:structuralcolumn", "name": "Pylon_400x400", "guid": "sc-type-2" }
        },
        "types": {
            "column": {
                "Rectangular 400 x 400": { "width": 400.0, "depth": 400.0, "round": false }
            },
            "structural_column": {
                "Pylon_Long": { "width": 300.0, "depth": 5000.0, "round": false },
                "Pylon_400x400": { "width": 250.0, "depth": 3600.0, "round": false }
            }
        },
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "L1", "elevation": 0.0 },
            "2": {
                "guid": "col-long",
                "category": "structuralcolumn",
                "type": "sc-type-1",
                "level": "lvl-1",
                "at": [0.0, 0.0],
                "angle": 0.0,
                "height": 3400.0,
                "base_offset": 0.0
            },
            "3": {
                "guid": "col-named",
                "category": "structuralcolumn",
                "type": "sc-type-2",
                "level": "lvl-1",
                "at": [5000.0, 0.0],
                "angle": 90.0,
                "height": 3400.0,
                "base_offset": -150.0
            }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();

    let warn_count = ir
        .get("diagnostics")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter(|d| d["level"] == "warn").count())
        .unwrap_or(0);
    assert_eq!(warn_count, 0, "known structural column types must not emit warnings");

    let els = ir["elements"].as_array().unwrap();
    let c1 = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "2").unwrap();
    let c2 = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "3").unwrap();
    assert_eq!(c1["width_mm"].as_f64(), Some(300.0));
    assert_eq!(c1["depth_mm"].as_f64(), Some(5000.0));
    assert_eq!(c2["width_mm"].as_f64(), Some(250.0));
    assert_eq!(c2["depth_mm"].as_f64(), Some(3600.0));

    // Geometry crate must honor explicit dims > 2500mm and ignore misleading type name
    assert_eq!(bimmux_geom::resolve_column_dims_mm(c1, 1.0, None), (300.0, 5000.0));
    assert_eq!(bimmux_geom::resolve_column_dims_mm(c2, 1.0, None), (250.0, 3600.0));

    // Reverse direction (bimcraft write -> bimcraft read) round-trips width_mm and depth_mm
    let (bimc_rt, _, _) = convert_ir_to_bimc_project(&ir, None, None).unwrap();
    let mut ir2 = convert_bimc_project(&bimc_rt, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir2).unwrap();
    let els2 = ir2["elements"].as_array().unwrap();
    let c1_rt = els2.iter().find(|e| e["type_name"] == "Pylon_Long").unwrap();
    let c2_rt = els2.iter().find(|e| e["type_name"] == "Pylon_400x400").unwrap();
    assert_eq!(c1_rt["width_mm"].as_f64(), Some(300.0));
    assert_eq!(c1_rt["depth_mm"].as_f64(), Some(5000.0));
    assert_eq!(c2_rt["width_mm"].as_f64(), Some(250.0));
    assert_eq!(c2_rt["depth_mm"].as_f64(), Some(3600.0));
}

#[test]
fn arc159_column_unknown_size_emits_warning_naming_element() {
    let project = json!({
        "uid": 15902,
        "library": {
            "100": { "kind": "type:structuralcolumn", "name": "MysteryPylon", "guid": "sc-missing" }
        },
        "types": {
            "structural_column": {}
        },
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "L1", "elevation": 0.0 },
            "42": {
                "guid": "col-unknown-guid",
                "category": "structuralcolumn",
                "type": "sc-missing",
                "level": "lvl-1",
                "at": [1000.0, 2000.0],
                "height": 3400.0
            }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();

    let col = ir["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["kind"] == "column")
        .unwrap();
    let sk = col["sync_key"].as_str().unwrap();
    assert!(col.get("width_mm").is_none());
    assert!(col.get("depth_mm").is_none());

    let diags = ir["diagnostics"].as_array().expect("expected diagnostics");
    let warn = diags
        .iter()
        .find(|d| d["level"] == "warn" && d["code"] == "BIMCRAFT_COLUMN_SIZE_UNKNOWN")
        .expect("expected BIMCRAFT_COLUMN_SIZE_UNKNOWN warning");
    let msg = warn["message"].as_str().unwrap();
    assert!(msg.contains(sk), "warning must name sync_key '{}', got: {}", sk, msg);
    assert!(msg.contains("42"), "warning must name bimcraft_id '42', got: {}", msg);
    assert!(
        msg.contains("MysteryPylon"),
        "warning must name type 'MysteryPylon', got: {}",
        msg
    );
}

#[test]
fn arc183_curtain_patterns_and_wall_edits_roundtrip_without_base() {
    let project = json!({
        "uid": 18310,
        "library": {
            "1": { "kind": "type:wall", "name": "CW", "guid": "cw-g" },
            "2": { "kind": "type:mullion", "name": "Thin", "guid": "m-thin" },
            "3": { "kind": "type:mullion", "name": "Wide", "guid": "m-wide" },
            "4": { "kind": "type:cornermullion", "name": "Corner", "guid": "m-corner" },
            "5": { "kind": "type:curtainpanel", "name": "Glazed", "guid": "p-g" },
            "6": { "kind": "type:curtainpanel", "name": "Solid", "guid": "p-s" },
            "7": { "kind": "material", "name": "Steel", "guid": "mat-s" }
        },
        "materials": { "Steel": { "color": [120, 120, 120] } },
        "types": {
            "mullion": {
                "Thin": { "profile": { "kind": "rectangular", "width": 50.0, "depth": 150.0 }, "offset_x": 0.0, "offset_y": 0.0, "material": "mat-s" },
                "Wide": { "profile": { "kind": "rectangular", "width": 90.0, "depth": 150.0 }, "offset_x": 12.0, "offset_y": 0.0, "material": "mat-s" }
            },
            "corner_mullion": {
                "Corner": { "profile": { "kind": "rectangular", "width": 150.0, "depth": 150.0 }, "offset_x": 50.0, "offset_y": 50.0, "rotation": 45.0, "material": "mat-s" }
            },
            "curtain_panel": {
                "Glazed": { "thickness": 24.0, "offset": 0.0, "material": "" },
                "Solid": { "thickness": 24.0, "offset": 0.0, "material": "mat-s" }
            },
            "wall": { "CW": { "thickness": 150.0, "curtain": {
                "columns": { "segments": [1000.0, 2000.0], "fit": "flexible", "justify": "start" },
                "rows": { "segments": [3000.0], "fit": "flexible", "justify": "start" },
                "panels": [["p-g", "p-s"]],
                "vertical": [[{ "type": "m-thin" }, { "type": "m-wide" }]],
                "horizontal": [[{ "type": "m-thin" }, null]],
                "borders": { "left": { "type": "m-thin" }, "right": { "type": "m-wide" }, "bottom": null, "top": null },
                "continuous": "vertical", "min_panel": 5.0, "corner": "m-corner"
            } } }
        },
        "elements": {
            "10": { "guid": "l1", "category": "level", "name": "L1", "elevation": 0.0 },
            "11": {
                "guid": "w-edited", "category": "wall", "type": "cw-g", "level": "l1",
                "start": [0.0, 0.0], "end": [6000.0, 0.0], "height": 3000.0, "location": "exterior-finish",
                "curtain": {
                    "removed": [{ "part": "vertical", "column": 1, "row": 0 }],
                    "parts": [{ "id": 77, "guid": "part-1", "at": { "part": "panel", "column": 2, "row": 0 }, "type": "p-s" }]
                }
            }
        }
    });
    let ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    // Through text, as between two processes.
    let mut ir: Value = serde_json::from_str(&serde_json::to_string(&ir).unwrap()).unwrap();
    let out = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap().project;
    let guid = |kind: &str, name: &str| {
        let lib = out["library"].as_object().unwrap();
        lib.values().find(|e| e["kind"] == kind && e["name"] == name).unwrap()["guid"].clone()
    };
    let layout = &out["types"]["wall"]["CW"]["curtain"];
    assert_eq!(layout["vertical"][0][1]["type"], guid("type:mullion", "Wide"));
    assert_eq!(layout["panels"][0][1], guid("type:curtainpanel", "Solid"));
    assert_eq!(layout["corner"], guid("type:cornermullion", "Corner"));
    assert!(layout["horizontal"][0][1].is_null());
    assert_eq!(layout["min_panel"], 5.0);
    assert_eq!(out["types"]["mullion"]["Wide"]["offset_x"], 12.0);
    assert_eq!(out["types"]["corner_mullion"]["Corner"]["rotation"], 45.0);
    assert_eq!(out["types"]["corner_mullion"]["Corner"]["material"], guid("material", "Steel"));

    let edits = |p: &Value| {
        p["elements"].as_object().unwrap().values().find(|e| e["category"] == "wall").unwrap()["curtain"].clone()
    };
    let got = edits(&out);
    assert_eq!(got["removed"], json!([{ "part": "vertical", "column": 1, "row": 0 }]));
    assert_eq!(got["parts"][0]["type"], guid("type:curtainpanel", "Solid"));
    assert!(got["parts"][0].get("id").is_none());

    // A grid changed in the IR no longer fits the edits: they are left out, and the writer says so.
    let wall = ir["elements"].as_array_mut().unwrap().iter_mut().find(|e| e["kind"] == "wall").unwrap();
    wall["curtain"]["columns"] = json!([3000.0, 3000.0]);
    let changed = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    assert!(edits(&changed.project).is_null());
    assert!(changed.diagnostics.iter().any(|d| d["code"] == "BIMCRAFT_CURTAIN_EDITS_DROPPED"));
}

#[test]
fn curtain_part_parameters_prefix_roundtrip() {
    let project = json!({
        "uid": 18311,
        "library": {
            "1": { "kind": "type:wall", "name": "CW", "guid": "cw-g" },
            "2": { "kind": "type:wall", "name": "Basic", "guid": "basic-g" },
            "3": { "kind": "type:mullion", "name": "M50", "guid": "m-50" },
            "4": { "kind": "type:curtainpanel", "name": "Glazed", "guid": "p-g" },
            "5": { "kind": "parameter", "name": "RUS_Wall", "guid": "par-wall" },
            "6": { "kind": "parameter", "name": "mullion__RUS_Name", "guid": "par-m-name" },
            "7": { "kind": "parameter", "name": "mullion__RUS_Stage", "guid": "par-m-stage" },
            "8": { "kind": "parameter", "name": "panel__RUS_Name", "guid": "par-p-name" },
            "9": { "kind": "parameter", "name": "panel__RUS_Exterior", "guid": "par-p-ext" },
            "13": { "kind": "parameter", "name": "panel__Solid 24__RUS_Name", "guid": "par-pt-solid-name" },
            "14": { "kind": "parameter", "name": "panel__Solid 24__RUS_Fire", "guid": "par-pt-solid-fire" },
            "15": { "kind": "parameter", "name": "panel__System Panel_ Glazed__RUS_Code", "guid": "par-pt-colon-code" }
        },
        "parameters": {
            "RUS_Wall": { "kind": "text", "scope": "instance", "categories": ["wall"] },
            "mullion__RUS_Name": { "kind": "text", "scope": "instance", "categories": ["wall"] },
            "mullion__RUS_Stage": { "kind": "number", "scope": "instance", "categories": ["wall"] },
            "panel__RUS_Name": { "kind": "text", "scope": "instance", "categories": ["wall"] },
            "panel__RUS_Exterior": { "kind": "yesno", "scope": "instance", "categories": ["wall"] },
            "panel__Solid 24__RUS_Name": { "kind": "text", "scope": "instance", "categories": ["wall"] },
            "panel__Solid 24__RUS_Fire": { "kind": "yesno", "scope": "instance", "categories": ["wall"] },
            "panel__System Panel_ Glazed__RUS_Code": { "kind": "text", "scope": "instance", "categories": ["wall"] }
        },
        "types": {
            "mullion": { "M50": { "profile": { "kind": "rectangular", "width": 50.0, "depth": 100.0 }, "offset_x": 0.0, "offset_y": 0.0 } },
            "curtain_panel": {
                "Glazed": { "thickness": 24.0, "offset": 0.0 },
                "Solid 24": { "thickness": 24.0, "offset": 0.0 },
                "System Panel: Glazed": { "thickness": 24.0, "offset": 0.0 }
            },
            "wall": {
                "Basic": { "thickness": 200.0 },
                "CW": { "thickness": 100.0, "curtain": {
                    "columns": { "segments": [1500.0], "fit": "flexible", "justify": "start" },
                    "rows": { "segments": [3000.0], "fit": "flexible", "justify": "start" },
                    "panels": [["p-g"]],
                    "vertical": [[{"type": "m-50"}]],
                    "horizontal": [[{"type": "m-50"}]],
                    "borders": { "left": {"type": "m-50"}, "right": {"type": "m-50"}, "bottom": {"type": "m-50"}, "top": {"type": "m-50"} }
                }}
            }
        },
        "elements": {
            "10": { "guid": "l1", "category": "level", "name": "L1", "elevation": 0.0 },
            "11": {
                "guid": "w-cw", "category": "wall", "type": "cw-g", "level": "l1",
                "start": [0.0, 0.0], "end": [3000.0, 0.0], "height": 3000.0, "location": "exterior-finish",
                "curtain": { "removed": [{ "part": "horizontal", "column": 0, "row": 0 }] },
                "params": {
                    "par-wall": "Storefront A",
                    "par-m-name": "Mullion Al",
                    "par-m-stage": 2,
                    "par-p-name": "Double Glazing",
                    "par-p-ext": true,
                    "par-pt-solid-name": "Solid Panel",
                    "par-pt-solid-fire": true,
                    "par-pt-colon-code": "GL-01"
                }
            },
            "12": {
                "guid": "w-plain", "category": "wall", "type": "basic-g", "level": "l1",
                "start": [0.0, 5000.0], "end": [3000.0, 5000.0], "height": 3000.0,
                "params": {
                    "par-wall": "Plain Wall",
                    "par-m-name": "KeptOnPlainWall",
                    "par-pt-solid-name": "KeptByTypeOnPlainWall"
                }
            }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    let walls: Vec<&Value> = ir["elements"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "wall")
        .collect();
    let cw = walls.iter().find(|w| w["type_name"] == "CW").unwrap();
    let plain = walls.iter().find(|w| w["type_name"] == "Basic").unwrap();

    // Prefixed params go into curtain.mullion_parameters / panel_parameters / panel_parameters_by_type without prefix, NOT wall parameters.
    assert_eq!(cw["parameters"]["RUS_Wall"], "Storefront A");
    assert!(cw["parameters"].get("mullion__RUS_Name").is_none());
    assert!(cw["parameters"].get("panel__RUS_Name").is_none());
    assert!(cw["parameters"].get("panel__Solid 24__RUS_Name").is_none());
    assert_eq!(
        cw["curtain"]["mullion_parameters"]["RUS_Name"],
        "Mullion Al"
    );
    assert_eq!(cw["curtain"]["mullion_parameters"]["RUS_Stage"], 2);
    assert_eq!(
        cw["curtain"]["panel_parameters"]["RUS_Name"],
        "Double Glazing"
    );
    assert_eq!(cw["curtain"]["panel_parameters"]["RUS_Exterior"], true);
    assert_eq!(
        cw["curtain"]["panel_parameters_by_type"]["Solid 24"]["RUS_Name"],
        "Solid Panel"
    );
    assert_eq!(
        cw["curtain"]["panel_parameters_by_type"]["Solid 24"]["RUS_Fire"],
        true
    );
    assert_eq!(
        cw["curtain"]["panel_parameters_by_type"]["System Panel: Glazed"]["RUS_Code"],
        "GL-01"
    );

    // Non-curtain wall does not split mullion__ or panel__ prefixes.
    assert_eq!(plain["parameters"]["mullion__RUS_Name"], "KeptOnPlainWall");
    assert_eq!(
        plain["parameters"]["panel__Solid 24__RUS_Name"],
        "KeptByTypeOnPlainWall"
    );

    // Edit curtain part parameters in IR, then bimcraft write -> keeps prefixes, registers params, keeps curtain edits!
    let cw_mut = ir["elements"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|e| e["kind"] == "wall" && e["type_name"] == "CW")
        .unwrap();
    cw_mut["curtain"]["mullion_parameters"]["RUS_Name"] = json!("Mullion Al Rev2");
    cw_mut["curtain"]["panel_parameters_by_type"]["Solid 24"]["RUS_Name"] =
        json!("Solid Panel Rev2");

    let written = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    assert!(
        !written
            .diagnostics
            .iter()
            .any(|d| d["code"] == "BIMCRAFT_PARAM_UNSUPPORTED"),
        "unexpected unsupported param warning: {:?}",
        written.diagnostics
    );
    assert!(
        !written
            .diagnostics
            .iter()
            .any(|d| d["code"] == "BIMCRAFT_CURTAIN_EDITS_DROPPED"),
        "editing part params must not drop curtain edits: {:?}",
        written.diagnostics
    );

    let proj_params = written.project["parameters"].as_object().unwrap();
    assert!(proj_params.contains_key("mullion__RUS_Name"));
    assert!(proj_params.contains_key("mullion__RUS_Stage"));
    assert!(proj_params.contains_key("panel__RUS_Name"));
    assert!(proj_params.contains_key("panel__RUS_Exterior"));
    assert!(proj_params.contains_key("panel__Solid 24__RUS_Name"));
    assert!(proj_params.contains_key("panel__Solid 24__RUS_Fire"));
    assert!(proj_params.contains_key("panel__System Panel_ Glazed__RUS_Code"));

    // BIMCraft refuses to open a file with any other parameter name.
    assert!(proj_params.keys().all(|k| is_bimcraft_nameable(k)));

    let out_cw = written.project["elements"]
        .as_object()
        .unwrap()
        .values()
        .find(|e| e["category"] == "wall" && e.get("curtain").is_some())
        .unwrap();
    assert_eq!(out_cw["params"]["mullion__RUS_Name"], "Mullion Al Rev2");
    assert_eq!(out_cw["params"]["panel__RUS_Name"], "Double Glazing");
    assert_eq!(out_cw["params"]["panel__RUS_Exterior"], true);
    assert_eq!(
        out_cw["params"]["panel__Solid 24__RUS_Name"],
        "Solid Panel Rev2"
    );
    assert_eq!(out_cw["params"]["panel__Solid 24__RUS_Fire"], true);
    assert_eq!(
        out_cw["params"]["panel__System Panel_ Glazed__RUS_Code"],
        "GL-01"
    );

    // Read back again -> identical IR curtain part parameters!
    let ir2 =
        convert_bimc_project(&written.project, None, None, "internal", None, false).unwrap();
    let cw2 = ir2["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["kind"] == "wall" && e["type_name"] == "CW")
        .unwrap();
    assert_eq!(
        cw2["curtain"]["mullion_parameters"]["RUS_Name"],
        "Mullion Al Rev2"
    );
    assert_eq!(cw2["curtain"]["mullion_parameters"]["RUS_Stage"], 2);
    assert_eq!(
        cw2["curtain"]["panel_parameters"]["RUS_Name"],
        "Double Glazing"
    );
    assert_eq!(cw2["curtain"]["panel_parameters"]["RUS_Exterior"], true);
    assert_eq!(
        cw2["curtain"]["panel_parameters_by_type"]["Solid 24"]["RUS_Name"],
        "Solid Panel Rev2"
    );
    assert_eq!(
        cw2["curtain"]["panel_parameters_by_type"]["Solid 24"]["RUS_Fire"],
        true
    );
    assert_eq!(
        cw2["curtain"]["panel_parameters_by_type"]["System Panel: Glazed"]["RUS_Code"],
        "GL-01"
    );
    assert_eq!(cw2["parameters"]["RUS_Wall"], "Storefront A");
}
