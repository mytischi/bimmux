use super::*;

#[test]
fn arc135_empty_form_window_and_door_families_emit_opening_without_family_definition() {
    let project = json!({
        "uid": 13501,
        "library": {
            "1": { "kind": "type:wall", "name": "Wall200", "guid": "wt-200" },
            "2": { "kind": "family", "name": "PlainHoleWin", "guid": "f-hole-w" },
            "3": { "kind": "family-type", "name": "PlainHoleWin: 1400x2400", "guid": "ft-hole-w" },
            "4": { "kind": "family", "name": "PlainHoleDoor", "guid": "f-hole-d" },
            "5": { "kind": "family-type", "name": "PlainHoleDoor: 1000x2100", "guid": "ft-hole-d" },
            "6": { "kind": "family", "name": "SolidWindow", "guid": "f-solid-w" },
            "7": { "kind": "family-type", "name": "SolidWindow: 1200x1500", "guid": "ft-solid-w" }
        },
        "types": {
            "wall": {
                "Wall200": { "thickness": 200.0 }
            }
        },
        "families": {
            "PlainHoleWin": {
                "category": "window",
                "parameters": [
                    { "name": "Width", "kind": "length", "value": null },
                    { "name": "Height", "kind": "length", "value": null }
                ],
                "types": {
                    "1400x2400": { "Width": 1400.0, "Height": 2400.0 }
                },
                "forms": []
            },
            "PlainHoleDoor": {
                "category": "door",
                "parameters": [
                    { "name": "Width", "kind": "length", "value": 1000.0 },
                    { "name": "Height", "kind": "length", "value": 2100.0 }
                ],
                "types": {
                    "1000x2100": {}
                },
                "forms": []
            },
            "SolidWindow": {
                "category": "window",
                "parameters": [
                    { "name": "Width", "kind": "length", "value": 1200.0 },
                    { "name": "Height", "kind": "length", "value": 1500.0 }
                ],
                "types": { "1200x1500": { "Width": 1200.0, "Height": 1500.0 } },
                "forms": [{
                    "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                    "sketch": [
                        { "start": [-600.0, -30.0], "end": [600.0, -30.0] },
                        { "start": [600.0, -30.0], "end": [600.0, 30.0] },
                        { "start": [600.0, 30.0], "end": [-600.0, 30.0] },
                        { "start": [-600.0, 30.0], "end": [-600.0, -30.0] }
                    ],
                    "from": 0.0,
                    "to": 1500.0
                }]
            }
        },
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 500.0 },
            // Wall drawn along exterior-finish at Y=0 -> middle plane at Y=-100
            "10": {
                "guid": "w-ext",
                "category": "wall",
                "type": "wt-200",
                "level": "lvl-1",
                "start": [0.0, 0.0],
                "end": [6000.0, 0.0],
                "height": 3500.0,
                "base_offset": 100.0,
                "location": "exterior-finish",
                "params": { "bimmux_sync_key": "wall/front" }
            },
            // Wall drawn along interior-finish at Y=4000 -> middle plane at Y=4100
            "11": {
                "guid": "w-int",
                "category": "wall",
                "type": "wt-200",
                "level": "lvl-1",
                "start": [0.0, 4000.0],
                "end": [6000.0, 4000.0],
                "height": 3500.0,
                "location": "interior-finish",
                "params": { "bimmux_sync_key": "wall/back" }
            },
            // Empty-form window -> opening with explicit sync_key in exterior-finish wall
            "20": {
                "guid": "op-win",
                "category": "window",
                "family": "f-hole-w",
                "type": "ft-hole-w",
                "host": "w-ext",
                "offset": 2000.0,
                "sill": 300.0,
                "params": { "bimmux_sync_key": "opening/front_01" }
            },
            // Empty-form door -> opening in interior-finish wall
            "21": {
                "guid": "op-door",
                "category": "door",
                "family": "f-hole-d",
                "type": "ft-hole-d",
                "host": "w-int",
                "offset": 3000.0,
                "sill": 0.0
            },
            // Normal window with forms -> stays family_instance and emits family_definition
            "22": {
                "guid": "win-solid",
                "category": "window",
                "family": "f-solid-w",
                "type": "ft-solid-w",
                "host": "w-ext",
                "offset": 4500.0,
                "sill": 900.0
            }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();

    // Empty opening families must NOT be emitted in family_definitions[]
    let fdefs = ir["family_definitions"].as_array().unwrap();
    assert_eq!(fdefs.len(), 1, "only SolidWindow should be emitted: {:?}", fdefs);
    assert_eq!(fdefs[0]["name"], "SolidWindow");

    let els = ir["elements"].as_array().unwrap();
    let op1 = els.iter().find(|e| e["sync_key"] == "opening/front_01").expect("explicit sync_key preserved");
    assert_eq!(op1["kind"], "opening");
    assert_eq!(op1["host_sync_key"], "wall/front");
    let bnd1 = op1["boundary"].as_array().unwrap();
    assert_eq!(bnd1.len(), 4);
    // Wall middle is at Y = -100, offset = 2000, width = 1400 -> X in [1300, 2700]
    // Z = lvl_elev(500) + base_offset(100) + sill(300) = 900 .. 900 + 2400 = 3300
    assert_eq!(bnd1[0], json!({ "type": "line", "start": [1300.0, -100.0, 900.0], "end": [2700.0, -100.0, 900.0] }));
    assert_eq!(bnd1[1], json!({ "type": "line", "start": [2700.0, -100.0, 900.0], "end": [2700.0, -100.0, 3300.0] }));
    assert_eq!(bnd1[2], json!({ "type": "line", "start": [2700.0, -100.0, 3300.0], "end": [1300.0, -100.0, 3300.0] }));
    assert_eq!(bnd1[3], json!({ "type": "line", "start": [1300.0, -100.0, 3300.0], "end": [1300.0, -100.0, 900.0] }));

    // Door opening in interior-finish wall: middle Y = 4100, X in [2500, 3500], Z in [500, 2600]
    let op2 = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "21").unwrap();
    assert_eq!(op2["kind"], "opening");
    assert_eq!(op2["host_sync_key"], "wall/back");
    let bnd2 = op2["boundary"].as_array().unwrap();
    assert_eq!(bnd2.len(), 4);
    assert_eq!(bnd2[0]["start"], json!([2500.0, 4100.0, 500.0]));
    assert_eq!(bnd2[1]["end"], json!([3500.0, 4100.0, 2600.0]));

    // Solid window stays family_instance
    let solid = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "22").unwrap();
    assert_eq!(solid["kind"], "family_instance");
}

