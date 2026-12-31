use super::*;

#[test]
fn audit_standard_and_bim_ready_detect_defects_and_pass_clean_box() {
    let mut clean = json!({
        "schema_version": "0.1",
        "units": "mm",
        "elements": [
            { "sync_key": "level/L01", "kind": "level", "name": "L01", "elevation": 0 },
            { "sync_key": "level/L02", "kind": "level", "name": "L02", "elevation": 3600 },
            {
                "sync_key": "wall/south", "kind": "wall", "level": "L01", "top_level": "L02",
                "type_name": "Generic - 200mm",
                "curve": { "type": "line", "start": [0, 0, 0], "end": [12000, 0, 0] }
            },
            {
                "sync_key": "arch/L1/furn/outdoor_bench_01", "kind": "family_instance",
                "family_name": "Outdoor_Bench", "type_name": "Wood_1800", "level": "L01",
                "location": [2000, -1500, 0]
            }
        ]
    });
    let rep = audit_scene(&mut clean, None, "bim-ready").unwrap();
    assert_eq!(rep["ok"], true);
    assert_eq!(rep["summary"]["fail"], 0);
    assert_eq!(rep["summary"]["warn"], 0);

    // Bowtie self-intersecting opening + large coordinate + broken host
    let mut bad = json!({
        "schema_version": "0.1",
        "units": "mm",
        "elements": [
            { "sync_key": "level/L01", "kind": "level", "name": "L01", "elevation": 0 },
            {
                "sync_key": "550e8400-e29b-41d4-a716-446655440000",
                "kind": "family_instance", "family_name": "Door", "type_name": "900",
                "level": "L99", "host_sync_key": "wall/missing",
                "location": [600000, 0, 0]
            }
        ]
    });
    let rep_bad = audit_scene(&mut bad, None, "bim-ready").unwrap();
    assert_eq!(rep_bad["ok"], false);
    let codes: Vec<&str> = rep_bad["defects"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|d| d["code"].as_str())
        .collect();
    assert!(codes.contains(&"LARGE_COORDINATES"));
    assert!(codes.contains(&"NON_DETERMINISTIC_KEY"));
    assert!(codes.contains(&"MISSING_LEVEL_DECLARATION"));
    assert!(codes.contains(&"UNHOSTED_INSERT"));
}

#[test]
fn arc111_column_top_offset_applies_to_audit_column_top_and_bbox() {
    // Column from Level 1 (0) to Level 2 (4000) with top_offset=-600 -> top is 3400mm.
    // Beam spanning between two such columns at Z=3400mm must be supported (no FLOATING_ELEMENT).
    let mut ir = json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            { "sync_key": "lvl/2", "kind": "level", "name": "Level 2", "elevation": 4000.0 },
            {
                "sync_key": "col/a",
                "kind": "column",
                "level": "Level 1",
                "top_level": "Level 2",
                "top_offset": -600.0,
                "base_point": [0.0, 0.0, 0.0]
            },
            {
                "sync_key": "col/b",
                "kind": "column",
                "level": "Level 1",
                "top_level": "Level 2",
                "top_offset": -600.0,
                "base_point": [5000.0, 0.0, 0.0]
            },
            {
                "sync_key": "beam/1",
                "kind": "beam",
                "level": "Level 2",
                "curve": { "type": "line", "start": [0.0, 0.0, 3400.0], "end": [5000.0, 0.0, 3400.0] }
            }
        ]
    });

    let rep = audit_scene(&mut ir, None, "standard").unwrap();
    let floating: Vec<&Value> = rep["defects"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["code"] == "FLOATING_ELEMENT")
        .collect();
    assert!(
        floating.is_empty(),
        "expected beam at Z=3400 to be supported by columns with top_offset=-600, got {:?}",
        floating
    );

    // Also check element_bbox_m reflects column top_offset (-600mm -> Z_max = 3.4m)
    let levels_z = levels_map_m(ir["elements"].as_array().unwrap(), 0.001);
    let (_, mx) = element_bbox_m(&ir["elements"][2], &levels_z, 0.001, "mm").unwrap();
    assert!(
        (mx[2] - 3.4).abs() < 1e-4,
        "expected column bbox max_z=3.4m, got {}",
        mx[2]
    );
}

