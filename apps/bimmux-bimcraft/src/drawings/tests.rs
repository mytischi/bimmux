//! Comprehensive unit tests for ARC-214b-1 (BIMCraft <-> IR v0.4 drawings adapter).

use super::*;
use crate::bimcraft::{
    convert_bimc_project, convert_bimc_project_with_drawings,
    convert_ir_to_bimc_project_with_diagnostics, convert_ir_to_bimc_project_with_options,
    BimcWriteOptions,
};
use crate::drawings::identity::{load_sidecar, save_sidecar_atomic, DrawingSidecar};
use crate::drawings::lines::{arc_mid_from_sweep, sweep_deg_from_arc_points};
use crate::drawings::notes::{remap_runs, NoteRun};
use crate::verify::{build_test_glb, verify_ir_against_glb_bytes, VerifyOptions};
use bimmux_geom::axis_box;
use bimmux_ir::ir::{load_ir, validate_and_enrich_ir};
use serde_json::json;
use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;

const LVL1_GUID: &str = "11111111-1111-4111-8111-111111111111";
const LVL1_HEX: &str = "11111111111141118111111111111111";
const WALL1_GUID: &str = "22222222-2222-4222-8222-222222222222";
const SEC1_GUID: &str = "33333333-3333-4333-8333-333333333333";
const SEC1_HEX: &str = "33333333333343338333333333333333";
const PV2_GUID: &str = "44444444-4444-4444-8444-444444444444";
const NOTE1_GUID: &str = "55555555-5555-4555-8555-555555555555";
const NOTE_SEC_GUID: &str = "55555555-5555-4555-8555-555555555556";
const LINE1_GUID: &str = "66666666-6666-4666-8666-666666666661";
const ARC1_GUID: &str = "66666666-6666-4666-8666-666666666662";
const POLY1_GUID: &str = "66666666-6666-4666-8666-666666666663";
const CLOUD1_GUID: &str = "66666666-6666-4666-8666-666666666664";
const FIT1_GUID: &str = "66666666-6666-4666-8666-666666666665";
const REGION1_GUID: &str = "77777777-7777-4777-8777-777777777771";