#[test]
fn arc160_project_door_and_window_types_preserve_sizes_openings_and_builtin_single_door() {
    let project = json!({
        "uid": 16001,
        "library": {
            "1": { "kind": "type:wall", "name": "Wall_200", "guid": "wt-200" },
            "2": { "kind": "type:door", "name": "Door_700x2100", "guid": "dt-700" },
            "3": { "kind": "type:door", "name": "Door_1000x1400", "guid": "dt-1000" },
            "4": { "kind": "type:window", "name": "Win_1500x1200", "guid": "wnt-1500" },
            "5": { "kind": "family", "name": "Single Door", "guid": "fam-single" },
            "6": { "kind": "family-type", "name": "Single Door: 800 x 2100", "guid": "ft-single-800" }
        },
        "types": {
            "wall": {
                "Wall_200": { "thickness": 200.0 }
            },
            "door": {
                "Door_700x2100": { "width": 700.0, "height": 2100.0, "sill": 0.0, "operation": "swing" },
                "Door_1000x1400": { "width": 1000.0, "height": 1400.0, "sill": 0.0, "operation": "swing" }
            },
            "window": {
                "Win_1500x1200": { "width": 1500.0, "height": 1200.0, "sill": 800.0 }
            }
        },
        "families": {
            "Single Door": {
                "category": "door",
                "parameters": [
                    { "name": "Width", "kind": "length", "value": 900.0 },
                    { "name": "Height", "kind": "length", "value": 2100.0 }
                ],
                "types": {
                    "800 x 2100": { "Width": 800.0, "Height": 2100.0 },
                    "1000 x 2100": { "Width": 1000.0, "Height": 2100.0 }
                },
                "forms": [
                    {
                        "sketch": [
                            { "start": ["-Width / 2", -100.0], "end": ["Width / 2", -100.0] },
                            { "start": ["Width / 2", -100.0], "end": ["Width / 2", 100.0] },
                            { "start": ["Width / 2", 100.0], "end": ["-Width / 2", 100.0] },
                            { "start": ["-Width / 2", 100.0], "end": ["-Width / 2", -100.0] }
                        ],
                        "from": "0",
                        "to": "Height"
                    }
                ]
            }
        },
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "L1", "elevation": 0.0 },
            "2": {
                "guid": "wall-1",
                "category": "wall",
                "type": "wt-200",
                "level": "lvl-1",
                "start": [0.0, 0.0],
                "end": [12000.0, 0.0],
                "height": 3400.0,
                "base_offset": 0.0
            },
            "3": {
                "guid": "door-700",
                "category": "door",
                "type": "dt-700",
                "host": "wall-1",
                "offset": 1500.0,
                "sill": 0.0
            },
            "4": {
                "guid": "door-1000",
                "category": "door",
                "type": "dt-1000",
                "host": "wall-1",
                "offset": 4000.0,
                "sill": 0.0
            },
            "5": {
                "guid": "win-1500",
                "category": "window",
                "type": "wnt-1500",
                "host": "wall-1",
                "offset": 7000.0
            },
            "6": {
                "guid": "door-builtin",
                "category": "door",
                "family": "fam-single",
                "type": "ft-single-800",
                "host": "wall-1",
                "offset": 10000.0,
                "sill": 0.0
            }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();

    let els = ir["elements"].as_array().unwrap();
    let d700 = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "3").unwrap();
    let d1000 = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "4").unwrap();
    let w1500 = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "5").unwrap();
    let d_bi = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "6").unwrap();

    // Separate type names preserved; project types do NOT fall back to "Single Door"
    assert_eq!(d700["type_name"].as_str(), Some("Door_700x2100"));
    assert_eq!(d1000["type_name"].as_str(), Some("Door_1000x1400"));
    assert_eq!(w1500["type_name"].as_str(), Some("Win_1500x1200"));
    assert_eq!(w1500["sill_height"].as_f64(), Some(800.0));
    assert_ne!(d700["family_name"].as_str(), Some("Single Door"));
    assert_ne!(w1500["family_name"].as_str(), Some("Fixed Window"));

    // Built-in "Single Door" behaves as before
    assert_eq!(d_bi["family_name"].as_str(), Some("Single Door"));
    assert_eq!(d_bi["type_name"].as_str(), Some("800 x 2100"));

    // Evaluate 3D geometry & host wall cutouts via bimmux-geom
    let mut lvl_z = HashMap::new();
    lvl_z.insert("l1".to_string(), 0.0);
    let ctx = bimmux_geom::IrV03Context::from_doc(&ir, 1.0, &lvl_z);

    let bbox_of = |el: &Value| -> [f64; 6] {
        let parts = bimmux_geom::build_family_instance_v03_parts(el, &ctx, 1.0, 0.0, [1.0; 4]);
        assert!(!parts.is_empty(), "expected geometry for {}", el["sync_key"]);
        let (mut mn, mut mx) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
        for (m, _, _) in &parts {
            for v in &m.0 {
                for k in 0..3 {
                    mn[k] = mn[k].min(v[k]);
                    mx[k] = mx[k].max(v[k]);
                }
            }
        }
        [mn[0], mn[1], mn[2], mx[0], mx[1], mx[2]]
    };

    let bb_d700 = bbox_of(d700);
    assert!((bb_d700[3] - bb_d700[0] - 700.0).abs() < 1e-3);
    assert!((bb_d700[4] - bb_d700[1] - 50.0).abs() < 1e-3);
    assert!((bb_d700[5] - bb_d700[2] - 2100.0).abs() < 1e-3);

    let bb_d1000 = bbox_of(d1000);
    assert!((bb_d1000[3] - bb_d1000[0] - 1000.0).abs() < 1e-3);
    assert!((bb_d1000[4] - bb_d1000[1] - 50.0).abs() < 1e-3);
    assert!((bb_d1000[5] - bb_d1000[2] - 1400.0).abs() < 1e-3);

    let bb_w1500 = bbox_of(w1500);
    assert!((bb_w1500[3] - bb_w1500[0] - 1500.0).abs() < 1e-3);
    assert!((bb_w1500[4] - bb_w1500[1] - 50.0).abs() < 1e-3);
    assert!((bb_w1500[2] - 800.0).abs() < 1e-3);
    assert!((bb_w1500[5] - 2000.0).abs() < 1e-3);

    let bb_bi = bbox_of(d_bi);
    assert!((bb_bi[3] - bb_bi[0] - 800.0).abs() < 1e-3);
    assert!((bb_bi[4] - bb_bi[1] - 200.0).abs() < 1e-3);
    assert!((bb_bi[5] - bb_bi[2] - 2100.0).abs() < 1e-3);

    // Host wall openings must equal exact sizes of all 4 inserts
    let wall_el = els.iter().find(|e| e["kind"] == "wall").unwrap();
    let wall_sk = wall_el["sync_key"].as_str().unwrap().to_lowercase();
    let hw = ctx.host_walls.get(&wall_sk).unwrap();
    let ops = ctx.wall_openings.get(&wall_sk).unwrap();
    assert_eq!(ops.len(), 4);
    let wall_meshes = bimmux_geom::build_wall_with_openings_meshes(hw, ops);
    let wall_vol: f64 = wall_meshes.iter().map(bimmux_geom::mesh_signed_volume).sum();
    let expected_vol = (12000.0 * 3400.0
        - 700.0 * 2100.0
        - 1000.0 * 1400.0
        - 1500.0 * 1200.0
        - 800.0 * 2100.0)
        * 200.0;
    assert!(
        (wall_vol - expected_vol).abs() / expected_vol < 1e-4,
        "wall volume {} != expected {}",
        wall_vol,
        expected_vol
    );
}