#[test]
fn arc112_z_gap_to_slab_measures_to_slab_underside() {
    let slab_boundary = json!([
        { "type": "line", "start": [0, 0, 3000], "end": [6000, 0, 3000] },
        { "type": "line", "start": [6000, 0, 3000], "end": [6000, 6000, 3000] },
        { "type": "line", "start": [6000, 6000, 3000], "end": [0, 6000, 3000] },
        { "type": "line", "start": [0, 6000, 3000], "end": [0, 0, 3000] }
    ]);

    // 1. False-positive check: wall top abuts underside of 200mm slab (via thickness_mm)
    //    AND a second wall abuts underside of 220mm slab (via system_types) -> ZERO Z_GAP_TO_SLAB, ZERO CLASH_3D.
    let mut clean = json!({
        "schema_version": "0.3",
        "units": "mm",
        "system_types": [
            {
                "kind": "floor",
                "name": "Slab_220",
                "layers": [{ "function": "structure", "material": "Concrete", "thickness_mm": 220.0 }]
            }
        ],
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 0.0 },
            { "sync_key": "lvl/2", "kind": "level", "name": "L2", "elevation": 3000.0 },
            {
                "sync_key": "floor/200",
                "kind": "floor",
                "level": "L2",
                "thickness_mm": 200.0,
                "boundary": slab_boundary
            },
            {
                "sync_key": "wall/flush_underside",
                "kind": "wall",
                "level": "L1",
                "top_level": "L2",
                "top_offset": -200.0,
                "curve": { "type": "line", "start": [1000, 1000, 0], "end": [4000, 1000, 0] }
            },
            {
                "sync_key": "wall/flush_top",
                "kind": "wall",
                "level": "L1",
                "top_level": "L2",
                "top_offset": 0.0,
                "curve": { "type": "line", "start": [1000, 3000, 0], "end": [4000, 3000, 0] }
            },
            {
                "sync_key": "floor/220",
                "kind": "floor",
                "level": "L2",
                "type_name": "Slab_220",
                "boundary": [
                    { "type": "line", "start": [10000, 0, 3000], "end": [16000, 0, 3000] },
                    { "type": "line", "start": [16000, 0, 3000], "end": [16000, 6000, 3000] },
                    { "type": "line", "start": [16000, 6000, 3000], "end": [10000, 6000, 3000] },
                    { "type": "line", "start": [10000, 6000, 3000], "end": [10000, 0, 3000] }
                ]
            },
            {
                "sync_key": "wall/flush_sys_type",
                "kind": "wall",
                "level": "L1",
                "top_level": "L2",
                "top_offset": -220.0,
                "curve": { "type": "line", "start": [11000, 1000, 0], "end": [14000, 1000, 0] }
            }
        ]
    });
    let rep_clean = audit_scene(&mut clean, None, "standard").unwrap();
    let bad_clean: Vec<&Value> = rep_clean["defects"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["code"] == "Z_GAP_TO_SLAB" || d["code"] == "CLASH_3D")
        .collect();
    assert!(
        bad_clean.is_empty(),
        "walls abutting slab underside/top must not trigger Z_GAP_TO_SLAB or CLASH_3D: {:?}",
        bad_clean
    );

    // 2. True-positive check: wall stops 300mm below underside of 200mm slab (Z=2500 vs underside 2800)
    //    and another wall protrudes 300mm above slab top (Z=3300 vs top 3000).
    let mut real_gap = json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 0.0 },
            { "sync_key": "lvl/2", "kind": "level", "name": "L2", "elevation": 3000.0 },
            {
                "sync_key": "floor/200",
                "kind": "floor",
                "level": "L2",
                "thickness_mm": 200.0,
                "boundary": slab_boundary
            },
            {
                "sync_key": "wall/short",
                "kind": "wall",
                "level": "L1",
                "top_level": "L2",
                "top_offset": -500.0,
                "curve": { "type": "line", "start": [1000, 1000, 0], "end": [4000, 1000, 0] }
            },
            {
                "sync_key": "wall/protruding",
                "kind": "wall",
                "level": "L1",
                "top_level": "L2",
                "top_offset": 300.0,
                "curve": { "type": "line", "start": [1000, 3000, 0], "end": [4000, 3000, 0] }
            }
        ]
    });
    let rep_gap = audit_scene(&mut real_gap, None, "standard").unwrap();
    let defs_arr = rep_gap["defects"].as_array().unwrap();
    let z_gap = defs_arr
        .iter()
        .find(|d| d["code"] == "Z_GAP_TO_SLAB" && d["sync_key"] == "wall/short")
        .expect("expected real Z_GAP_TO_SLAB on wall/short");
    assert!(
        (z_gap["metrics"]["z_gap_mm"].as_f64().unwrap() - 300.0).abs() < 1.0,
        "expected gap to slab underside = 300mm, got {:?}",
        z_gap
    );
    let clash = defs_arr
        .iter()
        .find(|d| d["code"] == "CLASH_3D" && d["sync_key"] == "wall/protruding")
        .expect("expected real CLASH_3D on wall/protruding");
    assert!(
        (clash["metrics"]["protrusion_mm"].as_f64().unwrap() - 300.0).abs() < 1.0,
        "expected protrusion above slab top = 300mm, got {:?}",
        clash
    );
}