fn sample_drawing_project(base_coords: Option<[f64; 3]>) -> Value {
    let bx = base_coords.map(|b| b[0]).unwrap_or(0.0);
    let by = base_coords.map(|b| b[1]).unwrap_or(0.0);
    let bz = base_coords.map(|b| b[2]).unwrap_or(0.0);

    let elements = json!({
        "100000": {
            "guid": LVL1_GUID,
            "category": "level",
            "name": "Level 1",
            "elevation": bz
        },
        "100001": {
            "guid": WALL1_GUID,
            "category": "wall",
            "type": "wt-200-guid",
            "level": LVL1_GUID,
            "start": [bx, by],
            "end": [bx + 6000.0, by],
            "height": 3000.0
        },
        "100010": {
            "guid": SEC1_GUID,
            "category": "section",
            "name": "Section A",
            "number": "1",
            "start": [bx, by + 2000.0],
            "end": [bx + 6000.0, by + 2000.0],
            "near": 0.0,
            "depth": 5000.0,
            "crop": [bz - 500.0, bz + 3500.0],
            "graphics": { "scale": 50.0 }
        },
        "100011": {
            "guid": PV2_GUID,
            "category": "planview",
            "level": LVL1_GUID,
            "name": "Level 1 - Enlarged",
            "parent": LVL1_GUID,
            "crop": [
                [bx, by],
                [bx + 4000.0, by + 3000.0]
            ],
            "graphics": { "scale": 25.0 }
        },
        "100020": {
            "guid": NOTE1_GUID,
            "category": "text",
            "view": LVL1_GUID,
            "at": [bx + 1000.0, by + 1500.0],
            "text": "Wall A1 note",
            "type": "tt-note25-guid",
            "angle": 15.0,
            "leader": [bx + 500.0, by + 1200.0],
            "leader_kind": "two_segment",
            "override_format": true,
            "runs": [
                { "from": 0, "to": 4, "italic": true },
                { "from": 8, "to": 12, "bold": true }
            ]
        },
        "100021": {
            "guid": NOTE_SEC_GUID,
            "category": "text",
            "view": SEC1_GUID,
            "at": [1500.0, bz + 2200.0],
            "text": "Beam soffit\n+2.200",
            "type": "tt-note25-guid"
        },
        "100030": {
            "guid": LINE1_GUID,
            "category": "line",
            "view": LVL1_GUID,
            "style": "ls-thindash-guid",
            "start": [bx + 100.0, by + 200.0],
            "end": [bx + 2100.0, by + 200.0]
        },
        "100031": {
            "guid": ARC1_GUID,
            "category": "line",
            "view": LVL1_GUID,
            "style": "ls-thin-guid",
            "start": [bx, by],
            "end": [bx + 2000.0, by],
            "arc": 90.0,
            "centre_mark": true
        },
        "100032": {
            "guid": POLY1_GUID,
            "category": "line",
            "view": LVL1_GUID,
            "style": "ls-thin-guid",
            "points": [
                [bx, by + 3000.0],
                [bx + 1000.0, by + 3000.0],
                [bx + 1000.0, by + 4000.0]
            ],
            "arcs": [0.0, 45.0]
        },
        "100033": {
            "guid": CLOUD1_GUID,
            "category": "line",
            "view": LVL1_GUID,
            "style": "ls-thindash-guid",
            "points": [
                [bx + 2500.0, by + 1000.0],
                [bx + 3500.0, by + 1000.0],
                [bx + 3500.0, by + 2000.0],
                [bx + 2500.0, by + 2000.0]
            ],
            "closed": true,
            "cloud": 250.0,
            "revision": "Rev B"
        },
        "100034": {
            "guid": FIT1_GUID,
            "category": "line",
            "view": LVL1_GUID,
            "style": "ls-thin-guid",
            "fit": [
                [bx, by + 5000.0],
                [bx + 500.0, by + 5400.0],
                [bx + 1200.0, by + 5100.0]
            ]
        },
        "100040": {
            "guid": REGION1_GUID,
            "category": "region",
            "view": LVL1_GUID,
            "type": "rt-hatch45-guid",
            "line_style": "ls-thin-guid",
            "pattern_origin": [125.0, 250.0],
            "pattern_angle": 12.5,
            "sketch": [
                { "id": 990001, "guid": "88888888-8888-4888-8888-888888888881", "start": [bx + 4000.0, by], "end": [bx + 5000.0, by] },
                { "id": 990002, "guid": "88888888-8888-4888-8888-888888888882", "start": [bx + 5000.0, by], "end": [bx + 5000.0, by + 1000.0], "style": "ls-thindash-guid" },
                { "id": 990003, "guid": "88888888-8888-4888-8888-888888888883", "start": [bx + 5000.0, by + 1000.0], "end": [bx + 4000.0, by + 1000.0] },
                { "id": 990004, "guid": "88888888-8888-4888-8888-888888888884", "start": [bx + 4000.0, by + 1000.0], "end": [bx + 4000.0, by] }
            ]
        }
    });

    let mut root = json!({
        "format": 22,
        "name": "Sample Drawings Project",
        "uid": 21401,
        "next_id": 100200,
        "units": "mm",
        "types": {
            "wall": {
                "Ext 200": { "thickness": 200.0 }
            }
        },
        "text_types": {
            "Note 2.5": {
                "font": "Arial",
                "size": 2.5,
                "bold": false,
                "italic": false,
                "underline": false,
                "width_factor": 1.0,
                "letter_spacing": 0.1,
                "color": [20, 30, 40],
                "border": true,
                "border_offset": 1.5,
                "border_pen": 2
            }
        },
        "line_patterns": {
            "Dash": [
                { "dash": 3.0 },
                { "space": 1.5 }
            ]
        },
        "line_styles": {
            "Thin Dash": {
                "pen": 2,
                "color": [10, 20, 30],
                "pattern": "lp-dash-guid"
            },
            "Thin Lines": {
                "pen": 1,
                "color": [0, 0, 0]
            }
        },
        "fill_patterns": {
            "Diagonal Up": {
                "target": "drafting",
                "lines": [
                    { "angle": 45.0, "spacing": 1.5 }
                ]
            }
        },
        "region_types": {
            "Hatch 45": {
                "foreground": "fp-diag-guid",
                "foreground_color": [50, 60, 70],
                "background_color": [255, 255, 255],
                "masking": true
            }
        },
        "library": {
            "999990": { "kind": "type:wall", "name": "Ext 200", "guid": "wt-200-guid" },
            "999991": { "kind": "text-type", "name": "Note 2.5", "guid": "tt-note25-guid" },
            "999992": { "kind": "line-pattern", "name": "Dash", "guid": "lp-dash-guid" },
            "999993": { "kind": "line-style", "name": "Thin Dash", "guid": "ls-thindash-guid" },
            "999994": { "kind": "line-style", "name": "Thin Lines", "guid": "ls-thin-guid" },
            "999995": { "kind": "fill-pattern", "name": "Diagonal Up", "guid": "fp-diag-guid" },
            "999996": { "kind": "filled-region-type", "name": "Hatch 45", "guid": "rt-hatch45-guid" }
        },
        "elements": elements
    });
    if let Some(base) = base_coords {
        root.as_object_mut()
            .unwrap()
            .insert("coordinates".to_string(), json!({ "base": base, "survey": [0.0, 0.0, 0.0] }));
    }
    root
}

#[test]
fn arc_sweep_roundtrip_matches_across_full_range() {
    let a = [100.0, 200.0];
    let b = [1700.0, 900.0];
    for deg in [-330, -270, -180, -90, -30, 30, 90, 180, 270, 330] {
        let sweep = deg as f64;
        let mid = arc_mid_from_sweep(a, b, sweep);
        let back = sweep_deg_from_arc_points(a, mid, b);
        assert!(
            (back - sweep).abs() < 1e-4,
            "sweep={sweep}, back={back}, mid={mid:?}"
        );
    }
}

#[test]
fn without_drawings_flag_output_stays_v03_with_zero_drawing_keys() {
    let project = sample_drawing_project(None);
    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();
    assert_eq!(ir["schema_version"], "0.3");
    assert!(ir.get("drawings").is_none());
    assert!(ir.get("annotation_types").is_none());
}