#[test]
fn arc183_doors_project_types_two_types_same_width_and_curtain_cell_base_preservation() {
    let project = json!({
        "format": 22,
        "name": "DoorAndCurtain",
        "uid": 18303,
        "next_id": 100020,
        "units": "mm",
        "materials": {
            "Concrete": { "color": [150, 150, 150] },
            "Metal": { "color": [170, 119, 68] },
            "Glass": { "color": [180, 210, 230], "transparency": 70 }
        },
        "types": {
            "wall": {
                "Wall_200": { "thickness": 200.0 },
                "CW_3x1": {
                    "thickness": 150.0,
                    "curtain": {
                        "columns": { "segments": [1000.0, 1000.0, 1000.0], "fit": "flexible", "justify": "start" },
                        "rows": { "segments": [2400.0], "fit": "flexible", "justify": "start" },
                        "panels": [["Glazed", "Glazed", "Glazed"]],
                        "vertical": [[{"type": "50 x 150"}, {"type": "50 x 150"}, {"type": "50 x 150"}]],
                        "horizontal": [[{"type": "50 x 150"}, {"type": "50 x 150"}, {"type": "50 x 150"}]],
                        "borders": {
                            "left": {"type": "50 x 150"},
                            "right": {"type": "50 x 150"},
                            "bottom": {"type": "50 x 150"},
                            "top": {"type": "50 x 150"}
                        },
                        "continuous": "vertical",
                        "min_panel": 50.0
                    }
                }
            },
            "floor": {},
            "door": {
                "Door_900_Std": { "width": 900.0, "height": 2100.0, "sill": 0.0, "operation": "swing" },
                "Door_900_Tall": { "width": 900.0, "height": 2400.0, "sill": 0.0, "operation": "swing" }
            },
            "window": {},
            "curtain_panel": {
                "Glazed": { "thickness": 24.0, "offset": 0.0, "material": "Glass" }
            },
            "mullion": {
                "50 x 150": {
                    "profile": { "kind": "rectangular", "width": 50.0, "depth": 150.0 },
                    "offset_x": 0.0,
                    "offset_y": 50.0,
                    "material": "Metal"
                }
            }
        },
        "families": {
            "CW door": {
                "category": "door",
                "parameters": [
                    { "name": "Width", "kind": "length", "value": 1000.0 },
                    { "name": "Height", "kind": "length", "value": 2400.0 }
                ],
                "types": { "T": { "Width": 1000.0, "Height": 2400.0 } },
                "forms": [
                    {
                        "plane": "xy",
                        "sketch": [
                            { "start": [-440.0, 0.0], "end": [440.0, 0.0] },
                            { "start": [440.0, 0.0], "end": [440.0, 24.0] },
                            { "start": [440.0, 24.0], "end": [-440.0, 24.0] },
                            { "start": [-440.0, 24.0], "end": [-440.0, 0.0] }
                        ],
                        "from": 60.0,
                        "to": 2340.0,
                        "material": "Metal"
                    }
                ]
            },
            "UnusedCustomChair": {
                "category": "generic",
                "types": { "Default": {} }
            }
        },
        "library": {},
        "elements": {
            "100000": { "guid": "lvl-1", "category": "level", "name": "L1", "elevation": 0.0 },
            "100001": {
                "guid": "w-solid",
                "category": "wall",
                "type": "Wall_200",
                "level": "lvl-1",
                "start": [0.0, 0.0],
                "end": [8000.0, 0.0],
                "height": 3200.0,
                "base_offset": 0.0
            },
            "100002": {
                "guid": "d-std",
                "category": "door",
                "type": "Door_900_Std",
                "host": "w-solid",
                "offset": 2000.0,
                "sill": 0.0,
                "mark": "D1"
            },
            "100003": {
                "guid": "d-tall",
                "category": "door",
                "type": "Door_900_Tall",
                "host": "w-solid",
                "offset": 5000.0,
                "sill": 0.0,
                "mark": "D2"
            },
            "100004": {
                "guid": "w-cw",
                "category": "wall",
                "type": "CW_3x1",
                "level": "lvl-1",
                "start": [0.0, 4000.0],
                "end": [3000.0, 4000.0],
                "height": 2400.0,
                "location": "exterior-finish",
                "curtain": { "openings": [[2, 0]] }
            },
            "100005": {
                "guid": "d-cw",
                "category": "door",
                "family": "CW door",
                "type": "T",
                "host": "w-cw",
                "offset": 2487.5,
                "sill": 50.0,
                "mark": "D3",
                "cell": { "column": 2, "row": 0 }
            }
        }
    });

    let ir1 = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();

    // 1. With --base: preserves UnusedCustomChair, does not create Project Door or CW door (curtain),
    // keeps curtain wall at start=[0, 4000] (not double-shifted).
    let base_res =
        convert_ir_to_bimc_project_with_diagnostics(&ir1, Some(project.clone()), None).unwrap();
    let bp = &base_res.project;
    assert!(bp["families"].get("UnusedCustomChair").is_some());
    assert!(bp["families"].get("Project Door").is_none());
    assert!(bp["families"].get("CW door (curtain)").is_none());
    assert_eq!(bp["elements"]["100004"]["start"], json!([0.0, 4000.0]));
    assert_eq!(bp["elements"]["100004"]["location"], "exterior-finish");
    assert!(bp["elements"]["100002"].get("family").is_none());
    assert!(bp["elements"]["100003"].get("family").is_none());

    // 2. Without --base: both same-width door types live in types.door with distinct heights,
    // curtain door family has Width/Height length params, curtain wall uses exterior-finish with exact start,
    // and re-reading is idempotent on sync_key and type_name.
    let fresh_res = convert_ir_to_bimc_project_with_diagnostics(&ir1, None, None).unwrap();
    let fp = &fresh_res.project;
    assert_eq!(fp["types"]["door"]["Door_900_Std"]["width"], 900.0);
    assert_eq!(fp["types"]["door"]["Door_900_Std"]["height"], 2100.0);
    assert_eq!(fp["types"]["door"]["Door_900_Tall"]["width"], 900.0);
    assert_eq!(fp["types"]["door"]["Door_900_Tall"]["height"], 2400.0);
    assert!(fp["families"].get("Project Door").is_none());

    let cw_fam = &fp["families"]["CW door"];
    assert_eq!(cw_fam["category"], "door");
    let fparams = cw_fam["parameters"].as_array().unwrap();
    assert!(fparams.iter().any(|p| p["name"] == "Width" && p["kind"] == "length"));
    assert!(fparams.iter().any(|p| p["name"] == "Height" && p["kind"] == "length"));
    assert!(!cw_fam["forms"].as_array().unwrap().is_empty());

    let cw_el = fp["elements"]
        .as_object()
        .unwrap()
        .values()
        .find(|e| e["guid"] == "w-cw")
        .unwrap();
    assert_eq!(cw_el["location"], "exterior-finish");
    assert!((cw_el["start"][1].as_f64().unwrap() - 4000.0).abs() < 1e-6);
    assert_eq!(cw_el["curtain"]["openings"], json!([[2, 0]]));

    let ir2 = convert_bimc_project(fp, None, None, "internal", None, false).unwrap();
    let by_sk1: HashMap<&str, &Value> = ir1["elements"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["sync_key"].as_str().unwrap(), e))
        .collect();
    let by_sk2: HashMap<&str, &Value> = ir2["elements"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["sync_key"].as_str().unwrap(), e))
        .collect();
    assert_eq!(by_sk1.len(), by_sk2.len());
    for (sk, e1) in &by_sk1 {
        let e2 = by_sk2[sk];
        assert_eq!(e1.get("type_name"), e2.get("type_name"), "type_name drift on {}", sk);
        assert_eq!(e1.get("parameters"), e2.get("parameters"), "params drift on {}", sk);
    }
}