#[test]
fn arc112_duplicate_overlap_distinguishes_touching_layers_from_true_duplicates() {
    // 1. False-positive check: 140mm wall + 30mm finish layer with centerlines offset by 85mm
    //    (both via thickness_mm and via system_types) -> ZERO DUPLICATE_OVERLAP and ZERO WALL_CORNER_GAP.
    let mut touching = json!({
        "schema_version": "0.3",
        "units": "mm",
        "system_types": [
            {
                "kind": "wall",
                "name": "Core_140",
                "layers": [{ "function": "structure", "material": "Concrete", "thickness_mm": 140.0 }]
            },
            {
                "kind": "wall",
                "name": "Finish_30",
                "layers": [{ "function": "finish", "material": "Plaster", "thickness_mm": 30.0 }]
            }
        ],
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 0.0 },
            { "sync_key": "lvl/2", "kind": "level", "name": "L2", "elevation": 3000.0 },
            // Pair A: explicit thickness_mm
            {
                "sync_key": "wall/core_a",
                "kind": "wall",
                "level": "L1",
                "top_level": "L2",
                "thickness_mm": 140.0,
                "curve": { "type": "line", "start": [0, 0, 0], "end": [5000, 0, 0] }
            },
            {
                "sync_key": "wall/finish_a",
                "kind": "wall",
                "level": "L1",
                "top_level": "L2",
                "thickness_mm": 30.0,
                "curve": { "type": "line", "start": [0, 85, 0], "end": [5000, 85, 0] }
            },
            // Pair B: thickness from system_types (as BIMCraft IR v0.3 emits)
            {
                "sync_key": "wall/core_b",
                "kind": "wall",
                "level": "L1",
                "top_level": "L2",
                "type_name": "Core_140",
                "curve": { "type": "line", "start": [0, 4000, 0], "end": [5000, 4000, 0] }
            },
            {
                "sync_key": "wall/finish_b",
                "kind": "wall",
                "level": "L1",
                "top_level": "L2",
                "type_name": "Finish_30",
                "curve": { "type": "line", "start": [0, 4085, 0], "end": [5000, 4085, 0] }
            }
        ]
    });
    let rep_touch = audit_scene(&mut touching, None, "standard").unwrap();
    let bad_touch: Vec<&Value> = rep_touch["defects"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["code"] == "DUPLICATE_OVERLAP" || d["code"] == "WALL_CORNER_GAP")
        .collect();
    assert!(
        bad_touch.is_empty(),
        "touching parallel wall layers (140mm + 30mm at 85mm offset) must not trigger DUPLICATE_OVERLAP or WALL_CORNER_GAP: {:?}",
        bad_touch
    );

    // 2. True-positive check:
    //    - Two 200mm walls offset by 20mm (180mm interpenetration) -> DUPLICATE_OVERLAP
    //    - 140mm + 30mm walls offset by 60mm (25mm interpenetration) -> DUPLICATE_OVERLAP
    let mut real_dup = json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 0.0 },
            { "sync_key": "lvl/2", "kind": "level", "name": "L2", "elevation": 3000.0 },
            {
                "sync_key": "wall/dup_1",
                "kind": "wall",
                "level": "L1",
                "top_level": "L2",
                "thickness_mm": 200.0,
                "curve": { "type": "line", "start": [0, 0, 0], "end": [5000, 0, 0] }
            },
            {
                "sync_key": "wall/dup_2",
                "kind": "wall",
                "level": "L1",
                "top_level": "L2",
                "thickness_mm": 200.0,
                "curve": { "type": "line", "start": [0, 20, 0], "end": [5000, 20, 0] }
            },
            {
                "sync_key": "wall/pen_core",
                "kind": "wall",
                "level": "L1",
                "top_level": "L2",
                "thickness_mm": 140.0,
                "curve": { "type": "line", "start": [0, 5000, 0], "end": [5000, 5000, 0] }
            },
            {
                "sync_key": "wall/pen_finish",
                "kind": "wall",
                "level": "L1",
                "top_level": "L2",
                "thickness_mm": 30.0,
                "curve": { "type": "line", "start": [0, 5060, 0], "end": [5000, 5060, 0] }
            }
        ]
    });
    let rep_dup = audit_scene(&mut real_dup, None, "standard").unwrap();
    let dups: Vec<&str> = rep_dup["defects"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["code"] == "DUPLICATE_OVERLAP")
        .filter_map(|d| d["sync_key"].as_str())
        .collect();
    assert!(
        dups.contains(&"wall/dup_2"),
        "expected DUPLICATE_OVERLAP for wall/dup_2, got {:?}",
        dups
    );
    assert!(
        dups.contains(&"wall/pen_finish"),
        "expected DUPLICATE_OVERLAP for interpenetrating wall/pen_finish, got {:?}",
        dups
    );
}

