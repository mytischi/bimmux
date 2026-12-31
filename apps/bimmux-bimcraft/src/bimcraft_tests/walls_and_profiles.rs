use super::*;

#[test]
fn arc104_arc_wall_emits_arc_curve_places_door_on_arc_and_computes_curved_room_area() {
    let project = json!({
        "uid": 10401,
        "room_area": "centerline",
        "types": {
            "wall": { "T290": { "thickness": 290.0 } }
        },
        "library": {
            "1": { "kind": "type:wall", "name": "T290", "guid": "wt-290" },
            "2": { "kind": "family", "name": "Door", "guid": "fam-d" },
            "3": { "kind": "family-type", "name": "Door: 900", "guid": "ft-d" }
        },
        "families": {
            "Door": {
                "category": "door",
                "parameters": [
                    { "name": "Width", "kind": "length", "value": 900.0 },
                    { "name": "Height", "kind": "length", "value": 2100.0 }
                ],
                "types": { "900": {} }
            }
        },
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "2": { "guid": "w-pos12", "category": "wall", "type": "wt-290", "level": "lvl-1", "start": [0.0, 5000.0], "end": [10000.0, 5000.0], "height": 3000.0, "arc": 12.0 },
            "3": { "guid": "w-neg20", "category": "wall", "type": "wt-290", "level": "lvl-1", "start": [0.0, 0.0], "end": [10000.0, 0.0], "height": 3000.0, "arc": -20.0 },
            "4": { "guid": "w-arc60", "category": "wall", "type": "wt-290", "level": "lvl-1", "start": [0.0, 15000.0], "end": [10000.0, 15000.0], "height": 3000.0, "arc": 60.0 },
            "5": { "guid": "d-arc", "category": "door", "family": "fam-d", "type": "ft-d", "host": "w-arc60", "offset": 5235.99, "sill": 0.0 },
            // Curved room: 4000x4000 square with top wall bulging outward (+Y) by -90 deg (arc=-90 from [0,4000] to [4000,4000])
            "10": { "guid": "rw1", "category": "wall", "type": "wt-290", "level": "lvl-1", "start": [20000.0, 0.0], "end": [24000.0, 0.0], "height": 3000.0 },
            "11": { "guid": "rw2", "category": "wall", "type": "wt-290", "level": "lvl-1", "start": [24000.0, 0.0], "end": [24000.0, 4000.0], "height": 3000.0 },
            "12": { "guid": "rw3", "category": "wall", "type": "wt-290", "level": "lvl-1", "start": [20000.0, 4000.0], "end": [24000.0, 4000.0], "height": 3000.0, "arc": -90.0 },
            "13": { "guid": "rw4", "category": "wall", "type": "wt-290", "level": "lvl-1", "start": [20000.0, 4000.0], "end": [20000.0, 0.0], "height": 3000.0 },
            "14": { "guid": "rm-arc", "category": "room", "level": "lvl-1", "point": [22000.0, 2000.0], "name": "BayRoom", "number": "1" }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();
    let els = ir["elements"].as_array().unwrap();

    // +12 deg wall: bulges right (-Y) by 5000*tan(3 deg) = 262.039 mm -> mid.y = 4737.961
    let w12 = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "2").unwrap();
    assert_eq!(w12["curve"]["type"], "arc");
    let mid12 = w12["curve"]["mid"].as_array().unwrap();
    assert!((mid12[0].as_f64().unwrap() - 5000.0).abs() < 0.1);
    assert!((mid12[1].as_f64().unwrap() - 4737.961).abs() < 0.2, "mid12={:?}", mid12);

    // -20 deg wall: bulges left (+Y) by 5000*tan(5 deg) = 437.443 mm -> mid.y = 437.443
    let w20 = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "3").unwrap();
    assert_eq!(w20["curve"]["type"], "arc");
    let mid20 = w20["curve"]["mid"].as_array().unwrap();
    assert!((mid20[1].as_f64().unwrap() - 437.443).abs() < 0.2, "mid20={:?}", mid20);

    // Door at half arc length on 60 deg wall sits on the arc midpoint (Y = 15000 - 1339.746 = 13660.254), NOT chord (Y = 15000)!
    let door = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "5").unwrap();
    let dloc = door["location"].as_array().unwrap();
    assert!((dloc[0].as_f64().unwrap() - 5000.0).abs() < 0.5, "dloc={:?}", dloc);
    assert!((dloc[1].as_f64().unwrap() - 13660.254).abs() < 0.5, "dloc={:?}", dloc);

    // Curved bay room area: 4x4 = 16 m2 + 90 deg circular segment of chord 4m (R = 2*sqrt(2), area = R^2/2*(pi/2 - 1) = 4*(0.5708) = 2.283 m2) -> ~18.28 m2
    let room = els.iter().find(|e| e["kind"] == "room").unwrap();
    let area = room["area_m2"].as_f64().unwrap();
    assert!((area - 18.28).abs() < 0.2, "expected ~18.28 m2 curved room area, got {}", area);
}

#[test]
fn arc110_wall_and_column_height_uses_top_level_and_offsets_not_3000() {
    let project = json!({
        "uid": 11001,
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "2": { "guid": "lvl-2", "category": "level", "name": "Level 2", "elevation": 3800.0 },
            // BIMCraft always stores default height=3000 even when top_level is set
            "3": { "guid": "w-top", "category": "wall", "level": "lvl-1", "top_level": "lvl-2", "start": [0.0, 0.0], "end": [5000.0, 0.0], "height": 3000.0, "base_offset": -200.0, "top_offset": -300.0 },
            "4": { "guid": "c-top", "category": "column", "level": "lvl-1", "top_level": "lvl-2", "at": [2000.0, 2000.0], "height": 3000.0, "base_offset": -150.0, "top_offset": -250.0 },
            "5": { "guid": "w-def", "category": "wall", "level": "lvl-1", "start": [0.0, 4000.0], "end": [5000.0, 4000.0] },
            "6": { "guid": "c-exp", "category": "column", "level": "lvl-1", "at": [4000.0, 2000.0], "height": 4200.0 }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();
    let els = ir["elements"].as_array().unwrap();

    let w_top = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "3").unwrap();
    assert!((w_top["height"].as_f64().unwrap() - 3700.0).abs() < 1e-3, "w_top={:?}", w_top);

    let c_top = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "4").unwrap();
    assert!((c_top["height"].as_f64().unwrap() - 3700.0).abs() < 1e-3, "c_top={:?}", c_top);

    let w_def = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "5").unwrap();
    assert!((w_def["height"].as_f64().unwrap() - 3000.0).abs() < 1e-3);

    let c_exp = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "6").unwrap();
    assert!((c_exp["height"].as_f64().unwrap() - 4200.0).abs() < 1e-3);
}