#[test]
fn p2_x1_opening_dims_priority_parsing_base_preservation_and_fallback_warn() {
    // 1. Fresh write without --base:
    //    - Window "0610 x 0610mm" -> 610 x 610 (not 1200 x 1500), no fallback warning
    //    - Door "0915 x 2134mm" -> 915 x 2134 (not 900 x 2100), no fallback warning
    //    - Imperial door `36" x 84"` -> 914.4 x 2133.6, no fallback warning
    //    - Window "0610 x 0610mm" with explicit Width/Height params -> params win (800 x 1200)
    //    - Door with explicit opening_dims_mm -> [1050, 2200] wins over type name
    //    - Unknown unparseable window "Custom Opaque" -> fallback 1200 x 1500 WITH BIMCRAFT_OPENING_DIMS_FALLBACK warn
    let ir = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "revit:opening-dims-test" },
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            {
                "sync_key": "wall/south",
                "kind": "wall",
                "level": "Level 1",
                "type_name": "Ext 200",
                "height": 3000.0,
                "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [12000.0, 0.0, 0.0] }
            },
            {
                "sync_key": "win/610",
                "kind": "family_instance",
                "category": "OST_Windows",
                "family_name": "Fixed Window",
                "type_name": "0610 x 0610mm",
                "host_sync_key": "wall/south",
                "level": "Level 1",
                "location": [1000.0, 0.0, 900.0],
                "sill_height": 900.0
            },
            {
                "sync_key": "door/915",
                "kind": "family_instance",
                "category": "OST_Doors",
                "family_name": "Single-Flush",
                "type_name": "0915 x 2134mm",
                "host_sync_key": "wall/south",
                "level": "Level 1",
                "location": [3000.0, 0.0, 0.0]
            },
            {
                "sync_key": "door/imp",
                "kind": "family_instance",
                "category": "OST_Doors",
                "family_name": "Single-Flush",
                "type_name": "36\" x 84\"",
                "host_sync_key": "wall/south",
                "level": "Level 1",
                "location": [5000.0, 0.0, 0.0]
            },
            {
                "sync_key": "win/param-wins",
                "kind": "family_instance",
                "category": "OST_Windows",
                "family_name": "Fixed Window",
                "type_name": "0610 x 0610mm Overridden",
                "host_sync_key": "wall/south",
                "level": "Level 1",
                "location": [7000.0, 0.0, 900.0],
                "sill_height": 900.0,
                "parameters": { "Width": 800.0, "Height": 1200.0 }
            },
            {
                "sync_key": "door/field-dims",
                "kind": "family_instance",
                "category": "OST_Doors",
                "family_name": "Single-Flush",
                "type_name": "Special Entry",
                "host_sync_key": "wall/south",
                "level": "Level 1",
                "location": [9000.0, 0.0, 0.0],
                "opening_dims_mm": [1050.0, 2200.0]
            },
            {
                "sync_key": "win/unknown",
                "kind": "family_instance",
                "category": "OST_Windows",
                "family_name": "Generic Window",
                "type_name": "Custom Opaque",
                "host_sync_key": "wall/south",
                "level": "Level 1",
                "location": [11000.0, 0.0, 900.0],
                "sill_height": 900.0
            }
        ]
    });

    let res = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    let win_types = res.project["types"]["window"].as_object().unwrap();
    let door_types = res.project["types"]["door"].as_object().unwrap();

    assert!((win_types["0610 x 0610mm"]["width"].as_f64().unwrap() - 610.0).abs() < 1e-6);
    assert!((win_types["0610 x 0610mm"]["height"].as_f64().unwrap() - 610.0).abs() < 1e-6);
    assert!((door_types["0915 x 2134mm"]["width"].as_f64().unwrap() - 915.0).abs() < 1e-6);
    assert!((door_types["0915 x 2134mm"]["height"].as_f64().unwrap() - 2134.0).abs() < 1e-6);
    assert!((door_types["36\" x 84\""]["width"].as_f64().unwrap() - 914.4).abs() < 0.1);
    assert!((door_types["36\" x 84\""]["height"].as_f64().unwrap() - 2133.6).abs() < 0.1);
    assert!((win_types["0610 x 0610mm Overridden"]["width"].as_f64().unwrap() - 800.0).abs() < 1e-6);
    assert!((win_types["0610 x 0610mm Overridden"]["height"].as_f64().unwrap() - 1200.0).abs() < 1e-6);
    assert!((door_types["Special Entry"]["width"].as_f64().unwrap() - 1050.0).abs() < 1e-6);
    assert!((door_types["Special Entry"]["height"].as_f64().unwrap() - 2200.0).abs() < 1e-6);
    assert!((win_types["Custom Opaque"]["width"].as_f64().unwrap() - 1200.0).abs() < 1e-6);
    assert!((win_types["Custom Opaque"]["height"].as_f64().unwrap() - 1500.0).abs() < 1e-6);

    let fallbacks: Vec<&Value> = res
        .diagnostics
        .iter()
        .filter(|d| d["code"] == "BIMCRAFT_OPENING_DIMS_FALLBACK")
        .collect();
    assert_eq!(fallbacks.len(), 1, "only the unparseable unknown type should warn");
    assert_eq!(fallbacks[0]["level"], "warn");
    assert_eq!(fallbacks[0]["metrics"]["sync_key"], "win/unknown");
    assert_eq!(fallbacks[0]["metrics"]["type_name"], "Custom Opaque");

    // 2. Patching an existing --base opening family preserves --base Width/Height with NO fallback warning
    let base = json!({
        "uid": 202601,
        "types": { "wall": { "Ext 200": { "thickness": 200.0 } } },
        "families": {
            "Studio Door": {
                "category": "door",
                "parameters": [
                    { "name": "Width", "kind": "length", "value": 850.0 },
                    { "name": "Height", "kind": "length", "value": 2050.0 }
                ],
                "types": { "Custom Flush": { "Width": 850.0, "Height": 2050.0 } },
                "forms": []
            }
        },
        "library": {
            "1": { "kind": "type:wall", "name": "Ext 200", "guid": "wt-200" },
            "2": { "kind": "family", "name": "Studio Door", "guid": "fam-studio-door" },
            "3": { "kind": "family-type", "name": "Studio Door: Custom Flush", "guid": "ft-studio-flush" },
            "4": { "kind": "parameter", "name": "bimmux_sync_key", "guid": "p-sk" }
        },
        "parameters": {
            "bimmux_sync_key": { "kind": "text", "scope": "instance", "categories": ["wall", "door"] }
        },
        "elements": {
            "10": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "11": {
                "guid": "w-1", "category": "wall", "type": "wt-200", "level": "lvl-1",
                "start": [0.0, 0.0], "end": [5000.0, 0.0], "height": 3000.0,
                "params": { "p-sk": "wall/1" }
            },
            "12": {
                "guid": "d-1", "category": "door", "family": "fam-studio-door", "type": "ft-studio-flush",
                "host": "w-1", "offset": 2000.0, "sill": 0.0,
                "params": { "p-sk": "door/base-1" }
            }
        }
    });
    let ir_patch = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "revit:base-dims" },
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            {
                "sync_key": "wall/1", "kind": "wall", "level": "Level 1", "type_name": "Ext 200",
                "height": 3000.0,
                "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [5000.0, 0.0, 0.0] }
            },
            {
                "sync_key": "door/base-1",
                "kind": "family_instance",
                "category": "OST_Doors",
                "family_name": "Studio Door",
                "type_name": "Custom Flush",
                "host_sync_key": "wall/1",
                "level": "Level 1",
                "location": [2500.0, 0.0, 0.0]
            }
        ]
    });
    let patched = convert_ir_to_bimc_project_with_diagnostics(&ir_patch, Some(base), None).unwrap();
    assert!(
        !patched.diagnostics.iter().any(|d| d["code"] == "BIMCRAFT_OPENING_DIMS_FALLBACK"),
        "existing --base family Width/Height must satisfy opening dims without fallback warning"
    );
    let fam_ty = &patched.project["families"]["Studio Door"]["types"]["Custom Flush"];
    assert!((fam_ty["Width"].as_f64().unwrap() - 850.0).abs() < 1e-6);
    assert!((fam_ty["Height"].as_f64().unwrap() - 2050.0).abs() < 1e-6);
}

