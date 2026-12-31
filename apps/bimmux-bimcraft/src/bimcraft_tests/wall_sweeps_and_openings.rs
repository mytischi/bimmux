use super::*;

#[test]
fn arc246_wall_sweep_and_reveal_read_and_roundtrip() {
    let project = json!({
        "uid": 24601,
        "materials": {
            "Stone_Cornice": { "color": [210, 200, 185] },
            "Plaster_White": { "color": [240, 240, 238] }
        },
        "types": {
            "wall": { "Wall_Facade_200": { "thickness": 200.0 } },
            "wall_sweep": {
                "Sweep_Cornice": {
                    "profile": {
                        "curves": [
                            { "type": "line", "start": [0.0, 0.0], "end": [150.0, 0.0] },
                            { "type": "arc", "start": [150.0, 0.0], "mid": [180.0, 100.0], "end": [150.0, 200.0] },
                            { "type": "line", "start": [150.0, 200.0], "end": [0.0, 200.0] },
                            { "type": "line", "start": [0.0, 200.0], "end": [0.0, 0.0] }
                        ]
                    },
                    "material": "mat-stone"
                }
            }
        },
        "library": {
            "1": { "kind": "type:wall", "name": "Wall_Facade_200", "guid": "wt-facade" },
            "2": { "kind": "material", "name": "Stone_Cornice", "guid": "mat-stone" },
            "3": { "kind": "type:wall_sweep", "name": "Sweep_Cornice", "guid": "swt-cornice" }
        },
        "elements": {
            "10": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "11": {
                "guid": "wall-facade-1",
                "category": "wall",
                "type": "wt-facade",
                "level": "lvl-1",
                "start": [0.0, 0.0],
                "end": [6000.0, 0.0],
                "height": 3000.0,
                "params": { "bimmux_sync_key": "wall/facade_01" }
            },
            "12": {
                "guid": "sweep-cornice-1",
                "category": "wall_sweep",
                "host": "wall-facade-1",
                "type": "swt-cornice",
                "orientation": "horizontal",
                "side": "exterior",
                "elevation": 2700.0,
                "offset": 0.0
            },
            "13": {
                "guid": "reveal-groove-1",
                "category": "wall_reveal",
                "host": "wall-facade-1",
                "orientation": "horizontal",
                "side": "exterior",
                "elevation": 1200.0,
                "width": 40.0,
                "height": 60.0
            },
            "14": {
                "guid": "sweep-pilaster-1",
                "category": "wall_sweep",
                "host": "wall-facade-1",
                "orientation": "vertical",
                "side": "interior",
                "distance": 3000.0,
                "profile": [[0.0, -75.0], [80.0, -75.0], [80.0, 75.0], [0.0, 75.0]],
                "material": "Plaster_White"
            }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();

    // Zero unsupported warnings
    let warns: Vec<&Value> = ir
        .get("diagnostics")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|d| d["level"] == "warn")
        .collect();
    assert!(warns.is_empty(), "unexpected warnings: {warns:#?}");

    let wall = ir["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["sync_key"] == "wall/facade_01")
        .unwrap();
    let sweeps = wall["sweeps"].as_array().unwrap();
    assert_eq!(sweeps.len(), 3, "expected 3 sweeps/reveals on host wall");

    // 1. Horizontal cornice sweep with arc profile + material resolved
    assert_eq!(sweeps[0]["kind"], "sweep");
    assert_eq!(sweeps[0]["orientation"], "horizontal");
    assert_eq!(sweeps[0]["side"], "exterior");
    assert_eq!(sweeps[0]["elevation_mm"], 2700.0);
    assert_eq!(sweeps[0]["material"], "Stone_Cornice");
    assert_eq!(sweeps[0]["profile_curves"].as_array().unwrap().len(), 4);
    assert_eq!(sweeps[0]["profile_curves"][1]["type"], "arc");

    // 2. Horizontal reveal groove
    assert_eq!(sweeps[1]["kind"], "reveal");
    assert_eq!(sweeps[1]["elevation_mm"], 1200.0);
    assert_eq!(sweeps[1]["width_mm"], 40.0);
    assert_eq!(sweeps[1]["height_mm"], 60.0);

    // 3. Vertical interior pilaster sweep
    assert_eq!(sweeps[2]["kind"], "sweep");
    assert_eq!(sweeps[2]["orientation"], "vertical");
    assert_eq!(sweeps[2]["side"], "interior");
    assert_eq!(sweeps[2]["distance_mm"], 3000.0);
    assert_eq!(sweeps[2]["material"], "Plaster_White");

    // Round-trip write -> read preserves all 3 sweeps/reveals
    let write_res = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    let mut ir2 =
        convert_bimc_project(&write_res.project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir2).unwrap();
    let wall2 = ir2["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["sync_key"] == "wall/facade_01")
        .unwrap();
    let sweeps2 = wall2["sweeps"].as_array().unwrap();
    assert_eq!(sweeps2.len(), 3);
    assert_eq!(sweeps2[0]["kind"], "sweep");
    assert_eq!(sweeps2[1]["kind"], "reveal");
    assert_eq!(sweeps2[2]["orientation"], "vertical");
}

#[test]
fn arc246_unsupported_wall_sweeps_warn_and_stamp_lossy() {
    let project = json!({
        "uid": 24602,
        "types": { "wall": { "Wall_Facade_200": { "thickness": 200.0 } } },
        "library": { "1": { "kind": "type:wall", "name": "Wall_Facade_200", "guid": "wt-facade" } },
        "elements": {
            "10": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "11": {
                "guid": "wall-1",
                "category": "wall",
                "type": "wt-facade",
                "level": "lvl-1",
                "start": [0.0, 0.0],
                "end": [6000.0, 0.0],
                "height": 3000.0,
                "params": { "bimmux_sync_key": "wall/W1" }
            },
            "12": {
                "guid": "sweep-exotic-spline",
                "category": "wall_sweep",
                "host": "wall-1",
                "elevation": 2000.0,
                "profile": {
                    "curves": [
                        { "type": "spline", "control_points": [[0.0, 0.0], [50.0, 100.0], [0.0, 200.0]] }
                    ]
                }
            },
            "13": {
                "guid": "sweep-orphan-host",
                "category": "wall_sweep",
                "host": "missing-wall-guid",
                "elevation": 1500.0,
                "width": 100.0,
                "height": 150.0
            }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();

    let diags = ir["diagnostics"].as_array().unwrap();
    let sweep_warns: Vec<&Value> = diags
        .iter()
        .filter(|d| d["level"] == "warn" && d["code"] == "BIMCRAFT_WALL_SWEEP_UNSUPPORTED")
        .collect();
    assert_eq!(sweep_warns.len(), 2, "expected 2 sweep warnings: {sweep_warns:#?}");
    assert!(sweep_warns
        .iter()
        .any(|d| d["metrics"]["bimcraft_id"] == "12"));
    assert!(sweep_warns
        .iter()
        .any(|d| d["metrics"]["bimcraft_id"] == "13"));

    // Host wall of exotic sweep must be stamped `lossy`
    let wall = ir["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["sync_key"] == "wall/W1")
        .unwrap();
    let lossy_reasons = wall["lossy"]["reasons"].as_array().unwrap();
    assert!(
        lossy_reasons
            .iter()
            .any(|r| r == "BIMCRAFT_WALL_SWEEP_UNSUPPORTED"),
        "wall must be stamped lossy for dropped sweep: {wall:#?}"
    );
}

#[test]
fn arc247_profile_openings_rect_and_arched_read_and_write_roundtrip() {
    let project = json!({
        "uid": 24701,
        "types": { "wall": { "Wall_Facade_200": { "thickness": 200.0 } } },
        "library": { "1": { "kind": "type:wall", "name": "Wall_Facade_200", "guid": "wt-facade" } },
        "elements": {
            "10": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "11": {
                "guid": "wall-punched-1",
                "category": "wall",
                "type": "wt-facade",
                "level": "lvl-1",
                "start": [0.0, 0.0],
                "end": [6000.0, 0.0],
                "height": 3000.0,
                "params": { "bimmux_sync_key": "wall/facade_punched" },
                "profile": [
                    [[0.0, 0.0], [6000.0, 0.0], [6000.0, 3000.0], [0.0, 3000.0]],
                    [[800.0, 800.0], [2000.0, 800.0], [2000.0, 2200.0], [800.0, 2200.0]],
                    [
                        { "type": "line", "start": [3400.0, 800.0], "end": [4600.0, 800.0] },
                        { "type": "line", "start": [4600.0, 800.0], "end": [4600.0, 1800.0] },
                        { "type": "arc", "start": [4600.0, 1800.0], "mid": [4000.0, 2400.0], "end": [3400.0, 1800.0] },
                        { "type": "line", "start": [3400.0, 1800.0], "end": [3400.0, 800.0] }
                    ]
                ]
            }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();

    let warns: Vec<&Value> = ir
        .get("diagnostics")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|d| d["level"] == "warn")
        .collect();
    assert!(warns.is_empty(), "unexpected warnings: {warns:#?}");

    let wall = ir["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["sync_key"] == "wall/facade_punched")
        .unwrap();
    assert_eq!(wall["profile"].as_array().unwrap().len(), 4);
    let openings = wall["profile_openings"].as_array().unwrap();
    assert_eq!(openings.len(), 2, "expected 2 inner opening loops");
    assert_eq!(openings[0].as_array().unwrap().len(), 4);
    assert_eq!(openings[1].as_array().unwrap().len(), 4);
    assert_eq!(openings[1][2]["type"], "arc", "arched top must stay an arc");
    assert_eq!(openings[1][2]["mid"], json!([4000.0, 0.0, 2400.0]));

    // Write back to BIMCraft -> both openings projected into Wall.profile[1..]
    let write_res = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    let w_out = write_res.project["elements"]
        .as_object()
        .unwrap()
        .values()
        .find(|e| e["category"] == "wall")
        .unwrap();
    let loops = w_out["profile"].as_array().unwrap();
    assert_eq!(loops.len(), 3, "outer + 2 opening loops written to BIMCraft");
    assert_eq!(loops[1].as_array().unwrap().len(), 4);
    assert!(
        loops[2].as_array().unwrap().len() >= 10,
        "arched opening tessellated cleanly to polyline vertices"
    );
}