#[test]
fn arc112_regression_overhead_slab_ignores_screed_ceiling_landing_parapet_and_exterior_cladding() {
    let rect_loop = |x0: f64, y0: f64, x1: f64, y1: f64, z: f64| {
        json!([
            { "type": "line", "start": [x0, y0, z], "end": [x1, y0, z] },
            { "type": "line", "start": [x1, y0, z], "end": [x1, y1, z] },
            { "type": "line", "start": [x1, y1, z], "end": [x0, y1, z] },
            { "type": "line", "start": [x0, y1, z], "end": [x0, y0, z] }
        ])
    };

    // Case 1: Floor screed ~510mm above wall base (wall -850..4700, screed top -340, overhead floor 4900 thick 200 -> underside 4700)
    // AND wall without overhead slab above screed -> ZERO CLASH_3D, ZERO Z_GAP_TO_SLAB.
    let mut screed_clean = json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": [
            { "sync_key": "lvl/0", "kind": "level", "name": "L0", "elevation": 0.0 },
            { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 4900.0 },
            {
                "sync_key": "floor/screed",
                "kind": "floor",
                "level": "L0",
                "offset": -340.0,
                "thickness_mm": 80.0,
                "boundary": rect_loop(0.0, 0.0, 12000.0, 6000.0, -340.0)
            },
            {
                "sync_key": "floor/upper",
                "kind": "floor",
                "level": "L1",
                "thickness_mm": 200.0,
                "boundary": rect_loop(0.0, 0.0, 6000.0, 6000.0, 4900.0)
            },
            {
                "sync_key": "wall/with_screed_and_slab",
                "kind": "wall",
                "level": "L0",
                "base_offset": -850.0,
                "top_level": "L1",
                "top_offset": -200.0,
                "curve": { "type": "line", "start": [1000.0, 2000.0, 0.0], "end": [4000.0, 2000.0, 0.0] }
            },
            {
                "sync_key": "wall/with_screed_only",
                "kind": "wall",
                "level": "L0",
                "base_offset": -850.0,
                "top_level": "L1",
                "top_offset": -200.0,
                "curve": { "type": "line", "start": [7000.0, 2000.0, 0.0], "end": [10000.0, 2000.0, 0.0] }
            }
        ]
    });
    let rep1 = audit_scene(&mut screed_clean, None, "standard").unwrap();
    let bad1: Vec<&Value> = rep1["defects"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["code"] == "CLASH_3D" || d["code"] == "Z_GAP_TO_SLAB")
        .collect();
    assert!(bad1.is_empty(), "screed 500mm above wall base must not cause CLASH_3D: {:?}", bad1);

    // Case 2: Suspended ceiling 300mm below floor slab underside -> wall running up to floor underside is normal.
    let mut ceiling_case = json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 0.0 },
            { "sync_key": "lvl/2", "kind": "level", "name": "L2", "elevation": 3200.0 },
            {
                "sync_key": "ceiling/susp",
                "kind": "ceiling",
                "level": "L1",
                "offset": 2700.0,
                "thickness_mm": 50.0,
                "boundary": rect_loop(0.0, 0.0, 6000.0, 6000.0, 2700.0)
            },
            {
                "sync_key": "floor/slab",
                "kind": "floor",
                "level": "L2",
                "thickness_mm": 200.0,
                "boundary": rect_loop(0.0, 0.0, 6000.0, 6000.0, 3200.0)
            },
            {
                "sync_key": "wall/to_slab_through_ceiling",
                "kind": "wall",
                "level": "L1",
                "top_level": "L2",
                "top_offset": -200.0,
                "curve": { "type": "line", "start": [1000.0, 2000.0, 0.0], "end": [4000.0, 2000.0, 0.0] }
            }
        ]
    });
    let rep2 = audit_scene(&mut ceiling_case, None, "standard").unwrap();
    let bad2: Vec<&Value> = rep2["defects"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["code"] == "CLASH_3D" || d["code"] == "Z_GAP_TO_SLAB")
        .collect();
    assert!(bad2.is_empty(), "wall extending above suspended ceiling must not cause CLASH_3D: {:?}", bad2);

    // Case 3: Intermediate stair landing at Z=1650 next to stairwell wall 0..3000 (1350mm above landing, open above shaft).
    let mut landing_case = json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 0.0 },
            { "sync_key": "lvl/2", "kind": "level", "name": "L2", "elevation": 3000.0 },
            {
                "sync_key": "floor/landing",
                "kind": "floor",
                "level": "L1",
                "offset": 1650.0,
                "thickness_mm": 200.0,
                "boundary": rect_loop(0.0, 0.0, 3000.0, 2000.0, 1650.0)
            },
            {
                "sync_key": "wall/stairwell",
                "kind": "wall",
                "level": "L1",
                "top_level": "L2",
                "thickness_mm": 200.0,
                "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [3000.0, 0.0, 0.0] }
            }
        ]
    });
    let rep3 = audit_scene(&mut landing_case, None, "standard").unwrap();
    let bad3: Vec<&Value> = rep3["defects"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["code"] == "CLASH_3D" || d["code"] == "Z_GAP_TO_SLAB")
        .collect();
    assert!(bad3.is_empty(), "stairwell wall passing intermediate landing must not cause CLASH_3D: {:?}", bad3);

    // Case 4: Parapet wall extending above roof and roof build-up (modeled as roof and as top-most floor).
    let mut parapet_case = json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 0.0 },
            { "sync_key": "lvl/roof", "kind": "level", "name": "Roof", "elevation": 3000.0 },
            {
                "sync_key": "roof/main",
                "kind": "roof",
                "level": "Roof",
                "thickness_mm": 250.0,
                "boundary": rect_loop(0.0, 0.0, 6000.0, 6000.0, 3000.0)
            },
            {
                "sync_key": "wall/parapet_on_roof",
                "kind": "wall",
                "level": "L1",
                "height": 3900.0,
                "thickness_mm": 250.0,
                "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [6000.0, 0.0, 0.0] }
            },
            {
                "sync_key": "floor/roof_pie",
                "kind": "floor",
                "level": "Roof",
                "offset": 350.0,
                "thickness_mm": 350.0,
                "boundary": rect_loop(10000.0, 0.0, 16000.0, 6000.0, 3350.0)
            },
            {
                "sync_key": "wall/parapet_on_roof_pie",
                "kind": "wall",
                "level": "L1",
                "height": 4000.0,
                "thickness_mm": 250.0,
                "curve": { "type": "line", "start": [10000.0, 0.0, 0.0], "end": [16000.0, 0.0, 0.0] }
            }
        ]
    });
    let rep4 = audit_scene(&mut parapet_case, None, "standard").unwrap();
    let bad4: Vec<&Value> = rep4["defects"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["code"] == "CLASH_3D" || d["code"] == "Z_GAP_TO_SLAB")
        .collect();
    assert!(bad4.is_empty(), "parapet above roof / roof build-up must not cause CLASH_3D: {:?}", bad4);

    // Case 5: Screed 500mm above wall base + REAL 300mm gap to overhead floor underside -> Z_GAP_TO_SLAB MUST fire!
    let mut screed_plus_real_gap = json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": [
            { "sync_key": "lvl/0", "kind": "level", "name": "L0", "elevation": 0.0 },
            { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 4900.0 },
            {
                "sync_key": "floor/screed",
                "kind": "floor",
                "level": "L0",
                "offset": -340.0,
                "thickness_mm": 80.0,
                "boundary": rect_loop(0.0, 0.0, 6000.0, 6000.0, -340.0)
            },
            {
                "sync_key": "floor/upper",
                "kind": "floor",
                "level": "L1",
                "thickness_mm": 200.0,
                "boundary": rect_loop(0.0, 0.0, 6000.0, 6000.0, 4900.0)
            },
            {
                "sync_key": "wall/short_above_screed",
                "kind": "wall",
                "level": "L0",
                "base_offset": -850.0,
                "top_level": "L1",
                "top_offset": -500.0,
                "curve": { "type": "line", "start": [1000.0, 2000.0, 0.0], "end": [4000.0, 2000.0, 0.0] }
            }
        ]
    });
    let rep5 = audit_scene(&mut screed_plus_real_gap, None, "standard").unwrap();
    let defs5 = rep5["defects"].as_array().unwrap();
    assert!(
        defs5.iter().all(|d| d["code"] != "CLASH_3D"),
        "screed must not trigger CLASH_3D when real gap exists: {:?}",
        defs5
    );
    let z_gap5 = defs5
        .iter()
        .find(|d| d["code"] == "Z_GAP_TO_SLAB" && d["sync_key"] == "wall/short_above_screed")
        .expect("expected real 300mm Z_GAP_TO_SLAB to floor/upper despite screed");
    assert!(
        (z_gap5["metrics"]["z_gap_mm"].as_f64().unwrap() - 300.0).abs() < 1.0,
        "expected 300mm gap, got {:?}",
        z_gap5
    );

    // Case 6 (Point 2): Exterior insulation/cladding outside slab perimeter along slab edge
    // must NOT trigger CLASH_3D or Z_GAP_TO_SLAB, while bearing wall on slab edge with 300mm gap STILL triggers Z_GAP_TO_SLAB.
    let mut facade_case = json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 0.0 },
            { "sync_key": "lvl/2", "kind": "level", "name": "L2", "elevation": 3000.0 },
            { "sync_key": "lvl/3", "kind": "level", "name": "L3", "elevation": 6000.0 },
            {
                "sync_key": "floor/l2",
                "kind": "floor",
                "level": "L2",
                "thickness_mm": 200.0,
                "boundary": rect_loop(0.0, 0.0, 6000.0, 6000.0, 3000.0)
            },
            {
                "sync_key": "floor/l3",
                "kind": "floor",
                "level": "L3",
                "thickness_mm": 200.0,
                "boundary": rect_loop(0.0, 0.0, 6000.0, 6000.0, 6000.0)
            },
            // Exterior insulation 100mm outside slab edge (centerline Y=-150, inner face Y=-100) passing L2 slab by 400mm
            {
                "sync_key": "wall/insulation_outside",
                "kind": "wall",
                "level": "L1",
                "height": 3400.0,
                "thickness_mm": 100.0,
                "curve": { "type": "line", "start": [0.0, -150.0, 0.0], "end": [6000.0, -150.0, 0.0] }
            },
            // Exterior cladding 30mm right against slab edge (centerline Y=-15, inner face Y=0) stopping at Z=2500
            {
                "sync_key": "wall/cladding_touching_edge",
                "kind": "wall",
                "level": "L1",
                "height": 2500.0,
                "thickness_mm": 30.0,
                "curve": { "type": "line", "start": [0.0, 6015.0, 0.0], "end": [6000.0, 6015.0, 0.0] }
            },
            // Bearing wall on slab perimeter (centerline X=0, thickness 200mm -> overlaps slab by 100mm) stopping 300mm short
            {
                "sync_key": "wall/bearing_edge_short",
                "kind": "wall",
                "level": "L1",
                "top_level": "L2",
                "top_offset": -500.0,
                "thickness_mm": 200.0,
                "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [0.0, 6000.0, 0.0] }
            }
        ]
    });
    let rep6 = audit_scene(&mut facade_case, None, "standard").unwrap();
    let defs6 = rep6["defects"].as_array().unwrap();
    let bad_facade: Vec<&Value> = defs6
        .iter()
        .filter(|d| {
            (d["sync_key"] == "wall/insulation_outside"
                || d["sync_key"] == "wall/cladding_touching_edge")
                && (d["code"] == "CLASH_3D" || d["code"] == "Z_GAP_TO_SLAB")
        })
        .collect();
    assert!(
        bad_facade.is_empty(),
        "exterior insulation/cladding outside slab edge must not trigger CLASH_3D or Z_GAP_TO_SLAB: {:?}",
        bad_facade
    );
    let bearing_gap = defs6
        .iter()
        .find(|d| d["code"] == "Z_GAP_TO_SLAB" && d["sync_key"] == "wall/bearing_edge_short")
        .expect("bearing wall on slab perimeter stopping 300mm short must still trigger Z_GAP_TO_SLAB");
    assert!((bearing_gap["metrics"]["z_gap_mm"].as_f64().unwrap() - 300.0).abs() < 1.0);

    // Case 7: True-positive check — interior wall piercing a roof by 300mm MUST still trigger CLASH_3D.
    let mut interior_pierce_roof = json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 0.0 },
            { "sync_key": "lvl/roof", "kind": "level", "name": "Roof", "elevation": 3000.0 },
            {
                "sync_key": "roof/main",
                "kind": "roof",
                "level": "Roof",
                "thickness_mm": 250.0,
                "boundary": rect_loop(0.0, 0.0, 6000.0, 6000.0, 3000.0)
            },
            {
                "sync_key": "wall/interior_pierce",
                "kind": "wall",
                "level": "L1",
                "height": 3550.0,
                "thickness_mm": 200.0,
                "curve": { "type": "line", "start": [1500.0, 3000.0, 0.0], "end": [4500.0, 3000.0, 0.0] }
            }
        ]
    });
    let rep7 = audit_scene(&mut interior_pierce_roof, None, "standard").unwrap();
    let clash7 = rep7["defects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["code"] == "CLASH_3D" && d["sync_key"] == "wall/interior_pierce")
        .expect("interior wall piercing roof top by 300mm must still trigger CLASH_3D");
    assert!((clash7["metrics"]["protrusion_mm"].as_f64().unwrap() - 300.0).abs() < 1.0);
}