#[test]
fn export_drawings_validates_with_load_ir_and_emits_v04_complete() {
    let project = sample_drawing_project(None);
    let mut ir = convert_bimc_project_with_drawings(
        &project, None, None, "internal", None, false, true, None,
    )
    .unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();

    // Also test through `bimmux_ir::ir::load_ir` from disk
    let tmp = std::env::temp_dir().join(format!("bimmux_arc214b_load_{}.json", std::process::id()));
    fs::write(&tmp, serde_json::to_vec_pretty(&ir).unwrap()).unwrap();
    let loaded = load_ir(Some(&tmp)).unwrap();
    let _ = fs::remove_file(&tmp);

    assert_eq!(loaded.doc["schema_version"], "0.4");
    assert_eq!(loaded.doc["drawings"]["complete"], true);

    let views = loaded.doc["drawings"]["views"].as_array().unwrap();
    assert_eq!(views.len(), 3, "primary floor_plan + non-primary floor_plan + section");
    assert!(views
        .iter()
        .any(|v| v["sync_key"] == format!("bimcraft/floor_plan/{LVL1_HEX}") && v["primary"] == true));
    assert!(views
        .iter()
        .any(|v| v["sync_key"] == format!("bimcraft/section/{SEC1_HEX}") && v["far"] == 5000.0));

    let items = loaded.doc["drawings"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 8);
    assert_eq!(items.iter().filter(|i| i["kind"] == "text_note").count(), 2);
    assert_eq!(items.iter().filter(|i| i["kind"] == "detail_line").count(), 4);
    assert_eq!(items.iter().filter(|i| i["kind"] == "revision_cloud").count(), 1);
    assert_eq!(items.iter().filter(|i| i["kind"] == "filled_region").count(), 1);

    let types = loaded.doc["annotation_types"].as_array().unwrap();
    assert!(types.iter().any(|t| t["kind"] == "text" && t["name"] == "Note 2.5"));
    assert!(types.iter().any(|t| t["kind"] == "line_pattern" && t["name"] == "Dash"));
    assert!(types.iter().any(|t| t["kind"] == "line_style" && t["name"] == "Thin Dash"));
    assert!(types.iter().any(|t| t["kind"] == "fill_pattern" && t["name"] == "Diagonal Up"));
    assert!(types.iter().any(|t| t["kind"] == "filled_region" && t["name"] == "Hatch 45"));

    // Verify --verify passes cleanly when --drawings is active (drawings are not 3D GLB solids)
    let wall_mesh = axis_box([0.0, -100.0, 0.0], [6000.0, 100.0, 3000.0]);
    let glb = build_test_glb(&[(WALL1_GUID, "wall", 100001, &wall_mesh)]);
    let rep = verify_ir_against_glb_bytes(&loaded.doc, &glb, "test.glb", &VerifyOptions::default());
    assert!(rep.performed && rep.passed, "verify report failed: {rep:?}");
}

#[test]
fn roundtrip_with_base_zero_edits_preserves_all_drawing_records_and_guids() {
    let base = sample_drawing_project(None);
    let mut ir = convert_bimc_project_with_drawings(
        &base, None, None, "internal", None, false, true, None,
    )
    .unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();

    let res = convert_ir_to_bimc_project_with_diagnostics(&ir, Some(base.clone()), None).unwrap();
    let out = &res.project;

    // Every drawing element in base must survive with identical JSON (including runs, centre_mark,
    // fit spline, pattern_origin, pattern_angle, sketch line IDs/GUIDs/styles!)
    for id in ["100010", "100011", "100020", "100021", "100030", "100031", "100032", "100033", "100034", "100040"] {
        assert_eq!(
            out["elements"][id], base["elements"][id],
            "drawing record id={id} mutated during zero-edit --base round-trip"
        );
    }
    // No spurious primary PlanView created when implicit level plan matched
    assert_eq!(
        out["elements"].as_object().unwrap().len(),
        base["elements"].as_object().unwrap().len(),
        "no duplicate or spurious elements should be added on zero-edit round-trip"
    );
    // Annotation type definitions preserved verbatim
    for bucket in ["text_types", "line_patterns", "line_styles", "fill_patterns", "region_types"] {
        assert_eq!(out[bucket], base[bucket], "bucket '{bucket}' should stay untouched");
    }
}

#[test]
fn editing_only_note_text_updates_text_and_remaps_runs_preserving_formatting() {
    let base = sample_drawing_project(None);
    let mut ir = convert_bimc_project_with_drawings(
        &base, None, None, "internal", None, false, true, None,
    )
    .unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();

    // Edit ONLY text on note 100020: "Wall A1 note" -> "Wall B23 note"
    // Original runs: [0..4] italic ("Wall"), [8..12] bold ("note")
    // Expected remapped runs: [0..4] italic ("Wall"), [9..13] bold ("note")
    let items = ir["drawings"]["items"].as_array_mut().unwrap();
    let note_key = format!("bimcraft/text_note/{}", NOTE1_GUID.replace('-', ""));
    let note_item = items.iter_mut().find(|i| i["sync_key"] == note_key).unwrap();
    note_item["text"] = json!("Wall B23 note");

    let res = convert_ir_to_bimc_project_with_diagnostics(&ir, Some(base.clone()), None).unwrap();
    let patched = &res.project["elements"]["100020"];
    assert_eq!(patched["text"], "Wall B23 note");
    assert_eq!(patched["override_format"], true);
    let runs: Vec<NoteRun> = serde_json::from_value(patched["runs"].clone()).unwrap();
    assert_eq!(
        runs,
        vec![
            NoteRun { from: 0, to: 4, bold: None, italic: Some(true), underline: None },
            NoteRun { from: 9, to: 13, bold: Some(true), italic: None, underline: None },
        ]
    );
    // Direct unit check of remap_runs
    let direct = remap_runs("Wall A1 note", "Wall B23 note", &[
        NoteRun { from: 0, to: 4, bold: None, italic: Some(true), underline: None },
        NoteRun { from: 8, to: 12, bold: Some(true), italic: None, underline: None },
    ]);
    assert_eq!(direct, runs);
}

