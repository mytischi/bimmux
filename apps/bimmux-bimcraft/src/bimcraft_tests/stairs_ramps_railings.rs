use super::*;

#[test]
fn stair_ramp_railing_roundtrip_bimc_ir_bimc() {
    let project = json!({
        "uid": 10599,
        "elements": {
            "100000": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "100001": { "guid": "lvl-2", "category": "level", "name": "Level 2", "elevation": 3000.0 },
            "100002": {
                "guid": "st-1",
                "category": "stair",
                "level": "lvl-1",
                "top_level": "lvl-2",
                "start": [1000.0, 2000.0],
                "angle": 0.0,
                "width": 1200.0
            },
            "100003": {
                "guid": "rl-1",
                "category": "railing",
                "host": "st-1",
                "side": "left",
                "height": 1100.0
            },
            "100004": {
                "guid": "rl-2",
                "category": "railing",
                "host": "st-1",
                "side": "right",
                "height": 1100.0
            },
            "100005": {
                "guid": "rmp-1",
                "category": "ramp",
                "level": "lvl-1",
                "start": [5000.0, 2000.0],
                "height": 600.0,
                "width": 1500.0
            },
            "100006": {
                "guid": "rl-3",
                "category": "railing",
                "level": "lvl-2",
                "path": [[0.0, 0.0], [4000.0, 0.0]],
                "height": 1100.0
            }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).expect("converted stair/ramp/railing IR must validate");

    let els = ir["elements"].as_array().unwrap();
    let stair = els.iter().find(|e| e["kind"] == "stair").expect("stair element");
    let ramp = els.iter().find(|e| e["kind"] == "ramp").expect("ramp element");
    let railings: Vec<&Value> = els.iter().filter(|e| e["kind"] == "railing").collect();
    assert_eq!(railings.len(), 3);

    assert_eq!(stair["extensions"]["ifc"]["class"], "IfcStair");
    assert_eq!(ramp["extensions"]["ifc"]["class"], "IfcRamp");
    assert_eq!(stair["width"], 1200.0);
    assert_eq!(stair["height"], 3000.0);
    assert_eq!(ramp["width"], 1500.0);
    assert_eq!(ramp["height"], 600.0);

    let left_rail = railings
        .iter()
        .find(|r| r["side"] == "left")
        .expect("left hosted railing");
    assert_eq!(left_rail["extensions"]["ifc"]["class"], "IfcRailing");
    assert_eq!(left_rail["host_sync_key"], stair["sync_key"]);
    let left_path = left_rail["path"].as_array().expect("derived left railing path");
    assert_eq!(left_path.len(), 1);
    // Stair runs +X along Y=2000, width=1200 -> left edge inset 50 mm is Y = 2000 + (600 - 50) = 2550
    let ly = left_path[0]["start"][1].as_f64().unwrap();
    assert!((ly - 2550.0).abs() < 1.0, "expected left rail Y~2550, got {}", ly);

    let right_rail = railings
        .iter()
        .find(|r| r["side"] == "right")
        .expect("right hosted railing");
    let ry = right_rail["path"][0]["start"][1].as_f64().unwrap();
    assert!((ry - 1450.0).abs() < 1.0, "expected right rail Y~1450, got {}", ry);

    // Reverse IR -> .bimc -> IR roundtrip
    let (bimc2, written, _) = convert_ir_to_bimc_project(&ir, None, Some("Roundtrip")).unwrap();
    assert!(written >= 7, "expected >= 7 elements written, got {}", written);

    let mut ir2 = convert_bimc_project(&bimc2, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir2).expect("roundtripped IR must validate");
    let els2 = ir2["elements"].as_array().unwrap();
    let stair2 = els2.iter().find(|e| e["kind"] == "stair").expect("roundtrip stair");
    let ramp2 = els2.iter().find(|e| e["kind"] == "ramp").expect("roundtrip ramp");
    let railings2: Vec<&Value> = els2.iter().filter(|e| e["kind"] == "railing").collect();
    assert_eq!(stair2["sync_key"], stair["sync_key"]);
    assert_eq!(ramp2["sync_key"], ramp["sync_key"]);
    assert_eq!(railings2.len(), 3);
    let left_rail2 = railings2
        .iter()
        .find(|r| r["side"] == "left")
        .expect("roundtrip left railing");
    assert_eq!(left_rail2["host_sync_key"], stair["sync_key"]);
}

#[test]
fn arc161_stair_offset_sign_waist_risers_hosted_railing_and_roundtrip() {
    let project = json!({
        "uid": 16101,
        "library": {
            "1": { "kind": "type:stair", "name": "Flight", "guid": "st-type-1" }
        },
        "types": {
            "stair": {
                "Flight": { "waist": 180.0 }
            }
        },
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "L1", "elevation": 0.0 },
            "2": { "guid": "lvl-2", "category": "level", "name": "L2", "elevation": 3600.0 },
            // BIMCraft base_offset = -1650 -> 1650 mm ABOVE L1 (IR base_offset = +1650, z_base = 1650)
            "3": {
                "guid": "st-up",
                "category": "stair",
                "type": "st-type-1",
                "level": "lvl-1",
                "height": 1650.0,
                "base_offset": -1650.0,
                "riser": 150.0,
                "tread": 300.0,
                "width": 1150.0,
                "start": [0.0, 2000.0],
                "angle": 0.0
            },
            // BIMCraft base_offset = 600 -> 600 mm BELOW L2 (IR base_offset = -600, z_base = 3000)
            "4": {
                "guid": "st-down",
                "category": "stair",
                "type": "st-type-1",
                "level": "lvl-2",
                "height": 1800.0,
                "base_offset": 600.0,
                "riser": 150.0,
                "tread": 300.0,
                "width": 1150.0,
                "start": [0.0, 4000.0],
                "angle": 0.0
            },
            // Stair spanning L1..L2 with BIMCraft base_offset=300 (down 300 -> -300) and top_offset=300 (down 300 -> 3300) => rise = 3600
            "5": {
                "guid": "st-top",
                "category": "stair",
                "type": "st-type-1",
                "level": "lvl-1",
                "top_level": "lvl-2",
                "base_offset": 300.0,
                "top_offset": 300.0,
                "riser": 150.0,
                "tread": 300.0,
                "width": 1150.0,
                "start": [0.0, 6000.0],
                "angle": 0.0
            },
            // Railing hosted on st-up (must start at Z=1650 and climb to Z=3300)
            "6": {
                "guid": "rl-hosted",
                "category": "railing",
                "level": "lvl-1",
                "host": "st-up",
                "side": "left",
                "height": 1000.0
            },
            // Freestanding railing with BIMCraft base_offset=+500 (positive = UP, must NOT be inverted or double-added)
            "7": {
                "guid": "rl-free",
                "category": "railing",
                "level": "lvl-1",
                "path": [[0.0, 8000.0], [3000.0, 8000.0]],
                "base_offset": 500.0,
                "height": 1000.0
            },
            // Ramp with positive base_offset (keeps positive = UP convention)
            "8": {
                "guid": "rmp-1",
                "category": "ramp",
                "level": "lvl-1",
                "base_offset": 250.0,
                "height": 600.0,
                "width": 1200.0,
                "start": [0.0, 10000.0],
                "angle": 0.0
            }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();
    let els = ir["elements"].as_array().unwrap();

    let st_up = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "3").unwrap();
    assert!((st_up["base_offset"].as_f64().unwrap() - 1650.0).abs() < 1e-6);
    assert!((st_up["runs"][0]["base_elevation"].as_f64().unwrap() - 1650.0).abs() < 1e-6);
    assert!((st_up["height"].as_f64().unwrap() - 1650.0).abs() < 1e-6);
    assert_eq!(st_up["riser_count"].as_u64(), Some(11));
    assert!((st_up["waist_thickness"].as_f64().unwrap() - 180.0).abs() < 1e-6);
    assert!((st_up["length"].as_f64().unwrap() - 3000.0).abs() < 1e-6);

    let st_down = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "4").unwrap();
    assert!((st_down["base_offset"].as_f64().unwrap() - (-600.0)).abs() < 1e-6);
    assert!((st_down["runs"][0]["base_elevation"].as_f64().unwrap() - 3000.0).abs() < 1e-6);
    assert_eq!(st_down["riser_count"].as_u64(), Some(12));
    assert!((st_down["length"].as_f64().unwrap() - 3300.0).abs() < 1e-6);

    let st_top = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "5").unwrap();
    assert!((st_top["base_offset"].as_f64().unwrap() - (-300.0)).abs() < 1e-6);
    assert!((st_top["top_offset"].as_f64().unwrap() - (-300.0)).abs() < 1e-6);
    assert!((st_top["height"].as_f64().unwrap() - 3600.0).abs() < 1e-6);

    let rl_hosted = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "6").unwrap();
    // Hosted stair railing follows the nosing line: starts at base_z + riser = 1650 + 150 = 1800, climbs to 3300
    assert!((rl_hosted["path"][0]["start"][2].as_f64().unwrap() - 1800.0).abs() < 1e-6);
    assert!((rl_hosted["path"][0]["end"][2].as_f64().unwrap() - 3300.0).abs() < 1e-6);

    let rl_free = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "7").unwrap();
    assert!((rl_free["base_offset"].as_f64().unwrap() - 500.0).abs() < 1e-6);
    // Path stays on level datum (0.0) so base_offset (+500) is not double-applied in geom/Revit
    assert!((rl_free["path"][0]["start"][2].as_f64().unwrap() - 0.0).abs() < 1e-6);

    let rmp = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "8").unwrap();
    assert!((rmp["base_offset"].as_f64().unwrap() - 250.0).abs() < 1e-6);
    assert!((rmp["start"][2].as_f64().unwrap() - 250.0).abs() < 1e-6);

    // Round-trip IR -> .bimc -> IR must restore BIMCraft downward stair offsets and preserve railing/ramp sign
    let (bimc_rt, _, _) = convert_ir_to_bimc_project(&ir, None, Some("arc161")).unwrap();
    let rt_els = bimc_rt["elements"].as_object().unwrap();
    let find_rt = |sk: &str| {
        rt_els
            .values()
            .find(|v| v["params"]["bimmux_sync_key"].as_str() == Some(sk))
            .expect("roundtrip element")
    };
    let rt_st_up = find_rt(st_up["sync_key"].as_str().unwrap());
    assert!((rt_st_up["base_offset"].as_f64().unwrap() - (-1650.0)).abs() < 1e-6);
    let rt_st_down = find_rt(st_down["sync_key"].as_str().unwrap());
    assert!((rt_st_down["base_offset"].as_f64().unwrap() - 600.0).abs() < 1e-6);
    let rt_st_top = find_rt(st_top["sync_key"].as_str().unwrap());
    assert!((rt_st_top["base_offset"].as_f64().unwrap() - 300.0).abs() < 1e-6);
    assert!((rt_st_top["top_offset"].as_f64().unwrap() - 300.0).abs() < 1e-6);
    let rt_rl_free = find_rt(rl_free["sync_key"].as_str().unwrap());
    assert!((rt_rl_free["base_offset"].as_f64().unwrap() - 500.0).abs() < 1e-6);
    let rt_rmp = find_rt(rmp["sync_key"].as_str().unwrap());
    assert!((rt_rmp["base_offset"].as_f64().unwrap() - 250.0).abs() < 1e-6);

    let mut ir2 = convert_bimc_project(&bimc_rt, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir2).unwrap();
    let els2 = ir2["elements"].as_array().unwrap();
    let st_up2 = els2.iter().find(|e| e["sync_key"] == st_up["sync_key"]).unwrap();
    assert!((st_up2["base_offset"].as_f64().unwrap() - 1650.0).abs() < 1e-6);
    assert!((st_up2["runs"][0]["base_elevation"].as_f64().unwrap() - 1650.0).abs() < 1e-6);
    let st_down2 = els2.iter().find(|e| e["sync_key"] == st_down["sync_key"]).unwrap();
    assert!((st_down2["base_offset"].as_f64().unwrap() - (-600.0)).abs() < 1e-6);
    let st_top2 = els2.iter().find(|e| e["sync_key"] == st_top["sync_key"]).unwrap();
    assert!((st_top2["base_offset"].as_f64().unwrap() - (-300.0)).abs() < 1e-6);
    assert!((st_top2["top_offset"].as_f64().unwrap() - (-300.0)).abs() < 1e-6);
}