#[test]
fn p1_door_hinge_side_consistent_across_all_four_wall_directions_and_roundtrip() {
    // 4 walls along +X (south), -X (north), +Y (east), -Y (west), each with 2 doors:
    //   flip_hand = false -> BIMCraft hinge at start jamb (-u) -> IR hand = -u
    //   flip_hand = true  -> BIMCraft hinge at end jamb (+u)   -> IR hand = +u
    let walls = [
        ("south", [0.0, 0.0], [6000.0, 0.0], [1.0, 0.0]),
        ("north", [6000.0, 6000.0], [0.0, 6000.0], [-1.0, 0.0]),
        ("east", [6000.0, 0.0], [6000.0, 6000.0], [0.0, 1.0]),
        ("west", [0.0, 6000.0], [0.0, 0.0], [0.0, -1.0]),
    ];

    let mut elements = Map::new();
    elements.insert(
        "1".to_string(),
        json!({ "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 }),
    );
    let mut id_counter = 10u64;
    for (name, s, e, _u) in walls {
        let wg = format!("wall-{name}");
        elements.insert(
            id_counter.to_string(),
            json!({
                "guid": wg, "category": "wall", "type": "wt-200", "level": "lvl-1",
                "start": s, "end": e, "height": 3000.0
            }),
        );
        id_counter += 1;
        for (flip_hand, off) in [(false, 2000.0), (true, 4000.0)] {
            let dg = format!("door-{name}-{}", if flip_hand { "end" } else { "start" });
            elements.insert(
                id_counter.to_string(),
                json!({
                    "guid": dg, "category": "door", "type": "dt-900", "host": wg,
                    "offset": off, "sill": 0.0, "flip_facing": false, "flip_hand": flip_hand
                }),
            );
            id_counter += 1;
        }
    }

    let project = json!({
        "uid": 202602,
        "types": {
            "wall": { "Ext 200": { "thickness": 200.0 } },
            "door": { "0915 x 2134mm": { "width": 915.0, "height": 2134.0, "sill": 0.0 } }
        },
        "library": {
            "1": { "kind": "type:wall", "name": "Ext 200", "guid": "wt-200" },
            "2": { "kind": "type:door", "name": "0915 x 2134mm", "guid": "dt-900" }
        },
        "elements": elements
    });

    // 1. bimcraft read -> ARC-248: unmirrored doors emit right-handed `hand = [facing_y, -facing_x, 0]`
    //    aligned with `facing` (`hand x facing = +Z`, so Revit places them unmirrored), while preserving
    //    BIMCraft hinge side in `extensions.hinge_side` ("start" / "end") and `extensions.bimcraft_flip_hand`.
    let ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    let ir_elems = ir["elements"].as_array().unwrap();
    for (name, _s, _e, u) in walls {
        for (flip_hand, tag) in [(false, "start"), (true, "end")] {
            let guid = format!("door-{name}-{tag}");
            let d = ir_elems
                .iter()
                .find(|el| el["extensions"]["bimcraft_guid"] == guid)
                .expect("door exported");
            let facing = d["facing"].as_array().unwrap();
            let fx = facing[0].as_f64().unwrap();
            let fy = facing[1].as_f64().unwrap();
            let hand = d["hand"].as_array().unwrap();
            let hx = hand[0].as_f64().unwrap();
            let hy = hand[1].as_f64().unwrap();
            assert!(
                (hx - fy).abs() < 1e-6 && (hy - (-fx)).abs() < 1e-6,
                "wall={name} flip_hand={flip_hand}: expected right-handed hand=[{fy}, {}], got [{hx}, {hy}]",
                -fx
            );
            assert!(
                (hx - u[0]).abs() < 1e-6 && (hy - u[1]).abs() < 1e-6,
                "wall={name} flip_hand={flip_hand}: unflipped facing must align hand with +u=[{}, {}], got [{hx}, {hy}]",
                u[0],
                u[1]
            );
            assert!(
                hx * fy - hy * fx > 0.99,
                "wall={name} flip_hand={flip_hand}: (hand, facing) must be right-handed"
            );
            assert_eq!(d.get("mirrored"), None, "unmirrored door must not set mirrored: true");
            assert_eq!(d["extensions"]["hinge_side"], json!(tag));
            assert_eq!(d["extensions"]["bimcraft_flip_hand"], json!(flip_hand));
        }
    }

    // 2. bimcraft write (fresh, no --base) -> verify every door recovers exact `flip_hand`
    let written = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    let w_elems = written.project["elements"].as_object().unwrap();
    for (name, _s, _e, _u) in walls {
        for (flip_hand, tag) in [(false, "start"), (true, "end")] {
            let guid = format!("door-{name}-{tag}");
            let d = w_elems
                .values()
                .find(|el| el["guid"] == guid)
                .expect("door written");
            assert_eq!(
                d["flip_hand"],
                json!(flip_hand),
                "round-trip mismatch on wall={name} tag={tag}"
            );
        }
    }

    // 3. Direct Revit-pulled door check: south wall (start=[0,0] -> end=[6000,0], u=[1,0]),
    //    Revit M_Single-Flush with hand=[1,0,0] hinges at EAST jamb (+u = s1) -> flip_hand=true!
    //    And optional extensions.hinge_side="start" explicitly overrides hand to flip_hand=false.
    let revit_ir = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "revit:hinge-test" },
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            {
                "sync_key": "wall/south", "kind": "wall", "level": "Level 1", "type_name": "Ext 200",
                "height": 3000.0,
                "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [6000.0, 0.0, 0.0] }
            },
            {
                "sync_key": "door/east-hinge",
                "kind": "family_instance",
                "category": "OST_Doors",
                "family_name": "Single-Flush",
                "type_name": "0915 x 2134mm",
                "host_sync_key": "wall/south",
                "level": "Level 1",
                "location": [2000.0, 0.0, 0.0],
                "facing": [0.0, 1.0, 0.0],
                "hand": [1.0, 0.0, 0.0]
            },
            {
                "sync_key": "door/override-start",
                "kind": "family_instance",
                "category": "OST_Doors",
                "family_name": "Single-Flush",
                "type_name": "0915 x 2134mm",
                "host_sync_key": "wall/south",
                "level": "Level 1",
                "location": [4000.0, 0.0, 0.0],
                "facing": [0.0, 1.0, 0.0],
                "hand": [1.0, 0.0, 0.0],
                "extensions": { "hinge_side": "start" }
            }
        ]
    });
    let revit_written = convert_ir_to_bimc_project_with_diagnostics(&revit_ir, None, None).unwrap();
    let rw_elems = revit_written.project["elements"].as_object().unwrap();
    let d_east = rw_elems
        .values()
        .find(|el| {
            el["category"] == "door"
                && (el["offset"].as_f64().unwrap() - 2000.0).abs() < 1.0
        })
        .unwrap();
    assert_eq!(
        d_east["flip_hand"], true,
        "Revit south-wall hand=[1,0,0] hinges at east jamb (+u = s1) -> flip_hand=true"
    );
    let d_override = rw_elems
        .values()
        .find(|el| {
            el["category"] == "door"
                && (el["offset"].as_f64().unwrap() - 4000.0).abs() < 1.0
        })
        .unwrap();
    assert_eq!(
        d_override["flip_hand"], false,
        "extensions.hinge_side='start' must override hand to flip_hand=false"
    );
}