#[test]
fn arc114_audit_uses_shared_thin_wall_and_slab_thickness_resolver() {
    let mut doc = json!({
        "schema_version": "0.3",
        "units": "mm",
        "system_types": [
            {
                "id": "wall_glass_20",
                "kind": "wall",
                "name": "Glass 20",
                "layers": [
                    { "function": "structure", "thickness_mm": 20.0 }
                ]
            }
        ],
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 0.0 },
            { "sync_key": "lvl/2", "kind": "level", "name": "L2", "elevation": 3000.0 },
            {
                "sync_key": "wall/glass_a",
                "kind": "wall",
                "level": "L1",
                "top_level": "L2",
                "type_name": "Glass 20",
                "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [4000.0, 0.0, 0.0] }
            },
            {
                "sync_key": "wall/glass_b",
                "kind": "wall",
                "level": "L1",
                "top_level": "L2",
                "type_name": "Glass 20",
                "curve": { "type": "line", "start": [0.0, 25.0, 0.0], "end": [4000.0, 25.0, 0.0] }
            }
        ]
    });
    let rep = audit_scene(&mut doc, None, "standard").unwrap();
    let dup_defects: Vec<&Value> = rep["defects"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["code"] == "DUPLICATE_OVERLAP")
        .collect();
    assert!(
        dup_defects.is_empty(),
        "two 20mm system_types walls spaced 25mm apart must not overlap in audit: {:?}",
        dup_defects
    );
}