#[test]
fn arc129_plain_wall_location_lines_shift_to_middle_for_all_modes_flips_arcs_and_openings() {
    // Asymmetric 300mm wall: 80mm exterior finish + 200mm structure (core [80, 280]) + 20mm interior finish
    let project = json!({
        "uid": 12901,
        "library": {
            "1": { "kind": "type:wall", "name": "Comp300", "guid": "wt-300" },
            "2": { "kind": "family", "name": "SwingDoor", "guid": "f-door" },
            "3": { "kind": "family-type", "name": "SwingDoor: 900x2100", "guid": "ft-door" }
        },
        "types": {
            "wall": {
                "Comp300": {
                    "thickness": 300.0,
                    "layers": [
                        { "function": "finish", "thickness": 80.0 },
                        { "function": "structure", "thickness": 200.0 },
                        { "function": "finish", "thickness": 20.0 }
                    ]
                }
            }
        },
        "families": {
            "SwingDoor": {
                "category": "door",
                "parameters": [
                    { "name": "Width", "kind": "length", "value": 900.0 },
                    { "name": "Height", "kind": "length", "value": 2100.0 }
                ],
                "types": { "900x2100": { "Width": 900.0, "Height": 2100.0 } },
                "forms": [{
                    "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                    "sketch": [
                        { "start": [-450.0, -25.0], "end": [450.0, -25.0] },
                        { "start": [450.0, -25.0], "end": [450.0, 25.0] },
                        { "start": [450.0, 25.0], "end": [-450.0, 25.0] },
                        { "start": [-450.0, 25.0], "end": [-450.0, -25.0] }
                    ],
                    "from": 0.0,
                    "to": 2100.0
                }]
            }
        },
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            // Straight walls along X from 0 to 5000 (exterior is +Y)
            "10": { "guid": "w-centre", "category": "wall", "type": "wt-300", "level": "lvl-1", "start": [0.0, 0.0], "end": [5000.0, 0.0], "height": 3000.0, "location": "centre" },
            "11": { "guid": "w-ext-fin", "category": "wall", "type": "wt-300", "level": "lvl-1", "start": [0.0, 0.0], "end": [5000.0, 0.0], "height": 3000.0, "location": "exterior-finish" },
            "12": { "guid": "w-int-fin", "category": "wall", "type": "wt-300", "level": "lvl-1", "start": [0.0, 0.0], "end": [5000.0, 0.0], "height": 3000.0, "location": "interior-finish" },
            "13": { "guid": "w-ext-core", "category": "wall", "type": "wt-300", "level": "lvl-1", "start": [0.0, 0.0], "end": [5000.0, 0.0], "height": 3000.0, "location": "exterior-core" },
            "14": { "guid": "w-int-core", "category": "wall", "type": "wt-300", "level": "lvl-1", "start": [0.0, 0.0], "end": [5000.0, 0.0], "height": 3000.0, "location": "interior-core" },
            "15": { "guid": "w-core-ctr", "category": "wall", "type": "wt-300", "level": "lvl-1", "start": [0.0, 0.0], "end": [5000.0, 0.0], "height": 3000.0, "location": "core-centre" },
            // Flipped wall (start/end reversed, exterior is now -Y, so exterior-finish shifts middle to +150)
            "16": { "guid": "w-ext-flip", "category": "wall", "type": "wt-300", "level": "lvl-1", "start": [5000.0, 0.0], "end": [0.0, 0.0], "height": 3000.0, "location": "exterior-finish" },
            // Doors in exterior-finish and interior-finish walls
            "20": { "guid": "d-ext", "category": "door", "family": "f-door", "type": "ft-door", "host": "w-ext-fin", "offset": 2000.0, "sill": 0.0 },
            "21": { "guid": "d-int", "category": "door", "family": "f-door", "type": "ft-door", "host": "w-int-fin", "offset": 3000.0, "sill": 0.0 },
            // Curved wall: 90 deg CCW arc from [0, 0] to [4000, 0] -> center [2000, 2000], r_loc = 2000*sqrt(2) ~= 2828.427
            // exterior-finish (shift=-150): r_mid = r_loc + 150 ~= 2978.427; mid point at [2000, 2000 - r_mid] = [2000, -978.427]
            "30": { "guid": "w-arc-ext", "category": "wall", "type": "wt-300", "level": "lvl-1", "start": [0.0, 0.0], "end": [4000.0, 0.0], "arc": 90.0, "height": 3000.0, "location": "exterior-finish" },
            // Door at 25% of location-line arc length (r_loc * pi / 8)
            "31": { "guid": "d-arc-ext", "category": "door", "family": "f-door", "type": "ft-door", "host": "w-arc-ext", "offset": 1110.7207345395915, "sill": 0.0 },
            // Flipped curved wall: start/end swapped, arc=-90 -> center STILL [2000, 2000], exterior points away from center -> r_mid = r_loc - 150
            "32": { "guid": "w-arc-flip", "category": "wall", "type": "wt-300", "level": "lvl-1", "start": [4000.0, 0.0], "end": [0.0, 0.0], "arc": -90.0, "height": 3000.0, "location": "exterior-finish" }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();

    // No BIMCRAFT_WALL_LOCATION_LINE warning when every wall is resolvable!
    let loc_warns: Vec<&Value> = ir
        .get("diagnostics")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|d| d["code"] == "BIMCRAFT_WALL_LOCATION_LINE")
        .collect();
    assert!(loc_warns.is_empty(), "unexpected location-line warnings: {:?}", loc_warns);

    let els = ir["elements"].as_array().unwrap();
    let by_id = |id: &str| els.iter().find(|e| e["extensions"]["bimcraft_id"] == id).unwrap();

    for (id, expected_y) in [
        ("10", 0.0),
        ("11", -150.0),
        ("12", 150.0),
        ("13", -70.0),
        ("14", 130.0),
        ("15", 30.0),
        ("16", 150.0),
    ] {
        let w = by_id(id);
        let sy = w["curve"]["start"][1].as_f64().unwrap();
        let ey = w["curve"]["end"][1].as_f64().unwrap();
        assert!((sy - expected_y).abs() < 1e-4 && (ey - expected_y).abs() < 1e-4, "wall {id}: y=({sy}, {ey}) expected {expected_y}");
    }

    // Doors stay on their shifted wall middle lines
    let d_ext = by_id("20");
    assert!((d_ext["location"][0].as_f64().unwrap() - 2000.0).abs() < 1e-4);
    assert!((d_ext["location"][1].as_f64().unwrap() - (-150.0)).abs() < 1e-4);
    let d_int = by_id("21");
    assert!((d_int["location"][0].as_f64().unwrap() - 3000.0).abs() < 1e-4);
    assert!((d_int["location"][1].as_f64().unwrap() - 150.0).abs() < 1e-4);

    // Arc wall exterior-finish: r_loc = 2000*sqrt(2), r_mid = r_loc + 150
    let r_loc = 2000.0 * std::f64::consts::SQRT_2;
    let r_mid_ext = r_loc + 150.0;
    let w_arc = by_id("30");
    assert_eq!(w_arc["curve"]["type"], "arc");
    let mid_arc = w_arc["curve"]["mid"].as_array().unwrap();
    assert!((mid_arc[0].as_f64().unwrap() - 2000.0).abs() < 0.05);
    assert!((mid_arc[1].as_f64().unwrap() - (2000.0 - r_mid_ext)).abs() < 0.05, "mid={:?}", mid_arc);

    // Door at 25% of location-line arc stays at angle -135 + 22.5 = -112.5 deg on radius r_mid_ext!
    let ang = (-112.5_f64).to_radians();
    let exp_dx = 2000.0 + r_mid_ext * ang.cos();
    let exp_dy = 2000.0 + r_mid_ext * ang.sin();
    let d_arc = by_id("31");
    assert!((d_arc["location"][0].as_f64().unwrap() - exp_dx).abs() < 0.1, "d_arc={:?} exp=({exp_dx}, {exp_dy})", d_arc["location"]);
    assert!((d_arc["location"][1].as_f64().unwrap() - exp_dy).abs() < 0.1, "d_arc={:?} exp=({exp_dx}, {exp_dy})", d_arc["location"]);

    // Flipped arc wall exterior-finish: r_mid = r_loc - 150
    let r_mid_flip = r_loc - 150.0;
    let w_arc_flip = by_id("32");
    let mid_flip = w_arc_flip["curve"]["mid"].as_array().unwrap();
    assert!((mid_flip[0].as_f64().unwrap() - 2000.0).abs() < 0.05);
    assert!((mid_flip[1].as_f64().unwrap() - (2000.0 - r_mid_flip)).abs() < 0.05, "mid_flip={:?}", mid_flip);

    // Unresolvable cases (unknown location, unknown wall type, slanted non-centre wall) still warn
    let bad_proj = json!({
        "uid": 12902,
        "types": { "wall": { "W200": { "thickness": 200.0 } } },
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "2": { "guid": "w-bad-loc", "category": "wall", "type": "W200", "level": "lvl-1", "start": [0.0, 0.0], "end": [3000.0, 0.0], "location": "custom-line" },
            "3": { "guid": "w-no-type", "category": "wall", "type": "MissingType", "level": "lvl-1", "start": [0.0, 1000.0], "end": [3000.0, 1000.0], "location": "exterior-finish" },
            "4": { "guid": "w-slanted", "category": "wall", "type": "W200", "level": "lvl-1", "start": [0.0, 2000.0], "end": [3000.0, 2000.0], "location": "exterior-finish", "slant": 10.0 }
        }
    });
    let bad_ir = convert_bimc_project(&bad_proj, None, None, "internal", None, false).unwrap();
    let w_diag = bad_ir["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["code"] == "BIMCRAFT_WALL_LOCATION_LINE")
        .expect("expected BIMCRAFT_WALL_LOCATION_LINE warning for unresolvable walls");
    assert_eq!(w_diag["metrics"]["bimcraft_ids"], json!(["2", "3", "4"]));
}