#[test]
fn pr50_review_base_type_change_and_zero_inch_imperial_type_names() {
    // Finding 1: Changing an existing --base opening's type_name ("1200 x 1500mm" -> "0610 x 0610mm")
    // must NOT copy the old type's 1200x1500 dimensions into the new type, and switching to another
    // existing --base type ("Custom Narrow" 500x1100) must read that target type's dims.
    let base = json!({
        "uid": 202650,
        "types": {
            "wall": { "Ext 200": { "thickness": 200.0 } },
            "window": {
                "1200 x 1500mm": { "width": 1200.0, "height": 1500.0, "sill": 900.0 },
                "Custom Narrow": { "width": 500.0, "height": 1100.0, "sill": 1000.0 }
            }
        },
        "library": {
            "1": { "kind": "type:wall", "name": "Ext 200", "guid": "wt-200" },
            "2": { "kind": "type:window", "name": "1200 x 1500mm", "guid": "wint-1200" },
            "3": { "kind": "type:window", "name": "Custom Narrow", "guid": "wint-narrow" },
            "4": { "kind": "parameter", "name": "bimmux_sync_key", "guid": "p-sk" }
        },
        "parameters": {
            "bimmux_sync_key": { "kind": "text", "scope": "instance", "categories": ["wall", "window", "door"] }
        },
        "elements": {
            "10": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "11": {
                "guid": "w-1", "category": "wall", "type": "wt-200", "level": "lvl-1",
                "start": [0.0, 0.0], "end": [12000.0, 0.0], "height": 3000.0,
                "params": { "p-sk": "wall/1" }
            },
            "12": {
                "guid": "win-1", "category": "window", "type": "wint-1200",
                "host": "w-1", "offset": 2000.0, "sill": 900.0,
                "params": { "p-sk": "win/retype-new" }
            },
            "13": {
                "guid": "win-2", "category": "window", "type": "wint-1200",
                "host": "w-1", "offset": 5000.0, "sill": 900.0,
                "params": { "p-sk": "win/retype-existing" }
            }
        }
    });

    // Finding 2: Imperial feet-inches with 0" (e.g. "3'-0\" x 7'-0\"", "3'-0\" x 6'-8\"", "2'-0\" x 4'-0\"")
    let ir = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "revit:pr50-review" },
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            {
                "sync_key": "wall/1", "kind": "wall", "level": "Level 1", "type_name": "Ext 200",
                "height": 3000.0,
                "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [12000.0, 0.0, 0.0] }
            },
            {
                "sync_key": "win/retype-new",
                "kind": "family_instance",
                "category": "OST_Windows",
                "family_name": "Fixed Window",
                "type_name": "0610 x 0610mm",
                "host_sync_key": "wall/1",
                "level": "Level 1",
                "location": [2000.0, 0.0, 900.0],
                "sill_height": 900.0
            },
            {
                "sync_key": "win/retype-existing",
                "kind": "family_instance",
                "category": "OST_Windows",
                "family_name": "Fixed Window",
                "type_name": "Custom Narrow",
                "host_sync_key": "wall/1",
                "level": "Level 1",
                "location": [5000.0, 0.0, 1000.0],
                "sill_height": 1000.0
            },
            {
                "sync_key": "door/ft-in-zero-1",
                "kind": "family_instance",
                "category": "OST_Doors",
                "family_name": "Single-Flush",
                "type_name": "3'-0\" x 7'-0\"",
                "host_sync_key": "wall/1",
                "level": "Level 1",
                "location": [7500.0, 0.0, 0.0]
            },
            {
                "sync_key": "door/ft-in-zero-2",
                "kind": "family_instance",
                "category": "OST_Doors",
                "family_name": "Single-Flush",
                "type_name": "3'-0\" x 6'-8\"",
                "host_sync_key": "wall/1",
                "level": "Level 1",
                "location": [9500.0, 0.0, 0.0]
            },
            {
                "sync_key": "win/ft-in-zero-3",
                "kind": "family_instance",
                "category": "OST_Windows",
                "family_name": "Fixed Window",
                "type_name": "2'-0\" x 4'-0\"",
                "host_sync_key": "wall/1",
                "level": "Level 1",
                "location": [11000.0, 0.0, 900.0],
                "sill_height": 900.0
            }
        ]
    });

    let res = convert_ir_to_bimc_project_with_diagnostics(&ir, Some(base), None).unwrap();
    let win_types = res.project["types"]["window"].as_object().unwrap();
    let door_types = res.project["types"]["door"].as_object().unwrap();

    // Finding 1 assertions
    assert!((win_types["0610 x 0610mm"]["width"].as_f64().unwrap() - 610.0).abs() < 1e-6);
    assert!((win_types["0610 x 0610mm"]["height"].as_f64().unwrap() - 610.0).abs() < 1e-6);
    assert!((win_types["Custom Narrow"]["width"].as_f64().unwrap() - 500.0).abs() < 1e-6);
    assert!((win_types["Custom Narrow"]["height"].as_f64().unwrap() - 1100.0).abs() < 1e-6);

    // Finding 2 assertions
    assert!((door_types["3'-0\" x 7'-0\""]["width"].as_f64().unwrap() - 914.4).abs() < 0.1);
    assert!((door_types["3'-0\" x 7'-0\""]["height"].as_f64().unwrap() - 2133.6).abs() < 0.1);
    assert!((door_types["3'-0\" x 6'-8\""]["width"].as_f64().unwrap() - 914.4).abs() < 0.1);
    assert!((door_types["3'-0\" x 6'-8\""]["height"].as_f64().unwrap() - 2032.0).abs() < 0.1);
    assert!((win_types["2'-0\" x 4'-0\""]["width"].as_f64().unwrap() - 609.6).abs() < 0.1);
    assert!((win_types["2'-0\" x 4'-0\""]["height"].as_f64().unwrap() - 1219.2).abs() < 0.1);

    assert!(
        !res.diagnostics.iter().any(|d| d["code"] == "BIMCRAFT_OPENING_DIMS_FALLBACK"),
        "none of the valid retyped or imperial 0\" openings should emit fallback warning: {:?}",
        res.diagnostics
    );
    // Top-level zero dimension must still be rejected
    assert_eq!(parse_opening_dims_from_type_name("0 x 2100"), None);
}