#[test]
fn arc157_spatial_audit_detects_unenclosed_room_area_overlap_and_floating_room() {
    let rect_loop = |x0: f64, y0: f64, x1: f64, y1: f64, z: f64| -> Value {
        json!([
            { "type": "line", "start": [x0, y0, z], "end": [x1, y0, z] },
            { "type": "line", "start": [x1, y0, z], "end": [x1, y1, z] },
            { "type": "line", "start": [x1, y1, z], "end": [x0, y1, z] },
            { "type": "line", "start": [x0, y1, z], "end": [x0, y0, z] }
        ])
    };
    let mut doc = json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 0.0 },
            {
                "sync_key": "floor/l1",
                "kind": "floor",
                "level": "L1",
                "thickness_mm": 200.0,
                "boundary": rect_loop(0.0, 0.0, 10000.0, 10000.0, 0.0),
                "openings": [rect_loop(4000.0, 4000.0, 6000.0, 6000.0, 0.0)]
            },
            // Valid enclosed room on the floor
            {
                "sync_key": "room/ok",
                "kind": "room",
                "name": "Office",
                "level": "L1",
                "location": [2000.0, 2000.0, 0.0],
                "boundary": rect_loop(0.0, 0.0, 4000.0, 4000.0, 0.0)
            },
            // Unenclosed room (no boundary, zero area) -> ROOM_UNENCLOSED
            {
                "sync_key": "room/open",
                "kind": "room",
                "name": "Lobby",
                "level": "L1",
                "location": [2000.0, 8000.0, 0.0],
                "area_m2": 0.0
            },
            // Room placed inside floor shaft opening -> ROOM_NO_FLOOR_BELOW
            {
                "sync_key": "room/in_shaft",
                "kind": "room",
                "name": "Shaft Room",
                "level": "L1",
                "location": [5000.0, 5000.0, 0.0],
                "area_m2": 4.0
            },
            // Two overlapping areas in same scheme "Gross" -> AREA_SCHEME_OVERLAP (2m x 4m = 8 m2)
            {
                "sync_key": "area/gross_a",
                "kind": "area",
                "level": "L1",
                "area_scheme": "Gross",
                "boundary": rect_loop(0.0, 0.0, 6000.0, 4000.0, 0.0)
            },
            {
                "sync_key": "area/gross_b",
                "kind": "area",
                "level": "L1",
                "area_scheme": "Gross",
                "boundary": rect_loop(4000.0, 0.0, 10000.0, 4000.0, 0.0)
            },
            // Adjacent non-overlapping area touching gross_b along Y=4000 -> must NOT warn
            {
                "sync_key": "area/gross_adj",
                "kind": "area",
                "level": "L1",
                "area_scheme": "Gross",
                "boundary": rect_loop(4000.0, 4000.0, 10000.0, 10000.0, 0.0)
            },
            // Same footprint in a DIFFERENT scheme "Net" -> must NOT warn
            {
                "sync_key": "area/net_a",
                "kind": "area",
                "level": "L1",
                "area_scheme": "Net",
                "boundary": rect_loop(0.0, 0.0, 6000.0, 4000.0, 0.0)
            },
            // Zone with courtyard opening + inner zone strictly inside that opening -> must NOT warn
            {
                "sync_key": "area/ring_outer",
                "kind": "area",
                "level": "L1",
                "area_scheme": "Courtyard",
                "boundary": rect_loop(0.0, 0.0, 10000.0, 10000.0, 0.0),
                "openings": [rect_loop(3000.0, 3000.0, 7000.0, 7000.0, 0.0)]
            },
            {
                "sync_key": "area/ring_inner",
                "kind": "area",
                "level": "L1",
                "area_scheme": "Courtyard",
                "boundary": rect_loop(3000.0, 3000.0, 7000.0, 7000.0, 0.0)
            }
        ]
    });

    let rep = audit_scene(&mut doc, None, "standard").unwrap();
    let defs = rep["defects"].as_array().unwrap();

    let unenclosed: Vec<&Value> = defs
        .iter()
        .filter(|d| d["code"] == "ROOM_UNENCLOSED")
        .collect();
    assert_eq!(unenclosed.len(), 1, "expected 1 ROOM_UNENCLOSED: {:?}", defs);
    assert_eq!(unenclosed[0]["sync_key"], "room/open");

    let no_floor: Vec<&Value> = defs
        .iter()
        .filter(|d| d["code"] == "ROOM_NO_FLOOR_BELOW")
        .collect();
    assert_eq!(no_floor.len(), 1, "expected 1 ROOM_NO_FLOOR_BELOW: {:?}", defs);
    assert_eq!(no_floor[0]["sync_key"], "room/in_shaft");

    let overlaps: Vec<&Value> = defs
        .iter()
        .filter(|d| d["code"] == "AREA_SCHEME_OVERLAP")
        .collect();
    assert_eq!(overlaps.len(), 1, "expected 1 AREA_SCHEME_OVERLAP: {:?}", defs);
    assert_eq!(overlaps[0]["sync_key"], "area/gross_b");
    assert_eq!(overlaps[0]["metrics"]["other_sync_key"], "area/gross_a");
    let ov_m2 = overlaps[0]["metrics"]["overlap_area_m2"].as_f64().unwrap();
    assert!((ov_m2 - 8.0).abs() < 0.05, "expected 8.0 m2 overlap, got {}", ov_m2);
}