#[test]
fn project_base_roundtrip_stays_within_half_mm_in_plan_and_section() {
    let base_pt = [12000.0, 25000.0, 450.0];
    let base = sample_drawing_project(Some(base_pt));

    let mut ir = convert_bimc_project_with_drawings(
        &base, None, None, "project_base", None, false, true, None,
    )
    .unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();

    // Check IR coordinates are properly shifted by -base
    let note_plan = ir["drawings"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["sync_key"] == format!("bimcraft/text_note/{}", NOTE1_GUID.replace('-', "")))
        .unwrap();
    assert!((note_plan["at"][0].as_f64().unwrap() - 1000.0).abs() < 1e-6);
    assert!((note_plan["at"][1].as_f64().unwrap() - 1500.0).abs() < 1e-6);

    // Section note: X is untouched (1500.0), Y is shifted by -base.z (2200.0)
    let note_sec = ir["drawings"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["sync_key"] == format!("bimcraft/text_note/{}", NOTE_SEC_GUID.replace('-', "")))
        .unwrap();
    assert!((note_sec["at"][0].as_f64().unwrap() - 1500.0).abs() < 1e-6);
    assert!((note_sec["at"][1].as_f64().unwrap() - 2200.0).abs() < 1e-6);

    // Write back with --base: model elements AND drawings un-shift together (F2)
    let res = convert_ir_to_bimc_project_with_diagnostics(&ir, Some(base.clone()), None).unwrap();
    let out = &res.project;

    let wall_start = out["elements"]["100001"]["start"].as_array().unwrap();
    assert!((wall_start[0].as_f64().unwrap() - 12000.0).abs() <= 0.5);
    assert!((wall_start[1].as_f64().unwrap() - 25000.0).abs() <= 0.5);
    assert!((out["elements"]["100000"]["elevation"].as_f64().unwrap() - 450.0).abs() <= 0.5);

    let out_note_plan = out["elements"]["100020"]["at"].as_array().unwrap();
    assert!((out_note_plan[0].as_f64().unwrap() - 13000.0).abs() <= 0.5);
    assert!((out_note_plan[1].as_f64().unwrap() - 26500.0).abs() <= 0.5);

    let out_note_sec = out["elements"]["100021"]["at"].as_array().unwrap();
    assert!((out_note_sec[0].as_f64().unwrap() - 1500.0).abs() <= 0.5);
    assert!((out_note_sec[1].as_f64().unwrap() - 2650.0).abs() <= 0.5);

    let out_sec_start = out["elements"]["100010"]["start"].as_array().unwrap();
    let out_sec_crop = out["elements"]["100010"]["crop"].as_array().unwrap();
    assert!((out_sec_start[0].as_f64().unwrap() - 12000.0).abs() <= 0.5);
    assert!((out_sec_start[1].as_f64().unwrap() - 27000.0).abs() <= 0.5);
    assert!((out_sec_crop[0].as_f64().unwrap() - (-50.0)).abs() <= 0.5);
    assert!((out_sec_crop[1].as_f64().unwrap() - 3950.0).abs() <= 0.5);
}

#[test]
fn coord_system_offset_and_rotation_unshifts_model_and_drawings_together() {
    let base_pt = [10000.0, 20000.0, 500.0];
    let ir = json!({
        "schema_version": "0.4",
        "units": "mm",
        "coord_system": {
            "origin": "project_base",
            "offset": [500.0, -300.0, 100.0],
            "rotation_deg": 30.0
        },
        "source": { "id": "revit:rot-test" },
        "extensions": {
            "bimcraft_coordinates": { "base": base_pt, "survey": [0.0, 0.0, 0.0] }
        },
        "annotation_types": [
            { "kind": "text", "name": "Note 2.5", "font": "Arial", "size_mm": 2.5 }
        ],
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            {
                "sync_key": "wall/1",
                "kind": "wall",
                "level": "Level 1",
                "type_name": "Ext 200",
                "height": 3000.0,
                "curve": { "type": "line", "start": [1000.0, 0.0, 0.0], "end": [3000.0, 0.0, 0.0] }
            }
        ],
        "drawings": {
            "complete": true,
            "views": [
                { "sync_key": "revit/floor_plan/L1", "kind": "floor_plan", "name": "Level 1", "level": "Level 1", "primary": true },
                {
                    "sync_key": "revit/section/S1",
                    "kind": "section",
                    "name": "Sec 1",
                    "line": { "start": [1000.0, 0.0], "end": [3000.0, 0.0] },
                    "z_range": [-200.0, 3200.0]
                }
            ],
            "items": [
                {
                    "sync_key": "revit/text_note/N1",
                    "kind": "text_note",
                    "view_key": "revit/floor_plan/L1",
                    "at": [1000.0, 0.0],
                    "text": "Plan Note",
                    "type_name": "Note 2.5",
                    "angle_deg": 10.0
                },
                {
                    "sync_key": "revit/text_note/N2",
                    "kind": "text_note",
                    "view_key": "revit/section/S1",
                    "at": [1200.0, 1500.0],
                    "text": "Section Note",
                    "type_name": "Note 2.5",
                    "angle_deg": 5.0
                }
            ]
        }
    });

    let res = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    let elems = res.project["elements"].as_object().unwrap();

    let (sin30, cos30) = 30.0_f64.to_radians().sin_cos();
    let exp_x = 10000.0 + 500.0 + 1000.0 * cos30;
    let exp_y = 20000.0 - 300.0 + 1000.0 * sin30;
    let exp_z = 500.0 + 100.0;

    let wall = elems.values().find(|e| e["category"] == "wall").unwrap();
    let plan_note = elems.values().find(|e| e["text"] == "Plan Note").unwrap();
    let sec = elems.values().find(|e| e["category"] == "section").unwrap();
    let sec_note = elems.values().find(|e| e["text"] == "Section Note").unwrap();

    // Wall start, Plan Note, and Section start must all land on the exact same transformed point
    for (label, p) in [
        ("wall.start", wall["start"].as_array().unwrap()),
        ("plan_note.at", plan_note["at"].as_array().unwrap()),
        ("section.start", sec["start"].as_array().unwrap()),
    ] {
        assert!(
            (p[0].as_f64().unwrap() - exp_x).abs() <= 0.5 && (p[1].as_f64().unwrap() - exp_y).abs() <= 0.5,
            "{label} mismatch: got {p:?}, expected [{exp_x}, {exp_y}]"
        );
    }
    // Plan note angle rotated by +30°, section note angle unchanged
    assert!((plan_note["angle"].as_f64().unwrap() - 40.0).abs() < 1e-6);
    assert!((sec_note["angle"].as_f64().unwrap() - 5.0).abs() < 1e-6);
    // Section note local X unchanged (1200.0), local Y shifted by +600.0 (2100.0)
    assert!((sec_note["at"][0].as_f64().unwrap() - 1200.0).abs() <= 0.5);
    assert!((sec_note["at"][1].as_f64().unwrap() - (1500.0 + exp_z)).abs() <= 0.5);
}