#[test]
fn arc147_join_ends_emitted_only_for_joinable_plain_walls() {
    let project = json!({
        "uid": 14701,
        "library": {
            "1": { "kind": "type:wall", "name": "W200", "guid": "wt-200" }
        },
        "types": {
            "wall": { "W200": { "thickness": 200.0 } }
        },
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "2": { "guid": "w-default", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [0.0, 0.0], "end": [4000.0, 0.0], "height": 3000.0 },
            "3": { "guid": "w-nojoin", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [4000.0, 0.0], "end": [4000.0, 3000.0], "height": 3000.0, "join": false },
            "4": { "guid": "w-panel", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [0.0, 3000.0], "end": [1000.0, 3000.0], "height": 3000.0, "panel_of": { "wall": "cw-1", "cell": [0, 0] } }
        }
    });

    let ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    let els = ir["elements"].as_array().unwrap();
    let by_id = |id: &str| {
        els.iter()
            .find(|e| e["extensions"]["bimcraft_id"] == id)
            .unwrap()
    };
    assert_eq!(by_id("2").get("join_ends").and_then(Value::as_bool), Some(true));
    assert!(by_id("3").get("join_ends").is_none());
    assert!(by_id("4").get("join_ends").is_none());
}

#[test]
fn wall_and_floor_type_thickness_resolution_and_fallback_warning() {
    // N1 regression test:
    // 1. Wall with `thickness_mm: 150.0` writes `types.wall["Generic - 150mm"].thickness == 150.0`
    //    even when a second wall sharing the same type omits `thickness_mm`.
    // 2. Floor with `thickness_mm: 400.0` writes `400.0`, and floor backed by `system_types[]`
    //    writes `320.0`.
    // 3. Floor without `thickness_mm` or `system_types[]` parses `400.0` from `"Generic Floor - 400mm"`
    //    (plus Cyrillic `"Плита 250 мм"` -> `250.0` and Imperial `"Deck - 12\""` -> `304.8`).
    // 4. Unparseable wall/floor types without thickness fall back to `200.0` AND emit
    //    `BIMCRAFT_TYPE_THICKNESS_FALLBACK` warnings naming `kind`, `type_name`, and `200.0`.
    let rect_loop = |x0: f64, y0: f64, x1: f64, y1: f64| {
        json!([
            { "type": "line", "start": [x0, y0, 0.0], "end": [x1, y0, 0.0] },
            { "type": "line", "start": [x1, y0, 0.0], "end": [x1, y1, 0.0] },
            { "type": "line", "start": [x1, y1, 0.0], "end": [x0, y1, 0.0] },
            { "type": "line", "start": [x0, y1, 0.0], "end": [x0, y0, 0.0] }
        ])
    };

    let ir = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "revit:n1-thickness-audit" },
        "system_types": [
            { "kind": "floor", "name": "Sys Slab Custom", "thickness_mm": 320.0 }
        ],
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            {
                // First wall of shared type omits thickness_mm; second supplies 150.0 -> must resolve 150.0!
                "sync_key": "wall/p1",
                "kind": "wall",
                "level": "Level 1",
                "type_name": "Generic - 150mm",
                "height": 3000.0,
                "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [4000.0, 0.0, 0.0] }
            },
            {
                "sync_key": "wall/p2",
                "kind": "wall",
                "level": "Level 1",
                "type_name": "Generic - 150mm",
                "thickness_mm": 150.0,
                "height": 3000.0,
                "curve": { "type": "line", "start": [0.0, 2000.0, 0.0], "end": [4000.0, 2000.0, 0.0] }
            },
            {
                // Explicit thickness_mm overrides any name number
                "sync_key": "wall/p3",
                "kind": "wall",
                "level": "Level 1",
                "type_name": "Partition Named",
                "thickness_mm": 125.0,
                "height": 3000.0,
                "curve": { "type": "line", "start": [0.0, 4000.0, 0.0], "end": [4000.0, 4000.0, 0.0] }
            },
            {
                // Unparseable wall name without thickness -> fallback 200.0 + warning
                "sync_key": "wall/unknown",
                "kind": "wall",
                "level": "Level 1",
                "type_name": "Mystery Partition C25",
                "height": 3000.0,
                "curve": { "type": "line", "start": [0.0, 6000.0, 0.0], "end": [4000.0, 6000.0, 0.0] }
            },
            {
                // Floor with explicit thickness_mm
                "sync_key": "floor/explicit",
                "kind": "floor",
                "level": "Level 1",
                "type_name": "Explicit Slab",
                "thickness_mm": 400.0,
                "boundary": rect_loop(0.0, 0.0, 3000.0, 3000.0)
            },
            {
                // Floor backed by system_types[]
                "sync_key": "floor/systype",
                "kind": "floor",
                "level": "Level 1",
                "type_name": "Sys Slab Custom",
                "boundary": rect_loop(4000.0, 0.0, 7000.0, 3000.0)
            },
            {
                // Floor without thickness_mm -> parsed from type name "Generic Floor - 400mm"
                "sync_key": "floor/parsed-en",
                "kind": "floor",
                "level": "Level 1",
                "type_name": "Generic Floor - 400mm",
                "boundary": rect_loop(8000.0, 0.0, 11000.0, 3000.0)
            },
            {
                // Floor without thickness_mm -> parsed from Cyrillic type name "Плита 250 мм"
                "sync_key": "floor/parsed-ru",
                "kind": "floor",
                "level": "Level 1",
                "type_name": "Плита 250 мм",
                "boundary": rect_loop(12000.0, 0.0, 15000.0, 3000.0)
            },
            {
                // Floor without thickness_mm -> parsed from Imperial type name "Deck - 12\""
                "sync_key": "floor/parsed-in",
                "kind": "floor",
                "level": "Level 1",
                "type_name": "Deck - 12\"",
                "boundary": rect_loop(16000.0, 0.0, 19000.0, 3000.0)
            },
            {
                // Unparseable floor name without thickness -> fallback 200.0 + warning
                "sync_key": "floor/unknown",
                "kind": "floor",
                "level": "Level 1",
                "type_name": "Custom Slab Type 2",
                "boundary": rect_loop(20000.0, 0.0, 23000.0, 3000.0)
            }
        ]
    });

    let res = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    let wall_types = res.project["types"]["wall"].as_object().unwrap();
    let floor_types = res.project["types"]["floor"].as_object().unwrap();

    assert!((wall_types["Generic - 150mm"]["thickness"].as_f64().unwrap() - 150.0).abs() < 1e-6);
    assert!((wall_types["Partition Named"]["thickness"].as_f64().unwrap() - 125.0).abs() < 1e-6);
    assert!((wall_types["Mystery Partition C25"]["thickness"].as_f64().unwrap() - 200.0).abs() < 1e-6);

    assert!((floor_types["Explicit Slab"]["thickness"].as_f64().unwrap() - 400.0).abs() < 1e-6);
    assert!((floor_types["Sys Slab Custom"]["thickness"].as_f64().unwrap() - 320.0).abs() < 1e-6);
    assert!((floor_types["Generic Floor - 400mm"]["thickness"].as_f64().unwrap() - 400.0).abs() < 1e-6);
    assert!((floor_types["Плита 250 мм"]["thickness"].as_f64().unwrap() - 250.0).abs() < 1e-6);
    assert!((floor_types["Deck - 12\""]["thickness"].as_f64().unwrap() - 304.8).abs() < 1e-6);
    assert!((floor_types["Custom Slab Type 2"]["thickness"].as_f64().unwrap() - 200.0).abs() < 1e-6);

    let fb_warns: Vec<&Value> = res
        .diagnostics
        .iter()
        .filter(|d| d["code"] == "BIMCRAFT_TYPE_THICKNESS_FALLBACK" && d["level"] == "warn")
        .collect();
    assert_eq!(
        fb_warns.len(),
        2,
        "only the 2 unparseable types should emit BIMCRAFT_TYPE_THICKNESS_FALLBACK: {fb_warns:#?}"
    );
    assert!(fb_warns.iter().any(|d| {
        d["metrics"]["kind"] == "wall"
            && d["metrics"]["type_name"] == "Mystery Partition C25"
            && (d["metrics"]["fallback_mm"].as_f64().unwrap() - 200.0).abs() < 1e-6
    }));
    assert!(fb_warns.iter().any(|d| {
        d["metrics"]["kind"] == "floor"
            && d["metrics"]["type_name"] == "Custom Slab Type 2"
            && (d["metrics"]["fallback_mm"].as_f64().unwrap() - 200.0).abs() < 1e-6
    }));

    // Existing --base thickness is preserved when IR omits thickness_mm and system_types
    let base = json!({
        "uid": 91001,
        "types": {
            "floor": { "Custom Slab Type 2": { "thickness": 275.0 } }
        },
        "library": {
            "1": { "kind": "type:floor", "name": "Custom Slab Type 2", "guid": "ft-275" }
        },
        "elements": {
            "10": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 }
        }
    });
    let ir_base = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "revit:n1-base-preserve" },
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            {
                "sync_key": "floor/base",
                "kind": "floor",
                "level": "Level 1",
                "type_name": "Custom Slab Type 2",
                "boundary": rect_loop(0.0, 0.0, 3000.0, 3000.0)
            }
        ]
    });
    let res_base = convert_ir_to_bimc_project_with_diagnostics(&ir_base, Some(base), None).unwrap();
    assert!(
        (res_base.project["types"]["floor"]["Custom Slab Type 2"]["thickness"].as_f64().unwrap()
            - 275.0)
            .abs()
            < 1e-6
    );
    assert!(
        !res_base
            .diagnostics
            .iter()
            .any(|d| d["code"] == "BIMCRAFT_TYPE_THICKNESS_FALLBACK"),
        "existing --base thickness must not emit fallback warning"
    );

    // PR #52 review Findings 1 & 2:
    // - 2D W x H pairs (Revit ceiling grids, tiles, imperial pairs) must NEVER parse their second
    //   dimension as thickness, while words ending in 'x' ("Box 200mm") still parse.
    // - Kind-specific fallbacks must hold: ceiling => 20.0 mm, roof => 300.0 mm, wall/floor => 200.0 mm.
    for pair_name in [
        "600 x 600mm Grid",
        "600 x 1200mm Grid",
        "2' x 4' ACT System",
        "Tile 300mm x 600mm",
        "Floor 200mm x 300mm",
        "Grid 600 × 600mm",
        "Grid 600 * 600mm",
    ] {
        assert_eq!(
            parse_thickness_from_type_name(pair_name),
            None,
            "2D dimension pair '{pair_name}' must not be parsed as thickness"
        );
    }
    assert_eq!(parse_thickness_from_type_name("Box 200mm"), Some(200.0));
    assert_eq!(
        parse_thickness_from_type_name("Generic Floor - 400mm"),
        Some(400.0)
    );

    let ir_ceil_roof = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "revit:n1-ceil-roof-fallback" },
        "system_types": [
            { "kind": "ceiling", "name": "600 x 1200mm Grid" },
            { "kind": "roof", "name": "Unlabeled Pitched Roof" }
        ],
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            {
                "sync_key": "ceil/grid-1",
                "kind": "ceiling",
                "level": "Level 1",
                "type_name": "600 x 600mm Grid",
                "offset": 2700.0,
                "boundary": rect_loop(0.0, 0.0, 4000.0, 4000.0)
            },
            {
                "sync_key": "ceil/grid-2",
                "kind": "ceiling",
                "level": "Level 1",
                "type_name": "600 x 1200mm Grid",
                "offset": 2700.0,
                "boundary": rect_loop(5000.0, 0.0, 9000.0, 4000.0)
            },
            {
                "sync_key": "roof/plain",
                "kind": "roof",
                "level": "Level 1",
                "type_name": "Unlabeled Pitched Roof",
                "boundary": rect_loop(0.0, 0.0, 4000.0, 4000.0)
            },
            {
                "sync_key": "roof/direct",
                "kind": "roof",
                "level": "Level 1",
                "type_name": "Generic Standing Seam",
                "boundary": rect_loop(5000.0, 0.0, 9000.0, 4000.0)
            }
        ]
    });
    let res_cr = convert_ir_to_bimc_project_with_diagnostics(&ir_ceil_roof, None, None).unwrap();
    let ceil_types = res_cr.project["types"]["ceiling"].as_object().unwrap();
    let roof_types = res_cr.project["types"]["roof"].as_object().unwrap();
    assert!((ceil_types["600 x 600mm Grid"]["thickness"].as_f64().unwrap() - 20.0).abs() < 1e-6);
    assert!((ceil_types["600 x 1200mm Grid"]["thickness"].as_f64().unwrap() - 20.0).abs() < 1e-6);
    assert!(
        (roof_types["Unlabeled Pitched Roof"]["thickness"].as_f64().unwrap() - 300.0).abs() < 1e-6
    );
    assert!(
        (roof_types["Generic Standing Seam"]["thickness"].as_f64().unwrap() - 300.0).abs() < 1e-6
    );
    let cr_warns: Vec<&Value> = res_cr
        .diagnostics
        .iter()
        .filter(|d| d["code"] == "BIMCRAFT_TYPE_THICKNESS_FALLBACK" && d["level"] == "warn")
        .collect();
    assert_eq!(cr_warns.len(), 4, "expected 4 kind-specific fallbacks: {cr_warns:#?}");
    assert!(cr_warns.iter().any(|d| {
        d["metrics"]["kind"] == "ceiling"
            && d["metrics"]["type_name"] == "600 x 600mm Grid"
            && (d["metrics"]["fallback_mm"].as_f64().unwrap() - 20.0).abs() < 1e-6
    }));
    assert!(cr_warns.iter().any(|d| {
        d["metrics"]["kind"] == "roof"
            && d["metrics"]["type_name"] == "Generic Standing Seam"
            && (d["metrics"]["fallback_mm"].as_f64().unwrap() - 300.0).abs() < 1e-6
    }));
}