#[test]
fn localized_revit_doors_and_windows_write_as_native_openings_without_base() {
    // Regression test for localized Russian (and other non-English) Revit round-trip without --base:
    // 1. `revit.category` ("Двери"/"Окна"/"Türen") must NOT shadow top-level BuiltInCategory
    //    (`OST_Doors`/`OST_Windows`).
    // 2. Localized-only capitalized Cyrillic `revit.category` ("Двери"/"Окна") must match via
    //    Unicode `.to_lowercase()`, writing native BIMCraft "door"/"window" (NOT "component"),
    //    while preserving opening dimensions and `flip_hand`.
    let ir = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "revit:ru-localized-openings" },
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Уровень 1", "elevation": 0.0 },
            {
                "sync_key": "wall/south",
                "kind": "wall",
                "level": "Уровень 1",
                "type_name": "Стена 200",
                "height": 3000.0,
                "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [12000.0, 0.0, 0.0] }
            },
            {
                // Both language-invariant BuiltInCategory and localized Russian revit.category
                "sync_key": "door/ru-both",
                "kind": "family_instance",
                "category": "OST_Doors",
                "revit": { "category": "Двери", "unique_id": "ru-door-1" },
                "family_name": "Дверь однопольная",
                "type_name": "0900 x 2100 мм",
                "host_sync_key": "wall/south",
                "level": "Уровень 1",
                "location": [2000.0, 0.0, 0.0],
                "facing": [0.0, 1.0, 0.0],
                "hand": [1.0, 0.0, 0.0],
                "parameters": { "Ширина": 910.0, "Высота": 2110.0 }
            },
            {
                // Both language-invariant BuiltInCategory and localized Russian revit.category
                "sync_key": "win/ru-both",
                "kind": "family_instance",
                "category": "OST_Windows",
                "revit": { "category": "Окна", "unique_id": "ru-win-1" },
                "family_name": "Окно глухое",
                "type_name": "1200 x 1500 мм",
                "host_sync_key": "wall/south",
                "level": "Уровень 1",
                "location": [4500.0, 0.0, 880.0],
                "sill_height": 880.0,
                "facing": [0.0, 1.0, 0.0],
                "hand": [-1.0, 0.0, 0.0],
                "parameters": { "Ширина": 1220.0, "Высота": 1520.0, "Высота нижнего бруса": 880.0 }
            },
            {
                // Localized-only capitalized Cyrillic revit.category (no top-level category)
                "sync_key": "door/ru-only",
                "kind": "family_instance",
                "revit": { "category": "Двери", "unique_id": "ru-door-2" },
                "family_name": "Дверь входная",
                "type_name": "1000 x 2200 мм",
                "host_sync_key": "wall/south",
                "level": "Уровень 1",
                "location": [7000.0, 0.0, 0.0],
                "facing": [0.0, 1.0, 0.0],
                "hand": [-1.0, 0.0, 0.0]
            },
            {
                // Localized-only capitalized Cyrillic revit.category (no top-level category)
                "sync_key": "win/ru-only",
                "kind": "family_instance",
                "revit": { "category": "Окна", "unique_id": "ru-win-2" },
                "family_name": "Окно поворотное",
                "type_name": "1400 x 1600 мм",
                "host_sync_key": "wall/south",
                "level": "Уровень 1",
                "location": [9000.0, 0.0, 850.0],
                "sill_height": 850.0,
                "facing": [0.0, 1.0, 0.0],
                "hand": [1.0, 0.0, 0.0]
            },
            {
                // Non-English/non-Russian locale with language-invariant OST_Doors
                "sync_key": "door/de-both",
                "kind": "family_instance",
                "category": "OST_Doors",
                "revit": { "category": "Türen", "unique_id": "de-door-1" },
                "family_name": "Einzeltür",
                "type_name": "0850 x 2050 mm",
                "host_sync_key": "wall/south",
                "level": "Уровень 1",
                "location": [10800.0, 0.0, 0.0],
                "facing": [0.0, 1.0, 0.0],
                "hand": [1.0, 0.0, 0.0]
            }
        ]
    });

    let res = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    let elems = res.project["elements"].as_object().unwrap();

    // None of the five hosted openings may fall back to "component"
    assert!(
        !elems.values().any(|el| el["category"] == "component"),
        "localized doors/windows must not be written as components: {elems:#?}"
    );

    let find_at_offset = |want_offset: f64| -> &Value {
        elems
            .values()
            .find(|el| {
                el.get("offset")
                    .and_then(Value::as_f64)
                    .is_some_and(|off| (off - want_offset).abs() < 1.0)
            })
            .unwrap_or_else(|| panic!("missing opening at offset {want_offset}"))
    };

    let d_ru_both = find_at_offset(2000.0);
    assert_eq!(d_ru_both["category"], "door");
    assert_eq!(d_ru_both["flip_hand"], true);

    let w_ru_both = find_at_offset(4500.0);
    assert_eq!(w_ru_both["category"], "window");
    assert_eq!(w_ru_both["flip_hand"], false);
    assert!((w_ru_both["sill"].as_f64().unwrap() - 880.0).abs() < 1e-6);

    let d_ru_only = find_at_offset(7000.0);
    assert_eq!(d_ru_only["category"], "door");
    assert_eq!(d_ru_only["flip_hand"], false);

    let w_ru_only = find_at_offset(9000.0);
    assert_eq!(w_ru_only["category"], "window");
    assert_eq!(w_ru_only["flip_hand"], true);
    assert!((w_ru_only["sill"].as_f64().unwrap() - 850.0).abs() < 1e-6);

    let d_de_both = find_at_offset(10800.0);
    assert_eq!(d_de_both["category"], "door");
    assert_eq!(d_de_both["flip_hand"], true);

    // Dimensions are preserved in BIMCraft opening types
    let door_types = res.project["types"]["door"].as_object().unwrap();
    let win_types = res.project["types"]["window"].as_object().unwrap();

    assert!((door_types["0900 x 2100 мм"]["width"].as_f64().unwrap() - 910.0).abs() < 1e-6);
    assert!((door_types["0900 x 2100 мм"]["height"].as_f64().unwrap() - 2110.0).abs() < 1e-6);
    assert!((door_types["1000 x 2200 мм"]["width"].as_f64().unwrap() - 1000.0).abs() < 1e-6);
    assert!((door_types["1000 x 2200 мм"]["height"].as_f64().unwrap() - 2200.0).abs() < 1e-6);
    assert!((door_types["0850 x 2050 mm"]["width"].as_f64().unwrap() - 850.0).abs() < 1e-6);
    assert!((door_types["0850 x 2050 mm"]["height"].as_f64().unwrap() - 2050.0).abs() < 1e-6);

    assert!((win_types["1200 x 1500 мм"]["width"].as_f64().unwrap() - 1220.0).abs() < 1e-6);
    assert!((win_types["1200 x 1500 мм"]["height"].as_f64().unwrap() - 1520.0).abs() < 1e-6);
    assert!((win_types["1200 x 1500 мм"]["sill"].as_f64().unwrap() - 880.0).abs() < 1e-6);
    assert!((win_types["1400 x 1600 мм"]["width"].as_f64().unwrap() - 1400.0).abs() < 1e-6);
    assert!((win_types["1400 x 1600 мм"]["height"].as_f64().unwrap() - 1600.0).abs() < 1e-6);

    assert!(
        !res.diagnostics
            .iter()
            .any(|d| d["code"] == "BIMCRAFT_OPENING_DIMS_FALLBACK"),
        "unexpected opening dims fallback warning: {:?}",
        res.diagnostics
    );
}