#[test]
fn unsupported_insulation_and_only_ids_force_complete_false() {
    let mut project = sample_drawing_project(None);
    project["elements"].as_object_mut().unwrap().insert(
        "100099".to_string(),
        json!({
            "guid": "99999999-9999-4999-8999-999999999999",
            "category": "line",
            "view": LVL1_GUID,
            "style": "ls-thin-guid",
            "start": [0.0, 0.0],
            "end": [1000.0, 0.0],
            "insulation": 100.0
        }),
    );

    let mut ir = convert_bimc_project_with_drawings(
        &project, None, None, "internal", None, false, true, None,
    )
    .unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();
    assert_eq!(ir["drawings"]["complete"], false);
    assert!(ir["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["code"] == "BIMCRAFT_DRAWING_UNSUPPORTED"));

    // --only-ids on a single note pulls its owning view and sets complete = false
    let clean = sample_drawing_project(None);
    let filter: HashSet<String> = ["100020".to_string()].into_iter().collect();
    let mut ir_filtered = convert_bimc_project_with_drawings(
        &clean,
        None,
        None,
        "internal",
        Some(&filter),
        false,
        true,
        None,
    )
    .unwrap();
    validate_and_enrich_ir(&mut ir_filtered).unwrap();
    assert_eq!(ir_filtered["drawings"]["complete"], false);
    assert_eq!(ir_filtered["drawings"]["items"].as_array().unwrap().len(), 1);
    assert_eq!(ir_filtered["drawings"]["views"].as_array().unwrap().len(), 1);
}

#[test]
fn drawing_guid_missing_and_kind_conflict_return_validation_errors() {
    // 1. Missing GUID on drawing record -> DRAWING_GUID_MISSING
    let mut no_guid = sample_drawing_project(None);
    no_guid["elements"]["100020"].as_object_mut().unwrap().remove("guid");
    let err = convert_bimc_project_with_drawings(
        &no_guid, None, None, "internal", None, false, true, None,
    )
    .unwrap_err();
    assert_eq!(err.code, "DRAWING_GUID_MISSING");

    // 2. Kind conflict: detail_line hitting a revision_cloud in --base -> DRAWING_KIND_CONFLICT
    let base = sample_drawing_project(None);
    let conflict_ir = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "test:conflict" },
        "annotation_types": [
            { "kind": "line_style", "name": "Thin Lines", "pen": 1, "color_rgb": [0, 0, 0] }
        ],
        "elements": [],
        "drawings": {
            "complete": false,
            "views": [
                { "sync_key": format!("bimcraft/floor_plan/{LVL1_HEX}"), "kind": "floor_plan", "name": "Level 1", "level": "Level 1", "primary": true }
            ],
            "items": [
                {
                    "sync_key": format!("bimcraft/detail_line/{}", CLOUD1_GUID.replace('-', "")),
                    "kind": "detail_line",
                    "view_key": format!("bimcraft/floor_plan/{LVL1_HEX}"),
                    "style": "Thin Lines",
                    "curves": [{ "type": "line", "start": [0.0, 0.0], "end": [1000.0, 0.0] }]
                }
            ]
        }
    });
    let err = convert_ir_to_bimc_project_with_diagnostics(&conflict_ir, Some(base), None)
        .err()
        .expect("expected DRAWING_KIND_CONFLICT");
    assert_eq!(err.code, "DRAWING_KIND_CONFLICT");
}