#[test]
fn arc192_audit_scene_groups_shifted_windows_and_respects_level_tolerance_mm() {
    let mut doc = json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 0.0 },
            { "sync_key": "lvl/2", "kind": "level", "name": "L2", "elevation": 3000.0 },
            { "sync_key": "lvl/3", "kind": "level", "name": "Roof", "elevation": 6000.0 },
            {
                "sync_key": "wall/l1", "kind": "wall", "level": "L1", "top_level": "L2",
                "thickness_mm": 200.0,
                "curve": { "type": "line", "start": [0, 0, 0], "end": [10000, 0, 0] }
            },
            {
                "sync_key": "wall/l2", "kind": "wall", "level": "L2", "top_level": "Roof",
                "thickness_mm": 200.0,
                "curve": { "type": "line", "start": [0, 0, 3000], "end": [10000, 0, 3000] }
            },
            {
                "sync_key": "win/1", "kind": "window", "level": "L1", "host_sync_key": "wall/l1",
                "location": [1000, 0, 12900], "width": 1000.0, "height": 1200.0
            },
            {
                "sync_key": "win/2", "kind": "window", "level": "L1", "host_sync_key": "wall/l1",
                "location": [2500, 0, 12900], "width": 1000.0, "height": 1200.0
            },
            {
                "sync_key": "win/3", "kind": "window", "level": "L1", "host_sync_key": "wall/l1",
                "location": [4000, 0, 12900], "width": 1000.0, "height": 1200.0
            },
            {
                "sync_key": "win/4", "kind": "window", "level": "L1", "host_sync_key": "wall/l1",
                "location": [5500, 0, 12900], "width": 1000.0, "height": 1200.0
            },
            {
                "sync_key": "win/5", "kind": "window", "level": "L1", "host_sync_key": "wall/l1",
                "location": [7000, 0, 12900], "width": 1000.0, "height": 1200.0
            }
        ]
    });

    let rep = audit_scene_with_config(
        &mut doc,
        None,
        "standard",
        &AuditConfig {
            level_tolerance_mm: 1000.0,
        },
    )
    .unwrap();
    assert_eq!(rep["ok"], false);
    let defs = rep["defects"].as_array().unwrap();

    let outside_lvl: Vec<&Value> = defs
        .iter()
        .filter(|d| d["code"] == "ELEMENT_OUTSIDE_LEVEL_BAND")
        .collect();
    assert_eq!(outside_lvl.len(), 1, "expected 1 collapsed level finding: {:?}", defs);
    assert_eq!(outside_lvl[0]["count"], 5);
    assert!((outside_lvl[0]["delta_z_mm"].as_f64().unwrap() - 9900.0).abs() < 1.0);

    let above_bldg: Vec<&Value> = defs
        .iter()
        .filter(|d| d["code"] == "ELEMENT_ABOVE_BUILDING")
        .collect();
    assert_eq!(above_bldg.len(), 1, "expected 1 collapsed above-building finding: {:?}", defs);
    assert_eq!(above_bldg[0]["count"], 5);
    assert!((above_bldg[0]["delta_z_mm"].as_f64().unwrap() - 6900.0).abs() < 1.0);

    let outside_host: Vec<&Value> = defs
        .iter()
        .filter(|d| d["code"] == "INSERT_OUTSIDE_HOST_WALL")
        .collect();
    assert_eq!(outside_host.len(), 1, "expected 1 collapsed host-wall finding: {:?}", defs);
    assert_eq!(outside_host[0]["count"], 5);
    assert!((outside_host[0]["delta_z_mm"].as_f64().unwrap() - 9900.0).abs() < 1.0);

    // Relaxing tolerance beyond shift removes level/building anomalies while keeping host-wall check.
    let mut doc_relaxed = doc.clone();
    let rep_relaxed = audit_scene_with_config(
        &mut doc_relaxed,
        None,
        "standard",
        &AuditConfig {
            level_tolerance_mm: 15000.0,
        },
    )
    .unwrap();
    let defs_relaxed = rep_relaxed["defects"].as_array().unwrap();
    assert!(defs_relaxed.iter().all(|d| d["code"] != "ELEMENT_OUTSIDE_LEVEL_BAND"));
    assert!(defs_relaxed.iter().all(|d| d["code"] != "ELEMENT_ABOVE_BUILDING"));
    assert!(defs_relaxed.iter().any(|d| d["code"] == "INSERT_OUTSIDE_HOST_WALL"));
}