#[test]
fn arc184_ramp_percent_slope_rotation_top_level_types_and_flipped() {
    let project = json!({
        "uid": 18401,
        "library": {
            "1": { "kind": "type:ramp", "name": "Ramp - 200mm", "guid": "rt-slab" },
            "2": { "kind": "type:ramp", "name": "Ramp - Solid", "guid": "rt-solid" },
            "3": { "kind": "type:ramp", "name": "Slab_260", "guid": "rt-layers" }
        },
        "types": {
            "ramp": {
                "Ramp - 200mm": { "thickness": 200.0 },
                "Ramp - Solid": { "thickness": 200.0, "solid": true },
                "Slab_260": { "layers": [{ "thickness": 200.0 }, { "thickness": 60.0 }] }
            }
        },
        "elements": {
            "1": { "guid": "l1", "category": "level", "name": "L1", "elevation": 0.0 },
            "2": { "guid": "l2", "category": "level", "name": "L2", "elevation": 1200.0 },
            // 8.33% slope, 300 mm rise -> length = 300 / 0.0833 = 3601.44 mm (NOT 500 mm)
            "3": {
                "guid": "r-simple", "category": "ramp", "type": "rt-slab", "level": "l1",
                "height": 300.0, "start": [0.0, 0.0], "angle": 0.0, "width": 1200.0, "slope": 8.33
            },
            // Rotated by 30 deg, 8% slope, 400 mm rise -> length 5000 mm
            "4": {
                "guid": "r-rot", "category": "ramp", "type": "rt-layers", "level": "l1",
                "height": 400.0, "start": [0.0, 2000.0], "angle": 30.0, "width": 1200.0, "slope": 8.0
            },
            // top_level overrides height (L2=1200 vs height=3000), 10% -> length 12000 mm
            "5": {
                "guid": "r-top", "category": "ramp", "type": "rt-solid", "level": "l1",
                "top_level": "l2", "height": 3000.0, "start": [0.0, 6000.0], "angle": 0.0, "width": 1200.0, "slope": 10.0
            },
            // Flipped: climbs from x=5000 (z=0) back to x=0 (z=400)
            "6": {
                "guid": "r-flip", "category": "ramp", "type": "rt-slab", "level": "l1",
                "height": 400.0, "start": [0.0, 10000.0], "angle": 0.0, "width": 1200.0, "slope": 8.0, "flipped": true
            },
            // Untyped ramp in project with types.ramp -> solid to base level
            "7": {
                "guid": "r-untyped", "category": "ramp", "level": "l1",
                "height": 500.0, "start": [0.0, 14000.0], "angle": 0.0, "width": 1200.0, "slope": 10.0
            }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();
    let els = ir["elements"].as_array().unwrap();
    let by_id = |id: &str| els.iter().find(|e| e["extensions"]["bimcraft_id"] == id).unwrap();

    let r_simple = by_id("3");
    assert!((r_simple["slope"].as_f64().unwrap() - 0.0833).abs() < 1e-6);
    assert!((r_simple["length"].as_f64().unwrap() - 300.0 / 0.0833).abs() < 1e-3);
    assert!((r_simple["thickness"].as_f64().unwrap() - 200.0).abs() < 1e-6);
    assert!(r_simple.get("solid").is_none());

    let r_rot = by_id("4");
    assert!((r_rot["thickness"].as_f64().unwrap() - 260.0).abs() < 1e-6);
    assert!((r_rot["end"][0].as_f64().unwrap() - 5000.0 * 30.0_f64.to_radians().cos()).abs() < 1e-3);
    assert!((r_rot["end"][1].as_f64().unwrap() - (2000.0 + 5000.0 * 30.0_f64.to_radians().sin())).abs() < 1e-3);

    let r_top = by_id("5");
    assert!((r_top["height"].as_f64().unwrap() - 1200.0).abs() < 1e-6);
    assert!((r_top["length"].as_f64().unwrap() - 12000.0).abs() < 1e-3);
    assert_eq!(r_top["solid"].as_bool(), Some(true));

    let r_flip = by_id("6");
    assert!((r_flip["start"][0].as_f64().unwrap() - 5000.0).abs() < 1e-3);
    assert!((r_flip["start"][2].as_f64().unwrap() - 0.0).abs() < 1e-6);
    assert!((r_flip["end"][0].as_f64().unwrap() - 0.0).abs() < 1e-3);
    assert!((r_flip["end"][2].as_f64().unwrap() - 400.0).abs() < 1e-6);

    let r_untyped = by_id("7");
    assert_eq!(r_untyped["solid"].as_bool(), Some(true));
}

#[test]
fn arc184_ramp_landings_path_line_hosted_railings_and_roundtrip() {
    let project = json!({
        "uid": 18402,
        "library": {
            "1": { "kind": "type:ramp", "name": "Ramp - 200mm", "guid": "rt-slab" },
            "2": { "kind": "type:ramp", "name": "Ramp - Solid", "guid": "rt-solid" }
        },
        "types": {
            "ramp": {
                "Ramp - 200mm": { "thickness": 200.0 },
                "Ramp - Solid": { "thickness": 200.0, "solid": true }
            }
        },
        "elements": {
            "1": { "guid": "l1", "category": "level", "name": "L1", "elevation": 0.0 },
            "2": { "guid": "l2", "category": "level", "name": "L2", "elevation": 3600.0 },
            // Turning landing (90 deg)
            "3": {
                "guid": "r-turn", "category": "ramp", "type": "rt-slab", "level": "l1",
                "height": 800.0, "start": [0.0, 0.0], "angle": 0.0, "width": 1200.0, "slope": 8.0,
                "landings": [{ "at": 400.0, "turn": 90.0 }]
            },
            // Path ramp with corner landing, per-segment slope, and left location line
            "4": {
                "guid": "r-path", "category": "ramp", "type": "rt-slab", "level": "l2",
                "start": [0.0, 8000.0], "width": 1500.0, "slope": 5.0, "line": "left",
                "path": [
                    { "to": [6000.0, 8000.0] },
                    { "to": [7500.0, 8000.0], "landing": true },
                    { "to": [13500.0, 9000.0], "slope": 8.0 }
                ]
            },
            // Hosted railings on r-turn (must follow both flights + turning landing)
            "5": { "guid": "rl-left", "category": "railing", "level": "l1", "host": "r-turn", "side": "left", "height": 1000.0 },
            "6": { "guid": "rl-right", "category": "railing", "level": "l1", "host": "r-turn", "side": "right", "height": 1000.0 }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();
    let els = ir["elements"].as_array().unwrap();
    let by_id = |id: &str| els.iter().find(|e| e["extensions"]["bimcraft_id"] == id).unwrap();

    let r_turn = by_id("3");
    let turn_runs = r_turn["runs"].as_array().unwrap();
    assert_eq!(turn_runs.len(), 2);
    assert!((turn_runs[0]["end"][0].as_f64().unwrap() - 5000.0).abs() < 1e-3);
    assert!((turn_runs[1]["start"][0].as_f64().unwrap() - 5600.0).abs() < 1e-3);
    assert!((turn_runs[1]["start"][1].as_f64().unwrap() - 600.0).abs() < 1e-3);
    assert!((turn_runs[1]["end"][1].as_f64().unwrap() - 5600.0).abs() < 1e-3);
    assert_eq!(r_turn["landings"].as_array().unwrap().len(), 1);

    // Path with line="left" shifts centreline 750 mm to the right (-Y)
    let r_path = by_id("4");
    let path_runs = r_path["runs"].as_array().unwrap();
    assert_eq!(path_runs.len(), 2);
    assert!((path_runs[0]["start"][1].as_f64().unwrap() - 7250.0).abs() < 1e-3);
    assert!((path_runs[0]["end"][2].as_f64().unwrap() - 3900.0).abs() < 1e-3);
    assert!((path_runs[1]["slope"].as_f64().unwrap() - 0.08).abs() < 1e-4);

    // Hosted railings follow r-turn from Z=0 across Z=400 landing up to Z=800
    let rl_l = by_id("5");
    let l_segs = rl_l["path"].as_array().unwrap();
    assert!(l_segs.len() >= 3);
    assert!((l_segs.first().unwrap()["start"][2].as_f64().unwrap() - 0.0).abs() < 1e-3);
    assert!((l_segs.last().unwrap()["end"][2].as_f64().unwrap() - 800.0).abs() < 1e-3);
    assert!((l_segs.last().unwrap()["end"][1].as_f64().unwrap() - 5600.0).abs() < 1e-3);

    // Round-trip write (fresh, no base) -> read preserves percent slope, landings, and path
    let (bimc2, _, _) = convert_ir_to_bimc_project(&ir, None, Some("Roundtrip")).unwrap();
    let b2_els = bimc2["elements"].as_object().unwrap();
    let b2_turn = b2_els
        .values()
        .find(|v| v["params"]["bimmux_sync_key"] == r_turn["sync_key"])
        .unwrap();
    assert!((b2_turn["slope"].as_f64().unwrap() - 8.0).abs() < 1e-4);
    assert_eq!(b2_turn["landings"].as_array().unwrap().len(), 1);
    assert!((b2_turn["landings"][0]["turn"].as_f64().unwrap() - 90.0).abs() < 1e-3);

    let b2_path = b2_els
        .values()
        .find(|v| v["params"]["bimmux_sync_key"] == r_path["sync_key"])
        .unwrap();
    assert!((b2_path["slope"].as_f64().unwrap() - 5.0).abs() < 1e-4);
    assert_eq!(b2_path["path"].as_array().unwrap().len(), 3);

    let mut ir2 = convert_bimc_project(&bimc2, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir2).unwrap();
    let els2 = ir2["elements"].as_array().unwrap();
    let r_turn2 = els2.iter().find(|e| e["sync_key"] == r_turn["sync_key"]).unwrap();
    let r_path2 = els2.iter().find(|e| e["sync_key"] == r_path["sync_key"]).unwrap();
    assert!((r_turn2["runs"][1]["end"][1].as_f64().unwrap() - 5600.0).abs() < 1.0);
    assert!((r_path2["height"].as_f64().unwrap() - r_path["height"].as_f64().unwrap()).abs() < 1.0);
    assert!((r_path2["runs"][1]["end"][0].as_f64().unwrap() - path_runs[1]["end"][0].as_f64().unwrap()).abs() < 1.0);
}

#[test]
fn arc184_ramp_arc_sketch_and_diagnostics_name_the_ramp() {
    let project = json!({
        "uid": 18403,
        "library": {
            "1": { "kind": "type:ramp", "name": "Ramp - 200mm", "guid": "rt-slab" }
        },
        "types": {
            "ramp": { "Ramp - 200mm": { "thickness": 200.0 } }
        },
        "elements": {
            "1": { "guid": "l1", "category": "level", "name": "L1", "elevation": 0.0 },
            // Clean 90 deg arc ramp -> native IR arc curve
            "2": {
                "guid": "r-arc", "category": "ramp", "name": "CurvedEntry", "type": "rt-slab", "level": "l1",
                "start": [0.0, 0.0], "width": 1200.0, "slope": 5.0,
                "path": [{ "to": [3000.0, 3000.0], "arc": 90.0 }]
            },
            // Curved landing -> emits diagnostic naming the ramp
            "3": {
                "guid": "r-arcland", "category": "ramp", "name": "CurvedLanding", "type": "rt-slab", "level": "l1",
                "start": [0.0, 6000.0], "width": 1200.0, "slope": 5.0,
                "path": [
                    { "to": [4000.0, 6000.0] },
                    { "to": [6000.0, 8000.0], "arc": 90.0, "landing": true },
                    { "to": [6000.0, 12000.0] }
                ]
            },
            // Valid sketched ramp -> emits approximation warning naming the ramp
            "4": {
                "guid": "r-sketch", "category": "ramp", "name": "SketchedEntry", "type": "rt-slab", "level": "l1",
                "height": 300.0, "width": 1000.0,
                "sketch": [
                    { "start": [0.0, 16000.0], "end": [4000.0, 16000.0] },
                    { "start": [0.0, 17000.0], "end": [4000.0, 17000.0] },
                    { "style": "ramp run", "start": [0.0, 16000.0], "end": [0.0, 17000.0] },
                    { "style": "ramp run", "start": [4000.0, 16000.0], "end": [4000.0, 17000.0] }
                ]
            },
            // Broken sketch -> emits warning naming the ramp and does NOT emit a silent stub
            "5": {
                "guid": "r-bad-sketch", "category": "ramp", "name": "BrokenSketch", "type": "rt-slab", "level": "l1",
                "height": 300.0, "width": 1000.0,
                "sketch": [{ "start": [0.0, 20000.0], "end": [2000.0, 20000.0] }]
            }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();
    let els = ir["elements"].as_array().unwrap();
    let diags = ir["diagnostics"].as_array().unwrap();

    let r_arc = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "2").unwrap();
    assert_eq!(r_arc["curve"]["type"], "arc");
    assert!(r_arc["height"].as_f64().unwrap() > 230.0);

    // Broken sketch must NOT produce a silently wrong ramp element
    assert!(els.iter().all(|e| e["extensions"]["bimcraft_id"] != "5"));

    // Diagnostics must explicitly name each affected ramp
    assert!(diags.iter().any(|d| {
        d["code"] == "BIMCRAFT_RAMP_ARC_LANDING_TESSELLATED"
            && d["message"].as_str().unwrap_or("").contains("CurvedLanding")
    }));
    assert!(diags.iter().any(|d| {
        d["code"] == "BIMCRAFT_RAMP_SKETCH_APPROXIMATED"
            && d["message"].as_str().unwrap_or("").contains("SketchedEntry")
    }));
    assert!(diags.iter().any(|d| {
        d["code"] == "BIMCRAFT_RAMP_SKETCH_UNSUPPORTED"
            && d["message"].as_str().unwrap_or("").contains("BrokenSketch")
    }));
}

#[test]
fn arc183_stair_write_emits_valid_bimcraft_fields_with_top_level_and_offsets() {
    let project = json!({
        "format": 22,
        "name": "StairTopLevel",
        "uid": 18304,
        "next_id": 100010,
        "units": "mm",
        "types": {
            "wall": {},
            "floor": {},
            "door": {},
            "window": {},
            "stair": { "Flight": { "waist": 180.0 } }
        },
        "library": {
            "999999": { "kind": "type:stair", "name": "Flight", "guid": "st-flight" }
        },
        "elements": {
            "100000": { "guid": "lvl-1", "category": "level", "name": "L1", "elevation": 0.0 },
            "100001": { "guid": "lvl-2", "category": "level", "name": "L2", "elevation": 3600.0 },
            "100002": {
                "guid": "st-1",
                "category": "stair",
                "type": "st-flight",
                "level": "lvl-1",
                "top_level": "lvl-2",
                "base_offset": 200.0,
                "top_offset": 100.0,
                "start": [100.0, 200.0],
                "angle": 90.0,
                "width": 1200.0,
                "riser": 175.0,
                "tread": 280.0
            }
        }
    });

    let ir1 = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    let fresh = convert_ir_to_bimc_project_with_diagnostics(&ir1, None, None).unwrap();
    let st_el = fresh.project["elements"]
        .as_object()
        .unwrap()
        .values()
        .find(|e| e["category"] == "stair")
        .unwrap();

    assert_eq!(st_el["riser"].as_f64(), Some(175.0));
    assert_eq!(st_el["tread"].as_f64(), Some(280.0));
    assert_eq!(st_el["width"].as_f64(), Some(1200.0));
    assert_eq!(st_el["angle"].as_f64(), Some(90.0));
    assert_eq!(st_el["start"], json!([100.0, 200.0]));
    assert_eq!(st_el["base_offset"].as_f64(), Some(200.0));
    assert_eq!(st_el["top_offset"].as_f64(), Some(100.0));
    assert_eq!(st_el["top_level"].as_str(), Some("lvl-2"));
    assert_eq!(fresh.project["types"]["stair"]["Flight"]["waist"], 180.0);
    for forbidden in ["name", "riser_count", "tread_depth", "waist_thickness", "runs", "length", "end"] {
        assert!(st_el.get(forbidden).is_none(), "Stair must not carry unknown field '{}'", forbidden);
    }

    let ir2 = convert_bimc_project(&fresh.project, None, None, "internal", None, false).unwrap();
    let s1 = ir1["elements"].as_array().unwrap().iter().find(|e| e["kind"] == "stair").unwrap();
    let s2 = ir2["elements"].as_array().unwrap().iter().find(|e| e["kind"] == "stair").unwrap();
    assert_eq!(s1["sync_key"], s2["sync_key"]);
    assert_eq!(s1["type_name"], s2["type_name"]);
    assert_eq!(s1["riser_count"], s2["riser_count"]);
    assert!((s1["height"].as_f64().unwrap() - s2["height"].as_f64().unwrap()).abs() < 1e-6);
    assert_eq!(s1["top_level"], s2["top_level"]);
}

#[test]
fn arc185_railing_types_emit_system_types_and_match_heights_insets_and_nosing_z() {
    let project = json!({
        "uid": 18501,
        "library": {
            "1": { "kind": "type:railing", "name": "Simple - 1000mm", "guid": "rt-simple" },
            "2": { "kind": "type:railing", "name": "GlassPanel - 1050mm", "guid": "rt-glass" },
            "3": { "kind": "material", "name": "SteelGrey", "guid": "mat-steel" },
            "4": { "kind": "material", "name": "ClearGlass", "guid": "mat-glass" }
        },
        "materials": {
            "SteelGrey": { "color": [180, 182, 184] },
            "ClearGlass": { "color": [166, 200, 228], "transparency": 70 }
        },
        "types": {
            "railing": {
                "Simple - 1000mm": { "height": 1000.0, "spacing": 120.0 },
                "GlassPanel - 1050mm": {
                    "height": 1050.0,
                    "rails": [{
                        "name": "Top Rail", "shape": "rectangle", "width": 50.0, "depth": 50.0,
                        "height": 1050.0, "extend_start": 100.0, "extend_end": 100.0, "material": "mat-steel"
                    }],
                    "posts": [{
                        "name": "Post", "kind": "post", "shape": "rectangle", "width": 60.0, "depth": 60.0,
                        "spacing": 1200.0, "steps": 3, "top": "Top Rail", "material": "mat-steel"
                    }],
                    "panel": {
                        "thickness": 12.0, "bottom": 100.0, "top": "Top Rail",
                        "top_gap": 20.0, "side_gap": 20.0, "material": "mat-glass"
                    }
                }
            }
        },
        "elements": {
            "1": { "guid": "l1", "category": "level", "name": "L1", "elevation": 0.0 },
            "2": {
                "guid": "st-1", "category": "stair", "level": "l1",
                "start": [0.0, 0.0], "angle": 0.0, "height": 1500.0,
                "riser": 150.0, "tread": 300.0, "width": 1200.0
            },
            "3": {
                "guid": "rl-left", "category": "railing", "type": "rt-simple",
                "level": "l1", "host": "st-1", "side": "left"
            },
            "4": {
                "guid": "rl-path", "category": "railing", "type": "rt-glass",
                "level": "l1", "path": [[0.0, 4000.0], [3600.0, 4000.0]], "base_offset": 200.0
            }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();

    let stypes = ir["system_types"].as_array().unwrap();
    let simple_t = stypes
        .iter()
        .find(|t| t["kind"] == "railing" && t["name"] == "Simple - 1000mm")
        .expect("legacy railing system type");
    assert!((simple_t["height_mm"].as_f64().unwrap() - 1000.0).abs() < 1e-6);
    assert_eq!(simple_t["railing"]["rails"][0]["width_mm"], 50.0);
    assert_eq!(simple_t["railing"]["posts"][0]["kind"], "baluster");
    assert_eq!(simple_t["railing"]["posts"][0]["spacing_mm"], 120.0);

    let glass_t = stypes
        .iter()
        .find(|t| t["kind"] == "railing" && t["name"] == "GlassPanel - 1050mm")
        .expect("glass panel railing system type");
    assert_eq!(glass_t["railing"]["rails"][0]["material"], "SteelGrey");
    assert_eq!(glass_t["railing"]["rails"][0]["extend_start_mm"], 100.0);
    assert_eq!(glass_t["railing"]["panel"]["thickness_mm"], 12.0);
    assert_eq!(glass_t["railing"]["panel"]["material"], "ClearGlass");

    let els = ir["elements"].as_array().unwrap();
    let rl_left = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "3").unwrap();
    assert_eq!(rl_left["type_name"], "Simple - 1000mm");
    assert!((rl_left["height"].as_f64().unwrap() - 1000.0).abs() < 1e-6);
    assert!((rl_left["edge_inset_mm"].as_f64().unwrap() - 50.0).abs() < 1e-6);
    assert_eq!(rl_left["side"], "left");
    let p0 = rl_left["path"][0]["start"].as_array().unwrap();
    let p1 = rl_left["path"][0]["end"].as_array().unwrap();
    // 1200/2 - 50 = 550 mm sideways, starts at first riser nosing Z = 150 mm
    assert!((p0[1].as_f64().unwrap() - 550.0).abs() < 1e-6);
    assert!((p0[2].as_f64().unwrap() - 150.0).abs() < 1e-6);
    assert!((p1[0].as_f64().unwrap() - 2700.0).abs() < 1e-6);
    assert!((p1[2].as_f64().unwrap() - 1500.0).abs() < 1e-6);

    let rl_path = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "4").unwrap();
    assert_eq!(rl_path["type_name"], "GlassPanel - 1050mm");
    assert!((rl_path["height"].as_f64().unwrap() - 1050.0).abs() < 1e-6);
    assert!((rl_path["base_offset"].as_f64().unwrap() - 200.0).abs() < 1e-6);
}

#[test]
fn arc185_stair_landing_and_flipped_arc_ramp_railings() {
    let project = json!({
        "uid": 18502,
        "library": {
            "1": { "kind": "type:railing", "name": "Guard - 1000mm", "guid": "rt-guard" }
        },
        "types": {
            "railing": {
                "Guard - 1000mm": { "height": 1000.0, "spacing": 120.0 }
            }
        },
        "elements": {
            "1": { "guid": "l1", "category": "level", "name": "L1", "elevation": 0.0 },
            "2": {
                "guid": "st-land", "category": "stair", "level": "l1",
                "start": [0.0, 0.0], "angle": 0.0, "height": 1500.0,
                "riser": 150.0, "tread": 300.0, "width": 1200.0,
                "landings": [{ "at": 5.0, "turn": 90.0 }]
            },
            "3": {
                "guid": "rl-st", "category": "railing", "type": "rt-guard",
                "level": "l1", "host": "st-land", "side": "right"
            },
            "4": {
                "guid": "rmp-flip", "category": "ramp", "level": "l1",
                "start": [0.0, 5000.0], "angle": 0.0, "height": 400.0,
                "width": 1500.0, "slope": 8.0, "flipped": true
            },
            "5": {
                "guid": "rl-flip", "category": "railing", "type": "rt-guard",
                "level": "l1", "host": "rmp-flip", "side": "left"
            },
            "6": {
                "guid": "rmp-arc", "category": "ramp", "level": "l1",
                "start": [0.0, 10000.0], "width": 1500.0, "slope": 8.0,
                "path": [{ "to": [3000.0, 13000.0], "arc": 90.0 }]
            },
            "7": {
                "guid": "rl-arc", "category": "railing", "type": "rt-guard",
                "level": "l1", "host": "rmp-arc", "side": "left"
            }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();
    let els = ir["elements"].as_array().unwrap();
    let by_id = |id: &str| els.iter().find(|e| e["extensions"]["bimcraft_id"] == id).unwrap();

    let st = by_id("2");
    assert_eq!(st["runs"].as_array().unwrap().len(), 2);
    assert_eq!(st["landings"].as_array().unwrap().len(), 1);

    let rl_st = by_id("3");
    let st_segs = rl_st["path"].as_array().unwrap();
    assert!(st_segs.len() >= 3, "landing stair railing must span flight 1, landing, and flight 2");
    assert!((st_segs.first().unwrap()["start"][2].as_f64().unwrap() - 150.0).abs() < 1e-3);
    assert!((st_segs.last().unwrap()["end"][2].as_f64().unwrap() - 1500.0).abs() < 1e-3);

    // Flipped ramp climbs from X=5000 (Z=0) back toward X=0 (Z=400); left side going up is Y = 5000 - 700 = 4300
    let rl_flip = by_id("5");
    let flip_segs = rl_flip["path"].as_array().unwrap();
    assert!((flip_segs[0]["start"][0].as_f64().unwrap() - 5000.0).abs() < 1.0);
    assert!((flip_segs[0]["start"][1].as_f64().unwrap() - 4300.0).abs() < 1.0);
    assert!((flip_segs[0]["start"][2].as_f64().unwrap() - 0.0).abs() < 1e-3);
    assert!((flip_segs.last().unwrap()["end"][2].as_f64().unwrap() - 400.0).abs() < 1e-3);

    // Arc ramp railing has multiple curved polyline segments climbing along the arc
    let rl_arc = by_id("7");
    let arc_segs = rl_arc["path"].as_array().unwrap();
    assert!(arc_segs.len() >= 10);
    assert!(arc_segs.last().unwrap()["end"][2].as_f64().unwrap() > 350.0);
}

#[test]
fn arc185_railing_write_roundtrip_preserves_type_and_host_without_flat_path() {
    let project = json!({
        "uid": 18503,
        "library": {
            "1": { "kind": "type:railing", "name": "CustomGlass - 1000", "guid": "rt-cg" },
            "2": { "kind": "material", "name": "GlassMat", "guid": "mat-g" }
        },
        "materials": {
            "GlassMat": { "color": [160, 200, 230], "transparency": 70 }
        },
        "types": {
            "railing": {
                "CustomGlass - 1000": {
                    "height": 1000.0,
                    "transition": "gooseneck",
                    "extension": 60.0,
                    "rails": [{
                        "name": "Top Rail", "shape": "circle", "width": 50.0, "height": 1000.0,
                        "offset": 20.0, "extend_start": 80.0, "extend_end": 80.0
                    }],
                    "posts": [{
                        "name": "Post", "kind": "post", "shape": "rectangle", "width": 60.0, "depth": 60.0,
                        "spacing": 1200.0, "steps": 3, "skip_ends": true, "top": "Top Rail"
                    }],
                    "panel": {
                        "thickness": 12.0, "bottom": 100.0, "top": "Top Rail",
                        "top_gap": 20.0, "side_gap": 25.0, "material": "mat-g"
                    }
                }
            }
        },
        "elements": {
            "1": { "guid": "l1", "category": "level", "name": "L1", "elevation": 0.0 },
            "2": {
                "guid": "st-1", "category": "stair", "level": "l1",
                "start": [0.0, 0.0], "angle": 0.0, "height": 1500.0,
                "riser": 150.0, "tread": 300.0, "width": 1200.0
            },
            "3": {
                "guid": "rl-host", "category": "railing", "type": "rt-cg",
                "level": "l1", "host": "st-1", "side": "left", "flip": true
            },
            "4": {
                "guid": "rl-free", "category": "railing", "type": "rt-cg",
                "level": "l1", "path": [[0.0, 4000.0], [3000.0, 4000.0]], "base_offset": 150.0
            }
        }
    });

    let mut ir1 = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir1).unwrap();

    // Write WITHOUT --base must keep the full railing type AND keep hosted railing as host+side without flat path
    let (bimc_out, _, _) = convert_ir_to_bimc_project(&ir1, None, Some("Roundtrip")).unwrap();
    let written_type = &bimc_out["types"]["railing"]["CustomGlass - 1000"];
    assert_eq!(written_type["height"], 1000.0);
    assert_eq!(written_type["transition"], "gooseneck");
    assert_eq!(written_type["extension"], 60.0);
    assert_eq!(written_type["rails"][0]["shape"], "circle");
    assert_eq!(written_type["rails"][0]["offset"], 20.0);
    assert_eq!(written_type["posts"][0]["skip_ends"], true);
    assert_eq!(written_type["panel"]["thickness"], 12.0);
    assert_eq!(written_type["panel"]["side_gap"], 25.0);

    let b_els = bimc_out["elements"].as_object().unwrap();
    let rl_host_sk = ir1["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["extensions"]["bimcraft_id"] == "3")
        .unwrap()["sync_key"]
        .as_str()
        .unwrap();
    let b_rl_host = b_els
        .values()
        .find(|v| v["params"]["bimmux_sync_key"].as_str() == Some(rl_host_sk))
        .expect("written hosted railing");
    assert!(b_rl_host.get("host").and_then(Value::as_str).is_some(), "hosted railing must keep host");
    assert_eq!(b_rl_host["side"], "left");
    assert_eq!(b_rl_host["flip"], true);
    assert!(b_rl_host.get("path").is_none(), "hosted railing must not be flattened into a path");

    let rl_free_sk = ir1["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["extensions"]["bimcraft_id"] == "4")
        .unwrap()["sync_key"]
        .as_str()
        .unwrap();
    let b_rl_free = b_els
        .values()
        .find(|v| v["params"]["bimmux_sync_key"].as_str() == Some(rl_free_sk))
        .expect("written freestanding railing");
    assert!(b_rl_free.get("host").is_none());
    assert_eq!(b_rl_free["path"], json!([[0.0, 4000.0], [3000.0, 4000.0]]));
    assert_eq!(b_rl_free["base_offset"], 150.0);

    // Read back the written project and verify full railing type preservation
    let mut ir2 = convert_bimc_project(&bimc_out, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir2).unwrap();
    let st1: Vec<&Value> = ir1["system_types"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|t| t["kind"] == "railing")
        .collect();
    let st2: Vec<&Value> = ir2["system_types"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|t| t["kind"] == "railing")
        .collect();
    assert_eq!(st1, st2, "railing system_types must survive read -> write -> read");
}

#[test]
fn arc185_railing_diagnostics_for_missing_type_and_unsupported_hosts() {
    let project = json!({
        "uid": 18504,
        "library": {
            "1": { "kind": "type:railing", "name": "MissingType", "guid": "rt-missing" }
        },
        "types": { "railing": {} },
        "elements": {
            "1": { "guid": "l1", "category": "level", "name": "L1", "elevation": 0.0 },
            "2": {
                "guid": "fl-1", "category": "floor", "level": "l1",
                "boundary": [[0.0, 0.0], [4000.0, 0.0], [4000.0, 4000.0], [0.0, 4000.0]]
            },
            "3": {
                "guid": "st-spiral", "category": "stair", "level": "l1",
                "start": [0.0, 6000.0], "angle": 0.0, "height": 1500.0,
                "riser": 150.0, "tread": 300.0, "width": 1200.0,
                "spiral": { "radius": 1500.0, "sweep": 180.0 }
            },
            "4": {
                "guid": "rl-badtype", "category": "railing", "name": "BalconyGuard",
                "type": "rt-missing", "level": "l1",
                "path": [[0.0, 0.0], [2000.0, 0.0]],
                "hosts": ["fl-1"]
            },
            "5": {
                "guid": "rl-spiral", "category": "railing", "name": "SpiralGuard",
                "level": "l1", "host": "st-spiral", "side": "left"
            },
            "6": {
                "guid": "rl-floor", "category": "railing", "name": "FloorEdgeGuard",
                "level": "l1", "host": "fl-1", "path": [[0.0, 1000.0], [3000.0, 1000.0]]
            }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();
    let diags = ir["diagnostics"].as_array().unwrap();

    assert!(diags.iter().any(|d| {
        d["code"] == "BIMCRAFT_RAILING_TYPE_MISSING"
            && d["message"].as_str().unwrap_or("").contains("BalconyGuard")
    }));
    assert!(diags.iter().any(|d| {
        d["code"] == "BIMCRAFT_RAILING_EXTRA_HOSTS_UNSUPPORTED"
            && d["message"].as_str().unwrap_or("").contains("BalconyGuard")
    }));
    assert!(diags.iter().any(|d| {
        d["code"] == "BIMCRAFT_RAILING_STAIR_HOST_APPROXIMATED"
            && d["message"].as_str().unwrap_or("").contains("SpiralGuard")
    }));
    assert!(diags.iter().any(|d| {
        d["code"] == "BIMCRAFT_RAILING_SURFACE_HOST_UNSUPPORTED"
            && d["message"].as_str().unwrap_or("").contains("FloorEdgeGuard")
    }));
}

#[test]
fn arc255_glass_only_and_multi_group_baluster_railings_roundtrip() {
    let project = json!({
        "uid": 25501,
        "library": {
            "1": { "kind": "type:railing", "name": "Railing_Glass_Parapet", "guid": "rt-glass-only" },
            "2": { "kind": "type:railing", "name": "Railing_MultiGroup", "guid": "rt-multi" },
            "3": { "kind": "material", "name": "Mat_DarkMetal", "guid": "mat-dark" },
            "4": { "kind": "material", "name": "Mat_GlassClear", "guid": "mat-glass" }
        },
        "materials": {
            "Mat_DarkMetal": { "color": [42, 46, 52] },
            "Mat_GlassClear": { "color": [180, 218, 236], "transparency": 70 }
        },
        "types": {
            "railing": {
                "Railing_Glass_Parapet": {
                    "height": 1100.0,
                    "rails": [],
                    "posts": [],
                    "panel": { "thickness": 16.0, "bottom": 40.0, "material": "mat-glass" }
                },
                "Railing_MultiGroup": {
                    "height": 1100.0,
                    "rails": [
                        { "name": "Top Rail", "shape": "rectangle", "width": 50.0, "depth": 40.0, "height": 1100.0, "material": "mat-dark" },
                        { "name": "Mid Rail", "shape": "rectangle", "width": 30.0, "depth": 20.0, "height": 600.0, "material": "mat-dark" },
                        { "name": "Bottom Rail", "shape": "rectangle", "width": 30.0, "depth": 20.0, "height": 100.0, "material": "mat-dark" }
                    ],
                    "posts": [
                        { "name": "Main Post", "kind": "post", "shape": "rectangle", "width": 50.0, "depth": 50.0, "spacing": 1200.0, "top": "Top Rail", "material": "mat-dark" },
                        { "name": "Lower Bar", "kind": "baluster", "shape": "rectangle", "width": 16.0, "depth": 16.0, "spacing": 150.0, "bottom": "Bottom Rail", "top": "Mid Rail", "material": "mat-dark" },
                        { "name": "Upper Bar", "kind": "baluster", "shape": "circle", "width": 12.0, "spacing": 300.0, "bottom": "Mid Rail", "top": "Top Rail", "material": "mat-dark" }
                    ]
                }
            }
        },
        "elements": {
            "1": { "guid": "l1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "2": { "guid": "rl-glass", "category": "railing", "type": "rt-glass-only", "level": "l1", "path": [[0.0, 0.0], [3600.0, 0.0]] },
            "3": { "guid": "rl-multi", "category": "railing", "type": "rt-multi", "level": "l1", "path": [[0.0, 2000.0], [3600.0, 2000.0]] }
        }
    });

    let mut ir1 = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir1).unwrap();

    let stypes = ir1["system_types"].as_array().unwrap();
    let glass = stypes.iter().find(|t| t["name"] == "Railing_Glass_Parapet").expect("glass-only type");
    assert_eq!(glass["railing"]["rails"].as_array().unwrap().len(), 0);
    assert_eq!(glass["railing"]["posts"].as_array().unwrap().len(), 0);
    assert_eq!(glass["railing"]["panel"]["thickness_mm"], 16.0);
    assert_eq!(glass["railing"]["panel"]["material"], "Mat_GlassClear");

    let multi = stypes.iter().find(|t| t["name"] == "Railing_MultiGroup").expect("multi-group type");
    assert_eq!(multi["railing"]["rails"].as_array().unwrap().len(), 3);
    assert_eq!(multi["railing"]["posts"].as_array().unwrap().len(), 3);

    let (bimc2, _, _) = convert_ir_to_bimc_project(&ir1, None, Some("Roundtrip")).unwrap();
    let mut ir2 = convert_bimc_project(&bimc2, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir2).unwrap();

    let stypes2 = ir2["system_types"].as_array().unwrap();
    let glass2 = stypes2.iter().find(|t| t["name"] == "Railing_Glass_Parapet").expect("roundtrip glass-only");
    let multi2 = stypes2.iter().find(|t| t["name"] == "Railing_MultiGroup").expect("roundtrip multi-group");
    assert_eq!(glass, glass2);
    assert_eq!(multi, multi2);
}