#[test]
fn arc248_hosted_door_window_right_handed_hand_explicit_mirrored_and_conditional_curtain_suffix() {
    let door_fam = json!({
        "category": "door",
        "parameters": [
            { "name": "Width", "kind": "length", "value": 900.0 },
            { "name": "Height", "kind": "length", "value": 2100.0 }
        ],
        "types": { "Standard": { "Width": 900.0, "Height": 2100.0 } },
        "forms": [{
            "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
            "sketch": [
                { "start": ["-Width/2", -25.0], "end": ["Width/2", -25.0] },
                { "start": ["Width/2", -25.0], "end": ["Width/2", 25.0] },
                { "start": ["Width/2", 25.0], "end": ["-Width/2", 25.0] },
                { "start": ["-Width/2", 25.0], "end": ["-Width/2", -25.0] }
            ],
            "from": 0.0,
            "to": "Height"
        }]
    });

    let project = json!({
        "uid": 24801,
        "types": {
            "mullion": { "M50": { "profile": { "kind": "rectangular", "width": 50.0, "depth": 120.0 } } },
            "curtain_panel": { "Glazed": { "thickness": 24.0 } },
            "wall": {
                "Wall_200": { "thickness": 200.0 },
                "CW_Grid": {
                    "thickness": 120.0,
                    "curtain": {
                        "columns": { "segments": [1000.0, 1000.0, 1000.0] },
                        "rows": { "segments": [2400.0] },
                        "panels": [["Glazed", "Glazed", "Glazed"]],
                        "vertical": [[{ "type": "M50" }, { "type": "M50" }, { "type": "M50" }]],
                        "horizontal": [[{ "type": "M50" }, { "type": "M50" }, { "type": "M50" }]],
                        "borders": {
                            "left": { "type": "M50" }, "right": { "type": "M50" },
                            "bottom": { "type": "M50" }, "top": { "type": "M50" }
                        }
                    }
                }
            }
        },
        "library": {
            "1": { "kind": "type:wall", "name": "Wall_200", "guid": "wt-solid" },
            "2": { "kind": "type:wall", "name": "CW_Grid", "guid": "wt-cw" },
            "3": { "kind": "family", "name": "Door_Single", "guid": "fam-dual" },
            "4": { "kind": "family-type", "name": "Door_Single: Standard", "guid": "ft-dual" },
            "5": { "kind": "family", "name": "Door_Curtain", "guid": "fam-cw-only" },
            "6": { "kind": "family-type", "name": "Door_Curtain: Standard", "guid": "ft-cw-only" }
        },
        "families": {
            "Door_Single": door_fam.clone(),
            "Door_Curtain": door_fam
        },
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "2": {
                "guid": "w-solid", "category": "wall", "type": "wt-solid", "level": "lvl-1",
                "start": [0.0, 0.0], "end": [8000.0, 0.0], "height": 3000.0
            },
            "3": {
                "guid": "w-cw", "category": "wall", "type": "wt-cw", "level": "lvl-1",
                "start": [0.0, 4000.0], "end": [3000.0, 4000.0], "height": 2400.0,
                "curtain": { "openings": [[0, 0], [2, 0]] }
            },
            // Unmirrored, flip_facing=false, flip_hand=false -> facing=[0,1,0], hand=[1,0,0]
            "4": {
                "guid": "d-normal", "category": "door", "family": "fam-dual", "type": "ft-dual",
                "host": "w-solid", "offset": 1500.0, "sill": 0.0, "flip_facing": false, "flip_hand": false
            },
            // Unmirrored, flip_facing=true, flip_hand=false -> facing=[0,-1,0], hand=[-1,0,0] (180 deg rotation, right-handed)
            "5": {
                "guid": "d-flip-face", "category": "door", "family": "fam-dual", "type": "ft-dual",
                "host": "w-solid", "offset": 3500.0, "sill": 0.0, "flip_facing": true, "flip_hand": false
            },
            // Explicitly mirrored=true, flip_facing=false -> facing=[0,1,0], hand=[-1,0,0] (left-handed), mirrored=true
            "6": {
                "guid": "d-mirrored", "category": "door", "family": "fam-dual", "type": "ft-dual",
                "host": "w-solid", "offset": 5500.0, "sill": 0.0, "flip_facing": false, "flip_hand": true, "mirrored": true
            },
            // Curtain cell using Door_Single (ALSO used in solid wall!) -> must get "Door_Single (curtain)"
            "7": {
                "guid": "d-cw-dual", "category": "door", "family": "fam-dual", "type": "ft-dual",
                "host": "w-cw", "cell": { "column": 0, "row": 0 }, "flip_facing": false, "flip_hand": false
            },
            // Curtain cell using Door_Curtain (used ONLY in curtain wall!) -> must keep clean "Door_Curtain"
            "8": {
                "guid": "d-cw-only", "category": "door", "family": "fam-cw-only", "type": "ft-cw-only",
                "host": "w-cw", "cell": { "column": 2, "row": 0 }, "flip_facing": false, "flip_hand": true
            }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).expect("ARC-248 IR must validate");
    let els = ir["elements"].as_array().unwrap();
    let by_guid = |g: &str| els.iter().find(|e| e["extensions"]["bimcraft_guid"] == g).unwrap();

    // 1. Unmirrored normal door: right-handed hand=[1,0,0], facing=[0,1,0], hinge_side="start"
    let d_norm = by_guid("d-normal");
    assert_eq!(d_norm["facing"], json!([0.0, 1.0, 0.0]));
    assert_eq!(d_norm["hand"], json!([1.0, 0.0, 0.0]));
    assert!(d_norm.get("mirrored").is_none());
    assert_eq!(d_norm["extensions"]["hinge_side"], json!("start"));

    // 2. Unmirrored flip_facing=true door: right-handed hand=[-1,0,0], facing=[0,-1,0] (hand x facing = +1)
    let d_ff = by_guid("d-flip-face");
    assert_eq!(d_ff["facing"], json!([0.0, -1.0, 0.0]));
    assert_eq!(d_ff["hand"], json!([-1.0, 0.0, 0.0]));
    assert!(d_ff.get("mirrored").is_none());
    assert_eq!(d_ff["extensions"]["hinge_side"], json!("start"));

    // 3. Explicitly mirrored=true door: left-handed hand=[-1,0,0], facing=[0,1,0], mirrored=true
    let d_mir = by_guid("d-mirrored");
    assert_eq!(d_mir["facing"], json!([0.0, 1.0, 0.0]));
    assert_eq!(d_mir["hand"], json!([-1.0, 0.0, 0.0]));
    assert_eq!(d_mir["mirrored"], json!(true));
    assert_eq!(d_mir["extensions"]["hinge_side"], json!("end"));

    // 4. Conditional "(curtain)" suffix:
    //    - Door_Single is used in both solid wall and curtain wall -> curtain cell gets "Door_Single (curtain)"
    //    - Door_Curtain is used exclusively in curtain wall -> keeps clean "Door_Curtain" without "(curtain)"
    assert_eq!(d_norm["family_name"], json!("Door_Single"));
    let d_cw_dual = by_guid("d-cw-dual");
    assert_eq!(d_cw_dual["family_name"], json!("Door_Single (curtain)"));
    let d_cw_only = by_guid("d-cw-only");
    assert_eq!(d_cw_only["family_name"], json!("Door_Curtain"));
    assert_eq!(d_cw_only["extensions"]["hinge_side"], json!("end"));
    assert_eq!(d_cw_only["facing"], json!([0.0, 1.0, 0.0]));
    assert_eq!(d_cw_only["hand"], json!([1.0, 0.0, 0.0]));

    let fdefs = ir["family_definitions"].as_array().unwrap();
    assert!(fdefs.iter().any(|f| f["name"] == "Door_Single" && f["hosting"] == "wall_opening"));
    assert!(fdefs.iter().any(|f| f["name"] == "Door_Single (curtain)" && f["hosting"] == "curtain_panel"));
    assert!(fdefs.iter().any(|f| f["name"] == "Door_Curtain" && f["hosting"] == "curtain_panel"));
    assert!(
        !fdefs.iter().any(|f| f["name"] == "Door_Curtain (curtain)"),
        "curtain-only family must not get unnecessary '(curtain)' suffix"
    );
}