#[test]
fn sidecar_tracks_revit_drawings_and_prune_respects_complete_and_ownership() {
    let base = sample_drawing_project(None);

    // 1. Write two Revit-originated notes onto --base
    let ir_v1 = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "revit:doc-1" },
        "annotation_types": [
            { "kind": "text", "name": "Note 2.5", "font": "Arial", "size_mm": 2.5 }
        ],
        "elements": [],
        "drawings": {
            "complete": true,
            "views": [
                { "sync_key": "revit/floor_plan/uid-lvl1", "kind": "floor_plan", "name": "Level 1", "level": "Level 1", "primary": true, "revit": { "unique_id": "uid-lvl1" } }
            ],
            "items": [
                {
                    "sync_key": "revit/text_note/uid-n1",
                    "kind": "text_note",
                    "revit": { "unique_id": "uid-n1" },
                    "view_key": "revit/floor_plan/uid-lvl1",
                    "at": [300.0, 400.0],
                    "text": "Revit Note 1",
                    "type_name": "Note 2.5"
                },
                {
                    "sync_key": "revit/text_note/uid-n2",
                    "kind": "text_note",
                    "revit": { "unique_id": "uid-n2" },
                    "view_key": "revit/floor_plan/uid-lvl1",
                    "at": [600.0, 400.0],
                    "text": "Revit Note 2",
                    "type_name": "Note 2.5"
                }
            ]
        }
    });

    let w1 = convert_ir_to_bimc_project_with_options(
        &ir_v1,
        Some(base.clone()),
        None,
        BimcWriteOptions::default(),
    )
    .unwrap();
    let sc1 = w1.sidecar.clone().expect("sidecar populated for Revit keys");
    assert!(sc1.get_by_sync_key("revit/text_note/uid-n1").is_some());
    assert!(sc1.get_by_sync_key("revit/text_note/uid-n2").is_some());

    // Sidecar atomic disk round-trip
    let tmp_bimc: PathBuf = std::env::temp_dir().join(format!("bimmux_sc_test_{}.bimc", std::process::id()));
    save_sidecar_atomic(&tmp_bimc, &sc1).unwrap();
    let loaded_sc: DrawingSidecar = load_sidecar(&tmp_bimc).unwrap().unwrap();
    assert_eq!(loaded_sc, sc1);
    let _ = fs::remove_file(identity::sidecar_path_for(&tmp_bimc));

    // Re-export with sidecar restores original Revit sync_key & revit.unique_id
    let re_ir = convert_bimc_project_with_drawings(
        &w1.project,
        None,
        None,
        "internal",
        None,
        false,
        true,
        Some(&sc1),
    )
    .unwrap();
    let re_n1 = re_ir["drawings"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["sync_key"] == "revit/text_note/uid-n1")
        .expect("sidecar restored Revit sync_key");
    assert_eq!(re_n1["revit"]["unique_id"], "uid-n1");

    // 2. Second write omits uid-n2 with complete=false + prune_drawings=true -> MUST NOT prune
    let mut ir_v2_partial = ir_v1.clone();
    ir_v2_partial["drawings"]["complete"] = json!(false);
    ir_v2_partial["drawings"]["items"].as_array_mut().unwrap().pop();
    let w2 = convert_ir_to_bimc_project_with_options(
        &ir_v2_partial,
        Some(w1.project.clone()),
        None,
        BimcWriteOptions {
            base_sidecar: Some(sc1.clone()),
            prune_drawings: true,
        },
    )
    .unwrap();
    assert_eq!(w2.drawings_pruned, 0);
    assert!(w2.project["elements"]
        .as_object()
        .unwrap()
        .values()
        .any(|e| e["text"] == "Revit Note 2"));

    // 3. Third write omits uid-n2 with complete=true + prune_drawings=true -> prunes ONLY uid-n2, keeps user's native note 100020!
    let mut ir_v3_complete = ir_v2_partial.clone();
    ir_v3_complete["drawings"]["complete"] = json!(true);
    let w3 = convert_ir_to_bimc_project_with_options(
        &ir_v3_complete,
        Some(w1.project.clone()),
        None,
        BimcWriteOptions {
            base_sidecar: Some(sc1),
            prune_drawings: true,
        },
    )
    .unwrap();
    assert_eq!(w3.drawings_pruned, 1);
    assert!(!w3.project["elements"]
        .as_object()
        .unwrap()
        .values()
        .any(|e| e["text"] == "Revit Note 2"));
    assert_eq!(
        w3.project["elements"]["100020"]["text"],
        "Wall A1 note",
        "untracked native BIMCraft user note must NEVER be pruned"
    );
}

#[test]
fn unknown_level_plan_view_is_skipped_without_corrupting_other_levels_and_blocks_prune() {
    let base = sample_drawing_project(None);
    let mut sc = DrawingSidecar::new("revit:doc-lvl");
    sc.upsert(
        "revit/text_note/stale-1".to_string(),
        "text_note".to_string(),
        NOTE1_GUID.to_string(),
        Some("stale-1"),
        None,
    );

    let ir = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "revit:doc-lvl" },
        "annotation_types": [
            { "kind": "text", "name": "Note 2.5", "font": "Arial", "size_mm": 2.5 }
        ],
        "elements": [],
        "drawings": {
            "complete": true,
            "views": [
                {
                    "sync_key": "revit/floor_plan/missing-lvl",
                    "kind": "floor_plan",
                    "name": "Ghost Level Plan",
                    "level": "Level 99 Does Not Exist",
                    "primary": true,
                    "crop": [[0.0, 0.0], [500.0, 500.0]]
                }
            ],
            "items": [
                {
                    "sync_key": "revit/text_note/on-ghost",
                    "kind": "text_note",
                    "view_key": "revit/floor_plan/missing-lvl",
                    "at": [100.0, 100.0],
                    "text": "Should be skipped",
                    "type_name": "Note 2.5"
                }
            ]
        }
    });

    let res = convert_ir_to_bimc_project_with_options(
        &ir,
        Some(base.clone()),
        None,
        BimcWriteOptions {
            base_sidecar: Some(sc),
            prune_drawings: true,
        },
    )
    .unwrap();

    // Level 1 must NOT be modified or given a ghost crop/planview
    assert_eq!(res.project["elements"]["100000"], base["elements"]["100000"]);
    assert_eq!(res.drawings_written, 0);
    // View failure blocks pruning of stale sidecar entries
    assert_eq!(res.drawings_pruned, 0);
    assert!(res.project["elements"].get("100020").is_some());
    assert!(res
        .diagnostics
        .iter()
        .any(|d| d["code"] == "BIMCRAFT_DRAWING_SKIPPED"));
}