#[test]
fn arc226_bimcraft_wall_profile_axis_aligned_gable_to_ir() {
    let project = json!({
        "uid": 22601,
        "types": { "wall": { "W200": { "thickness": 200.0 } } },
        "library": { "1": { "kind": "type:wall", "name": "W200", "guid": "wt-200" } },
        "elements": {
            "10": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "11": {
                "guid": "wall-gable-pent",
                "category": "wall",
                "type": "wt-200",
                "level": "lvl-1",
                "start": [0.0, 0.0],
                "end": [6000.0, 0.0],
                "height": 3000.0,
                "profile": [[[0.0, 0.0], [6000.0, 0.0], [6000.0, 3000.0], [3000.0, 5000.0], [0.0, 3000.0]]]
            },
            "12": {
                "guid": "wall-gable-tri",
                "category": "wall",
                "type": "wt-200",
                "level": "lvl-1",
                "start": [0.0, 4000.0],
                "end": [8400.0, 4000.0],
                "height": 2941.0,
                // Repeated closing vertex and duplicate consecutive vertex must be deduplicated cleanly
                "profile": [[[0.0, 0.0], [0.0, 0.0], [8400.0, 0.0], [4200.0, 2941.0], [0.0, 0.0]]]
            }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();

    let warns: Vec<&Value> = ir
        .get("diagnostics")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter(|d| d["code"] == "BIMCRAFT_WALL_PROFILE_UNSUPPORTED")
                .collect()
        })
        .unwrap_or_default();
    assert!(warns.is_empty(), "unexpected profile warnings: {warns:#?}");

    let els = ir["elements"].as_array().unwrap();
    let pent = els
        .iter()
        .find(|e| e["extensions"]["bimcraft_guid"] == "wall-gable-pent")
        .unwrap();
    let pent_prof = pent["profile"].as_array().unwrap();
    let expected_pent = [
        [0.0, 0.0, 0.0],
        [6000.0, 0.0, 0.0],
        [6000.0, 0.0, 3000.0],
        [3000.0, 0.0, 5000.0],
        [0.0, 0.0, 3000.0],
    ];
    assert_eq!(pent_prof.len(), expected_pent.len());
    for i in 0..expected_pent.len() {
        let seg = &pent_prof[i];
        assert_eq!(seg["type"], "line");
        let a = expected_pent[i];
        let b = expected_pent[(i + 1) % expected_pent.len()];
        for k in 0..3 {
            assert!((seg["start"][k].as_f64().unwrap() - a[k]).abs() < 1e-6);
            assert!((seg["end"][k].as_f64().unwrap() - b[k]).abs() < 1e-6);
        }
    }
    assert!(pent.get("curve").is_some());
    assert_eq!(pent["height"], 3000.0);

    let tri = els
        .iter()
        .find(|e| e["extensions"]["bimcraft_guid"] == "wall-gable-tri")
        .unwrap();
    let tri_prof = tri["profile"].as_array().unwrap();
    assert_eq!(tri_prof.len(), 3);
    assert_eq!(tri_prof[0]["start"], json!([0.0, 4000.0, 0.0]));
    assert_eq!(tri_prof[0]["end"], json!([8400.0, 4000.0, 0.0]));
    assert_eq!(tri_prof[1]["end"], json!([4200.0, 4000.0, 2941.0]));
    assert_eq!(tri_prof[2]["end"], json!([0.0, 4000.0, 0.0]));
}

#[test]
fn arc226_bimcraft_wall_profile_rotated_base_offset_and_origin_shift() {
    let wall_len = 6000.0f64;
    let angle = std::f64::consts::FRAC_PI_4; // 45 deg
    let (sa, ca) = angle.sin_cos();
    let raw_start = [1000.0, 2000.0];
    let raw_end = [raw_start[0] + wall_len * ca, raw_start[1] + wall_len * sa];
    let origin_base = [500.0, 1000.0, 100.0];
    let level_elev = 3000.0;
    let base_offset = 250.0;
    // exterior-finish on 200mm wall shifts centerline 100mm to the right (-left = +[sa, -ca] * 100)
    let shift = -100.0;
    let left = [-sa, ca];
    let cl_start = [raw_start[0] + left[0] * shift, raw_start[1] + left[1] * shift];

    let project = json!({
        "uid": 22602,
        "coordinates": { "base": origin_base },
        "types": { "wall": { "W200": { "thickness": 200.0 } } },
        "library": { "1": { "kind": "type:wall", "name": "W200", "guid": "wt-200" } },
        "elements": {
            "10": { "guid": "lvl-2", "category": "level", "name": "Level 2", "elevation": level_elev },
            "11": {
                "guid": "wall-rot-45",
                "category": "wall",
                "type": "wt-200",
                "level": "lvl-2",
                "start": raw_start,
                "end": raw_end,
                "height": 3000.0,
                "base_offset": base_offset,
                "location": "exterior-finish",
                "profile": [[[0.0, 0.0], [6000.0, 0.0], [6000.0, 2800.0], [3000.0, 4600.0], [0.0, 2800.0]]]
            }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "project_base", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();

    let wall = ir["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["kind"] == "wall")
        .unwrap();
    let prof = wall["profile"].as_array().unwrap();
    assert_eq!(prof.len(), 5);

    let base_z = level_elev + base_offset;
    let expected_2d = [
        [0.0, 0.0],
        [6000.0, 0.0],
        [6000.0, 2800.0],
        [3000.0, 4600.0],
        [0.0, 2800.0],
    ];
    for (i, &[along, up]) in expected_2d.iter().enumerate() {
        let exp = [
            cl_start[0] + ca * along - origin_base[0],
            cl_start[1] + sa * along - origin_base[1],
            base_z + up - origin_base[2],
        ];
        let got = prof[i]["start"].as_array().unwrap();
        for k in 0..3 {
            assert!(
                (got[k].as_f64().unwrap() - exp[k]).abs() < 1e-6,
                "vertex {i} coord {k}: got {}, expected {}",
                got[k],
                exp[k]
            );
        }
        // Check exact head-to-tail closure with previous segment end
        let prev_end = prof[(i + 4) % 5]["end"].as_array().unwrap();
        for k in 0..3 {
            assert!((prev_end[k].as_f64().unwrap() - got[k].as_f64().unwrap()).abs() < 1e-9);
        }
    }
    // First profile vertex (0, 0) must coincide with IR wall curve.start
    for k in 0..3 {
        let cs = wall["curve"]["start"][k].as_f64().unwrap();
        let ps = prof[0]["start"][k].as_f64().unwrap();
        assert!((cs - ps).abs() < 1e-6);
    }
}

#[test]
fn arc226_bimcraft_wall_profile_unsupported_emits_structured_warnings() {
    let project = json!({
        "uid": 22603,
        "types": { "wall": { "W200": { "thickness": 200.0 } } },
        "library": { "1": { "kind": "type:wall", "name": "W200", "guid": "wt-200" } },
        "elements": {
            "10": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "11": {
                "guid": "wall-multi-loop",
                "category": "wall",
                "type": "wt-200",
                "level": "lvl-1",
                "start": [0.0, 0.0],
                "end": [8000.0, 0.0],
                "height": 4000.0,
                "params": { "bimmux_sync_key": "wall/multi_loop_hole" },
                "profile": [
                    [[0.0, 0.0], [8000.0, 0.0], [8000.0, 4000.0], [0.0, 4000.0]],
                    [[1000.0, 1000.0], [2000.0, 1000.0], [2000.0, 2000.0], [1000.0, 2000.0]]
                ]
            },
            "12": {
                "guid": "wall-curved-prof",
                "category": "wall",
                "type": "wt-200",
                "level": "lvl-1",
                "start": [0.0, 3000.0],
                "end": [6000.0, 3000.0],
                "arc": 90.0,
                "height": 3000.0,
                "params": { "bimmux_sync_key": "wall/curved_with_profile" },
                "profile": [[[0.0, 0.0], [6000.0, 0.0], [3000.0, 4500.0]]]
            },
            "13": {
                "guid": "wall-degen-prof",
                "category": "wall",
                "type": "wt-200",
                "level": "lvl-1",
                "start": [0.0, 6000.0],
                "end": [6000.0, 6000.0],
                "height": 3000.0,
                "params": { "bimmux_sync_key": "wall/degenerate_two_pts" },
                "profile": [[[0.0, 0.0], [6000.0, 0.0]]]
            },
            "14": {
                "guid": "wall-bad-seg",
                "category": "wall",
                "type": "wt-200",
                "level": "lvl-1",
                "start": [0.0, 9000.0],
                "end": [6000.0, 9000.0],
                "height": 3000.0,
                "params": { "bimmux_sync_key": "wall/unsupported_segment" },
                "profile": [[{"type": "arc", "start": [0.0, 0.0], "end": [6000.0, 0.0]}]]
            },
            "15": {
                "guid": "wall-bad-coord",
                "category": "wall",
                "type": "wt-200",
                "level": "lvl-1",
                "start": [0.0, 12000.0],
                "end": [6000.0, 12000.0],
                "height": 3000.0,
                "params": { "bimmux_sync_key": "wall/non_finite_coord" },
                "profile": [[[0.0, 0.0], [6000.0, null], [3000.0, 4000.0]]]
            }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();

    // ARC-247: wall/multi_loop_hole now succeeds and emits both profile and profile_openings
    let multi_wall = ir["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["sync_key"] == "wall/multi_loop_hole")
        .unwrap();
    assert_eq!(multi_wall["profile"].as_array().unwrap().len(), 4);
    assert_eq!(multi_wall["profile_openings"].as_array().unwrap().len(), 1);
    assert_eq!(
        multi_wall["profile_openings"][0].as_array().unwrap().len(),
        4
    );

    // None of the genuinely unsupported walls should carry an invalid IR profile
    for el in ir["elements"].as_array().unwrap() {
        if el["kind"] == "wall" && el["sync_key"] != "wall/multi_loop_hole" {
            assert!(
                el.get("profile").is_none(),
                "unsupported wall {} should not emit profile",
                el["sync_key"]
            );
        }
    }

    let warns: Vec<&Value> = ir["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["level"] == "warn" && d["code"] == "BIMCRAFT_WALL_PROFILE_UNSUPPORTED")
        .collect();
    assert_eq!(warns.len(), 4, "expected 4 profile warnings: {warns:#?}");

    for expected_sk in [
        "wall/curved_with_profile",
        "wall/degenerate_two_pts",
        "wall/unsupported_segment",
        "wall/non_finite_coord",
    ] {
        let w = warns
            .iter()
            .find(|d| d["metrics"]["sync_key"] == expected_sk)
            .unwrap_or_else(|| panic!("missing warning for {expected_sk}: {warns:#?}"));
        let msg = w["message"].as_str().unwrap();
        assert!(
            msg.contains(expected_sk),
            "warning message must include sync_key '{expected_sk}': {msg}"
        );
    }
}

#[test]
fn arc226_bimcraft_wall_profile_roundtrip_writeback_and_base_preserve() {
    let lvl_guid = "11111111-1111-4111-8111-111111111111";
    let w1_guid = "22222221-1111-4222-8222-222222222221";
    let w2_guid = "22222222-2222-4222-8222-222222222222";
    let w3_guid = "22222223-3333-4222-8222-222222222223";
    let wt_guid = "33333333-3333-4333-8333-333333333331";

    let (sa, ca) = (std::f64::consts::FRAC_PI_4).sin_cos();
    let rot_end = [1000.0 + 6000.0 * ca, 2000.0 + 6000.0 * sa];
    let gable_pent = json!([[0.0, 0.0], [6000.0, 0.0], [6000.0, 3000.0], [3000.0, 5000.0], [0.0, 3000.0]]);
    let hole_loops = json!([
        [[0.0, 0.0], [8000.0, 0.0], [8000.0, 4000.0], [0.0, 4000.0]],
        [[1500.0, 1000.0], [3000.0, 1000.0], [3000.0, 2500.0], [1500.0, 2500.0]]
    ]);

    let base_project = json!({
        "format": 22,
        "name": "Wall Profile Roundtrip",
        "uid": 22604,
        "next_id": 100100,
        "units": "mm",
        "coordinates": { "base": [500.0, 1000.0, 100.0] },
        "materials": {},
        "families": {},
        "parameters": {},
        "types": { "wall": { "W200": { "thickness": 200.0 } } },
        "library": { "100000": { "kind": "type:wall", "name": "W200", "guid": wt_guid } },
        "elements": {
            "100001": { "guid": lvl_guid, "category": "level", "name": "Level 1", "elevation": 1000.0 },
            "100002": {
                "guid": w1_guid,
                "category": "wall",
                "type": wt_guid,
                "level": lvl_guid,
                "start": [0.0, 0.0],
                "end": [6000.0, 0.0],
                "height": 3000.0,
                "profile": [gable_pent.clone()]
            },
            "100003": {
                "guid": w2_guid,
                "category": "wall",
                "type": wt_guid,
                "level": lvl_guid,
                "start": [1000.0, 2000.0],
                "end": rot_end,
                "height": 3000.0,
                "base_offset": 200.0,
                "location": "exterior-finish",
                "profile": [gable_pent.clone()]
            },
            "100004": {
                "guid": w3_guid,
                "category": "wall",
                "type": wt_guid,
                "level": lvl_guid,
                "start": [0.0, 8000.0],
                "end": [8000.0, 8000.0],
                "height": 4000.0,
                "profile": hole_loops.clone()
            }
        }
    });

    // 1. Read with --origin project_base
    let mut ir = convert_bimc_project(&base_project, None, None, "project_base", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();

    // 2. Write back with --base (preserves multi-loop base profile on w3 and writes w1 & w2 profiles)
    let res = convert_ir_to_bimc_project_with_diagnostics(&ir, Some(base_project.clone()), None).unwrap();
    assert!(
        !res.diagnostics
            .iter()
            .any(|d| d["code"] == "BIMCRAFT_WALL_PROFILE_UNSUPPORTED"),
        "unexpected writeback profile warnings: {:#?}",
        res.diagnostics
    );

    let elems = res.project["elements"].as_object().unwrap();
    for guid in [w1_guid, w2_guid] {
        let w = elems.values().find(|e| e["guid"] == guid).unwrap();
        let loops = w["profile"].as_array().unwrap();
        assert_eq!(loops.len(), 1);
        let pts = loops[0].as_array().unwrap();
        let exp = gable_pent.as_array().unwrap();
        assert_eq!(pts.len(), exp.len());
        for i in 0..exp.len() {
            assert!((pts[i][0].as_f64().unwrap() - exp[i][0].as_f64().unwrap()).abs() < 1e-5);
            assert!((pts[i][1].as_f64().unwrap() - exp[i][1].as_f64().unwrap()).abs() < 1e-5);
        }
    }
    let w3 = elems.values().find(|e| e["guid"] == w3_guid).unwrap();
    assert_eq!(w3["profile"], hole_loops, "multi-loop --base profile must be preserved");

    // 3. Also test a profile-only IR wall (no curve) and verify with bimcraft-cli.exe info if installed
    let mut ir_fresh = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "test:arc226-fresh" },
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            {
                "sync_key": "wall/profile_only",
                "kind": "wall",
                "level": "Level 1",
                "type_name": "W200",
                "profile": [
                    { "type": "line", "start": [0.0, 0.0, 0.0], "end": [6000.0, 0.0, 0.0] },
                    { "type": "line", "start": [6000.0, 0.0, 0.0], "end": [3000.0, 0.0, 4200.0] },
                    { "type": "line", "start": [3000.0, 0.0, 4200.0], "end": [0.0, 0.0, 0.0] }
                ]
            }
        ]
    });
    validate_and_enrich_ir(&mut ir_fresh).unwrap();
    let res_fresh = convert_ir_to_bimc_project_with_diagnostics(&ir_fresh, None, None).unwrap();
    let w_only = res_fresh.project["elements"]
        .as_object()
        .unwrap()
        .values()
        .find(|e| e["category"] == "wall")
        .unwrap();
    assert_eq!(w_only["profile"].as_array().unwrap().len(), 1);
    assert_eq!(w_only["profile"][0].as_array().unwrap().len(), 3);

    // 4. Unsupported IR wall.profile (arc segment) emits warning on write and still yields valid .bimc
    let ir_bad_prof = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "test:arc226-bad-write" },
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            {
                "sync_key": "wall/arc_profile",
                "kind": "wall",
                "level": "Level 1",
                "type_name": "W200",
                "height": 3000.0,
                "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [4000.0, 0.0, 0.0] },
                "profile": [
                    { "type": "line", "start": [0.0, 0.0, 0.0], "end": [4000.0, 0.0, 0.0] },
                    { "type": "arc", "start": [4000.0, 0.0, 0.0], "mid": [2000.0, 0.0, 3000.0], "end": [0.0, 0.0, 0.0] }
                ]
            }
        ]
    });
    let res_bad = convert_ir_to_bimc_project_with_diagnostics(&ir_bad_prof, None, None).unwrap();
    let bad_warns: Vec<&Value> = res_bad
        .diagnostics
        .iter()
        .filter(|d| d["level"] == "warn" && d["code"] == "BIMCRAFT_WALL_PROFILE_UNSUPPORTED")
        .collect();
    assert_eq!(bad_warns.len(), 1);
    assert!(bad_warns[0]["message"].as_str().unwrap().contains("wall/arc_profile"));

    // 5. Verify written .bimc files pass `bimcraft-cli info` (rc = 0) when BIMCRAFT_CLI or PATH provides it
    let cli = std::env::var_os("BIMCRAFT_CLI")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_file())
        .or_else(|| {
            std::env::var_os("PATH").and_then(|paths| {
                let names: &[&str] = if cfg!(windows) {
                    &["bimcraft-cli.exe", "bimcraft-cli"]
                } else {
                    &["bimcraft-cli"]
                };
                std::env::split_paths(&paths).find_map(|dir| {
                    names.iter().map(|n| dir.join(n)).find(|cand| cand.is_file())
                })
            })
        });
    if let Some(cli_path) = cli {
        let tmp_dir = std::env::temp_dir().join(format!("bimmux_arc226_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp_dir);
        for (fname, proj) in [
            ("roundtrip.bimc", &res.project),
            ("profile_only.bimc", &res_fresh.project),
        ] {
            let p = tmp_dir.join(fname);
            std::fs::write(&p, serde_json::to_vec_pretty(proj).unwrap()).unwrap();
            let out = std::process::Command::new(&cli_path)
                .arg("info")
                .arg(&p)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "bimcraft-cli info failed for {fname} (rc={:?}):\nstdout: {}\nstderr: {}",
                out.status.code(),
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr),
            );
        }
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}

#[test]
fn arc226_base_writeback_drops_stale_profile_on_resize_and_blocks_profile_on_inherited_slant() {
    let lvl_guid = "11111111-1111-4111-8111-111111111111";
    let w_resize_guid = "22222231-1111-4222-8222-222222222231";
    let w_slanted_guid = "22222232-2222-4222-8222-222222222232";
    let wt_guid = "33333333-3333-4333-8333-333333333331";

    let base_project = json!({
        "format": 22,
        "name": "Wall Profile Base Edge Cases",
        "uid": 22605,
        "next_id": 100100,
        "units": "mm",
        "materials": {},
        "families": {},
        "parameters": {},
        "types": { "wall": { "W200": { "thickness": 200.0 } } },
        "library": { "100000": { "kind": "type:wall", "name": "W200", "guid": wt_guid } },
        "elements": {
            "100001": { "guid": lvl_guid, "category": "level", "name": "Level 1", "elevation": 0.0 },
            "100002": {
                "guid": w_resize_guid,
                "category": "wall",
                "type": wt_guid,
                "level": lvl_guid,
                "start": [0.0, 0.0],
                "end": [6000.0, 0.0],
                "height": 3000.0,
                "profile": [[[0.0, 0.0], [6000.0, 0.0], [6000.0, 3000.0], [3000.0, 5000.0], [0.0, 3000.0]]]
            },
            "100003": {
                "guid": w_slanted_guid,
                "category": "wall",
                "type": wt_guid,
                "level": lvl_guid,
                "start": [0.0, 4000.0],
                "end": [6000.0, 4000.0],
                "height": 3000.0,
                "slant": 10.0
            }
        }
    });

    // Read base project into IR, then mutate:
    // 1. Resize w_resize_guid's curve to 8000 mm while leaving its old [0, 6000] el.profile intact.
    // 2. Strip bimcraft_slant from w_slanted_guid in IR while giving it a valid single-loop profile.
    let mut ir = convert_bimc_project(&base_project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();

    let mut resize_sk = String::new();
    let mut slanted_sk = String::new();
    for el in ir["elements"].as_array_mut().unwrap() {
        let g = el
            .get("extensions")
            .and_then(|x| x.get("bimcraft_guid"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if g == w_resize_guid {
            resize_sk = el["sync_key"].as_str().unwrap().to_string();
            el["curve"]["end"] = json!([8000.0, 0.0, 0.0]);
        } else if g == w_slanted_guid {
            slanted_sk = el["sync_key"].as_str().unwrap().to_string();
            if let Some(ext) = el.get_mut("extensions").and_then(Value::as_object_mut) {
                ext.remove("bimcraft_slant");
            }
            el["profile"] = json!([
                { "type": "line", "start": [0.0, 4000.0, 0.0], "end": [6000.0, 4000.0, 0.0] },
                { "type": "line", "start": [6000.0, 4000.0, 0.0], "end": [3000.0, 4000.0, 4500.0] },
                { "type": "line", "start": [3000.0, 4000.0, 4500.0], "end": [0.0, 4000.0, 0.0] }
            ]);
        }
    }
    validate_and_enrich_ir(&mut ir).unwrap();

    let res =
        convert_ir_to_bimc_project_with_diagnostics(&ir, Some(base_project), None).unwrap();
    let elems = res.project["elements"].as_object().unwrap();

    // Finding 1: stale [0, 6000] --base profile MUST be removed from the resized 8000 mm wall
    let w_resized = elems.values().find(|e| e["guid"] == w_resize_guid).unwrap();
    assert!(
        w_resized.get("profile").is_none(),
        "stale --base profile must be removed when wall is resized while el.profile fails conversion: {w_resized:#?}"
    );
    assert_eq!(w_resized["end"], json!([8000.0, 0.0]));

    // Finding 2: wall with inherited --base slant MUST NOT receive a profile
    let w_slanted = elems.values().find(|e| e["guid"] == w_slanted_guid).unwrap();
    assert!(
        (w_slanted["slant"].as_f64().unwrap() - 10.0).abs() < 1e-6,
        "inherited --base slant should remain on wall"
    );
    assert!(
        w_slanted.get("profile").is_none(),
        "wall with inherited --base slant must not get a profile: {w_slanted:#?}"
    );

    // Both walls must emit structured warnings naming their sync_key
    let warns: Vec<&Value> = res
        .diagnostics
        .iter()
        .filter(|d| d["level"] == "warn" && d["code"] == "BIMCRAFT_WALL_PROFILE_UNSUPPORTED")
        .collect();
    assert_eq!(warns.len(), 2, "expected 2 profile warnings: {warns:#?}");
    assert!(warns.iter().any(|d| d["metrics"]["sync_key"] == resize_sk));
    assert!(warns.iter().any(|d| d["metrics"]["sync_key"] == slanted_sk));

    // Verify BIMCraft Model::check accepts the written project cleanly when BIMCRAFT_CLI / PATH provides it
    let cli = std::env::var_os("BIMCRAFT_CLI")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_file())
        .or_else(|| {
            std::env::var_os("PATH").and_then(|paths| {
                let names: &[&str] = if cfg!(windows) {
                    &["bimcraft-cli.exe", "bimcraft-cli"]
                } else {
                    &["bimcraft-cli"]
                };
                std::env::split_paths(&paths).find_map(|dir| {
                    names.iter().map(|n| dir.join(n)).find(|cand| cand.is_file())
                })
            })
        });
    if let Some(cli_path) = cli {
        let tmp_dir =
            std::env::temp_dir().join(format!("bimmux_arc226_edge_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp_dir);
        let p = tmp_dir.join("base_edge_cases.bimc");
        std::fs::write(&p, serde_json::to_vec_pretty(&res.project).unwrap()).unwrap();
        let out = std::process::Command::new(&cli_path)
            .arg("info")
            .arg(&p)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "bimcraft-cli info failed (rc={:?}):\nstdout: {}\nstderr: {}",
            out.status.code(),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}