#[test]
fn dependent_non_primary_planview_preceding_parent_preserves_parent_guid_and_only_ids_expands_parents() {
    const PARENT_PV_GUID: &str = "44444444-4444-4444-8444-444444444401";
    const CHILD_PV_GUID: &str = "44444444-4444-4444-8444-444444444402";
    const CHILD_NOTE_GUID: &str = "55555555-5555-4555-8555-555555555599";

    // 1. Write IR where child non-primary PlanView precedes its non-primary parent in `drawings.views[]`
    let base = sample_drawing_project(None);
    let ir_reversed = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "revit:dep-order" },
        "annotation_types": [],
        "elements": [],
        "drawings": {
            "complete": false,
            "views": [
                {
                    "sync_key": format!("bimcraft/floor_plan/{}", CHILD_PV_GUID.replace('-', "")),
                    "kind": "floor_plan",
                    "name": "Child Dependent",
                    "level": "Level 1",
                    "primary": false,
                    "parent_view_key": format!("bimcraft/floor_plan/{}", PARENT_PV_GUID.replace('-', ""))
                },
                {
                    "sync_key": format!("bimcraft/floor_plan/{}", PARENT_PV_GUID.replace('-', "")),
                    "kind": "floor_plan",
                    "name": "Parent Non-Primary",
                    "level": "Level 1",
                    "primary": false,
                    "parent_view_key": format!("bimcraft/floor_plan/{LVL1_HEX}")
                },
                {
                    "sync_key": format!("bimcraft/floor_plan/{LVL1_HEX}"),
                    "kind": "floor_plan",
                    "name": "Level 1",
                    "level": "Level 1",
                    "primary": true
                }
            ],
            "items": []
        }
    });

    let written = convert_ir_to_bimc_project_with_diagnostics(&ir_reversed, Some(base), None).unwrap();
    let elems = written.project["elements"].as_object().unwrap();
    let child_pv = elems
        .values()
        .find(|e| e["guid"] == CHILD_PV_GUID)
        .expect("child planview written");
    assert_eq!(
        child_pv["parent"], PARENT_PV_GUID,
        "child non-primary PlanView must link to its parent even when listed before parent in IR"
    );

    // 2. Add a note inside CHILD_PV and export with --only-ids on just that note:
    //    must transitively include CHILD_PV, PARENT_PV, and primary Level 1 plan and pass validate_and_enrich_ir!
    let mut proj_with_note = written.project.clone();
    proj_with_note["elements"].as_object_mut().unwrap().insert(
        "100555".to_string(),
        json!({
            "guid": CHILD_NOTE_GUID,
            "category": "text",
            "view": CHILD_PV_GUID,
            "at": [200.0, 300.0],
            "text": "Inside child dependent plan",
            "type": "tt-note25-guid"
        }),
    );
    let filter: HashSet<String> = ["100555".to_string()].into_iter().collect();
    let mut ir_only = convert_bimc_project_with_drawings(
        &proj_with_note,
        None,
        None,
        "internal",
        Some(&filter),
        false,
        true,
        None,
    )
    .unwrap();
    validate_and_enrich_ir(&mut ir_only).unwrap();
    let view_keys: HashSet<&str> = ir_only["drawings"]["views"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v["sync_key"].as_str())
        .collect();
    assert!(view_keys.contains(format!("bimcraft/floor_plan/{}", CHILD_PV_GUID.replace('-', "")).as_str()));
    assert!(view_keys.contains(format!("bimcraft/floor_plan/{}", PARENT_PV_GUID.replace('-', "")).as_str()));
    assert!(view_keys.contains(format!("bimcraft/floor_plan/{LVL1_HEX}").as_str()));

    // 3. A PlanView whose parent PlanView references a missing level must NOT emit a dangling parent_view_key
    let mut proj_bad_parent = sample_drawing_project(None);
    proj_bad_parent["elements"].as_object_mut().unwrap().insert(
        "100600".to_string(),
        json!({
            "guid": PARENT_PV_GUID,
            "category": "planview",
            "level": "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
            "name": "Orphan Parent"
        }),
    );
    proj_bad_parent["elements"].as_object_mut().unwrap().insert(
        "100601".to_string(),
        json!({
            "guid": CHILD_PV_GUID,
            "category": "planview",
            "level": LVL1_GUID,
            "name": "Child Of Orphan",
            "parent": PARENT_PV_GUID
        }),
    );
    let mut ir_orphan = convert_bimc_project_with_drawings(
        &proj_bad_parent,
        None,
        None,
        "internal",
        None,
        false,
        true,
        None,
    )
    .unwrap();
    validate_and_enrich_ir(&mut ir_orphan).unwrap();
    assert_eq!(ir_orphan["drawings"]["complete"], false);
    let child_view = ir_orphan["drawings"]["views"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["name"] == "Child Of Orphan")
        .unwrap();
    assert!(child_view["parent_view_key"].is_null());
}

#[test]
fn skipped_views_and_drafting_or_image_categories_force_complete_false() {
    // 1. Section missing start/end -> skipped_any forces complete = false
    let mut bad_sec = sample_drawing_project(None);
    bad_sec["elements"]["100010"].as_object_mut().unwrap().remove("end");
    let ir_bad_sec = convert_bimc_project_with_drawings(
        &bad_sec, None, None, "internal", None, false, true, None,
    )
    .unwrap();
    assert_eq!(ir_bad_sec["drawings"]["complete"], false);

    // 2. Unsupported `image` or `drafting` category forces complete = false
    for cat in ["image", "drafting"] {
        let mut proj = sample_drawing_project(None);
        proj["elements"].as_object_mut().unwrap().insert(
            "100777".to_string(),
            json!({
                "guid": "77777777-7777-4777-8777-777777777799",
                "category": cat,
                "name": "Extra"
            }),
        );
        let ir = convert_bimc_project_with_drawings(
            &proj, None, None, "internal", None, false, true, None,
        )
        .unwrap();
        assert_eq!(
            ir["drawings"]["complete"], false,
            "category '{cat}' must force drawings.complete = false"
        );
    }
}

#[test]
fn f2_untransform_handles_opening_toposolid_points_split_lines_and_rotated_door_facing_hand() {
    let base_pt = [10000.0, 20000.0, 500.0];
    let ir = json!({
        "schema_version": "0.4",
        "units": "mm",
        "coord_system": {
            "origin": "project_base",
            "offset": [0.0, 0.0, 0.0],
            "rotation_deg": 90.0
        },
        "source": { "id": "revit:f2-extended" },
        "extensions": {
            "bimcraft_coordinates": { "base": base_pt, "survey": [0.0, 0.0, 0.0] }
        },
        "family_definitions": [
            {
                "key": "src/Door900",
                "name": "Door900",
                "category": "OST_Doors",
                "hosting": "wall_opening",
                "types": [{ "key": "900x2100", "name": "900x2100", "values": { "Width": 900.0, "Height": 2100.0 } }]
            }
        ],
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            {
                "sync_key": "wall/w1",
                "kind": "wall",
                "level": "Level 1",
                "type_name": "Ext 200",
                "height": 3000.0,
                "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [6000.0, 0.0, 0.0] }
            },
            {
                "sync_key": "door/d1",
                "kind": "family_instance",
                "category": "OST_Doors",
                "family_ref": "src/Door900",
                "type_ref": "900x2100",
                "family_name": "Door900",
                "type_name": "900x2100",
                "host_sync_key": "wall/w1",
                "level": "Level 1",
                "location": [2000.0, 0.0, 0.0],
                "facing": [0.0, 1.0, 0.0],
                "hand": [1.0, 0.0, 0.0]
            },
            {
                "sync_key": "open/op1",
                "kind": "opening",
                "host_sync_key": "wall/w1",
                "boundary": [
                    [4000.0, 0.0, 900.0],
                    [5000.0, 0.0, 900.0],
                    [5000.0, 0.0, 2100.0],
                    [4000.0, 0.0, 2100.0]
                ]
            },
            {
                "sync_key": "topo/t1",
                "kind": "toposolid",
                "level": "Level 1",
                "type_name": "Earth 300",
                "boundary": [
                    { "type": "line", "start": [0.0, 0.0, 0.0], "end": [4000.0, 0.0, 0.0] },
                    { "type": "line", "start": [4000.0, 0.0, 0.0], "end": [4000.0, 4000.0, 0.0] },
                    { "type": "line", "start": [4000.0, 4000.0, 0.0], "end": [0.0, 4000.0, 0.0] },
                    { "type": "line", "start": [0.0, 4000.0, 0.0], "end": [0.0, 0.0, 0.0] }
                ],
                "points": [
                    [1000.0, 2000.0, 250.0]
                ],
                "extensions": {
                    "bimcraft_split_lines": [
                        [[0.0, 0.0], [4000.0, 4000.0]]
                    ]
                }
            }
        ]
    });

    let res = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    let elems = res.project["elements"].as_object().unwrap();

    // 1. Hosted door on 90°-rotated wall keeps offset=2000 and unflipped facing/hand!
    let door = elems.values().find(|e| e["category"] == "door").expect("door written");
    assert!((door["offset"].as_f64().unwrap() - 2000.0).abs() <= 0.5);
    assert_eq!(door["flip_facing"], false, "facing vector must rotate with wall");
    assert_eq!(door["flip_hand"], false, "hand vector must rotate with wall");

    // 2. Wall opening keeps exact offset=4500 and sill=900 under 90° rotation + base shift!
    let opening = elems.values().find(|e| e["category"] == "window").expect("opening written");
    assert!((opening["offset"].as_f64().unwrap() - 4500.0).abs() <= 0.5);
    assert!((opening["sill"].as_f64().unwrap() - 900.0).abs() <= 0.5);

    // 3. Toposolid points and split_lines transformed by R(90°) + base_pt:
    //    (1000, 2000, 250) -> R(90°)=(-2000, 1000) + (10000, 20000) = (8000, 21000), rel_z = 250
    let topo = elems.values().find(|e| e["category"] == "toposolid").expect("toposolid written");
    let sp = &topo["shape"]["points"][0];
    assert!((sp["at"][0].as_f64().unwrap() - 8000.0).abs() <= 0.5);
    assert!((sp["at"][1].as_f64().unwrap() - 21000.0).abs() <= 0.5);
    assert!((sp["z"].as_f64().unwrap() - 250.0).abs() <= 0.5);

    //    split line (0,0)-(4000,4000) -> (10000,20000)-(6000,24000)
    let sl = &topo["shape"]["lines"][0];
    assert!((sl["a"][0].as_f64().unwrap() - 10000.0).abs() <= 0.5);
    assert!((sl["a"][1].as_f64().unwrap() - 20000.0).abs() <= 0.5);
    assert!((sl["b"][0].as_f64().unwrap() - 6000.0).abs() <= 0.5);
    assert!((sl["b"][1].as_f64().unwrap() - 24000.0).abs() <= 0.5);
}
