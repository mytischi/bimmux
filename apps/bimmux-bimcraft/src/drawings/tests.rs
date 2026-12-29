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
fn skipped_views_and_unsupported_categories_force_complete_false() {
    // 1. Section missing start/end -> skipped_any forces complete = false
    let mut bad_sec = sample_drawing_project(None);
    bad_sec["elements"]["100010"].as_object_mut().unwrap().remove("end");
    let ir_bad_sec = convert_bimc_project_with_drawings(
        &bad_sec, None, None, "internal", None, false, true, None,
    )
    .unwrap();
    assert_eq!(ir_bad_sec["drawings"]["complete"], false);

    // 2. Unsupported `image` or `legend` category forces complete = false
    for cat in ["image", "legend"] {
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

    // 3. Valid native `drafting` view exports cleanly with complete = true;
    //    malformed `drafting` view missing positive `scale` forces complete = false.
    let mut good_draft = sample_drawing_project(None);
    good_draft["elements"].as_object_mut().unwrap().insert(
        "100778".to_string(),
        json!({
            "guid": "77777777-7777-4777-8777-7777777777aa",
            "category": "drafting",
            "name": "Typical Parapet",
            "scale": 10.0
        }),
    );
    let ir_good_draft = convert_bimc_project_with_drawings(
        &good_draft, None, None, "internal", None, false, true, None,
    )
    .unwrap();
    assert_eq!(ir_good_draft["drawings"]["complete"], true);

    let mut bad_draft = sample_drawing_project(None);
    bad_draft["elements"].as_object_mut().unwrap().insert(
        "100779".to_string(),
        json!({
            "guid": "77777777-7777-4777-8777-7777777777bb",
            "category": "drafting",
            "name": "Broken Drafting"
        }),
    );
    let ir_bad_draft = convert_bimc_project_with_drawings(
        &bad_draft, None, None, "internal", None, false, true, None,
    )
    .unwrap();
    assert_eq!(ir_bad_draft["drawings"]["complete"], false);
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

    // 1. Hosted door on 90°-rotated wall keeps offset=2000, unflipped facing, and +u hand -> flip_hand=true!
    let door = elems.values().find(|e| e["category"] == "door").expect("door written");
    assert!((door["offset"].as_f64().unwrap() - 2000.0).abs() <= 0.5);
    assert_eq!(door["flip_facing"], false, "facing vector must rotate with wall");
    assert_eq!(door["flip_hand"], true, "hand=[+1,0,0] (+u) rotates with wall and hinges at end jamb (+u)");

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

// ---------------------------------------------------------------------------
// ARC-215a: Tag, Spot, and Linear/Aligned Dimension round-trip tests
// ---------------------------------------------------------------------------

const GRID_A_GUID: &str = "11111101-2222-4111-8111-111111111101";
const GRID_B_GUID: &str = "11111102-2222-4111-8111-111111111102";
const WALL2_GUID: &str = "22222202-2222-4222-8222-222222222202";
const DOOR1_GUID: &str = "22222210-2222-4222-8222-222222222210";
const FLOOR1_GUID: &str = "22222220-2222-4222-8222-222222222220";
const ROOM1_GUID: &str = "22222230-2222-4222-8222-222222222230";
const TAG_DOOR_GUID: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaa01";
const TAG_ROOM_GUID: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaa02";
const SPOT_ELEV_GUID: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbb01";
const SPOT_COORD_GUID: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbb02";
const SPOT_SLOPE_GUID: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbb03";
const SPOT_SEC_GUID: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbb04";
const DIM_ALIGNED_GUID: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccc01";
const DIM_LINEAR_GUID: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccc02";
const DIM_SEC_GUID: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccc03";
const DIM_DLINE_GUID: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccc04";

fn sample_phase2a_project(base_coords: Option<[f64; 3]>) -> Value {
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
            "guid": GRID_A_GUID,
            "category": "grid",
            "name": "A",
            "start": [bx, by - 1000.0],
            "end": [bx, by + 5000.0]
        },
        "100002": {
            "guid": GRID_B_GUID,
            "category": "grid",
            "name": "B",
            "start": [bx + 6000.0, by - 1000.0],
            "end": [bx + 6000.0, by + 5000.0]
        },
        "100003": {
            "guid": WALL1_GUID,
            "category": "wall",
            "type": "wt-200-guid",
            "level": LVL1_GUID,
            "start": [bx, by],
            "end": [bx + 6000.0, by],
            "height": 3000.0
        },
        "100004": {
            "guid": WALL2_GUID,
            "category": "wall",
            "type": "wt-200-guid",
            "level": LVL1_GUID,
            "start": [bx, by + 4000.0],
            "end": [bx + 6000.0, by + 4000.0],
            "height": 3000.0
        },
        "100005": {
            "guid": DOOR1_GUID,
            "category": "door",
            "family": "f-door-guid",
            "type": "ft-door-guid",
            "host": WALL1_GUID,
            "offset": 2500.0,
            "sill": 0.0,
            "mark": "D-01"
        },
        "100006": {
            "guid": FLOOR1_GUID,
            "category": "floor",
            "type": "fl-200-guid",
            "level": LVL1_GUID,
            "offset": 0.0,
            "boundary": [
                [bx, by],
                [bx + 6000.0, by],
                [bx + 6000.0, by + 4000.0],
                [bx, by + 4000.0]
            ]
        },
        "100007": {
            "guid": ROOM1_GUID,
            "category": "room",
            "level": LVL1_GUID,
            "point": [bx + 3000.0, by + 2000.0],
            "name": "Office",
            "number": "101"
        },
        "100010": {
            "guid": SEC1_GUID,
            "category": "section",
            "name": "Section 1",
            "number": "1",
            "start": [bx, by + 2000.0],
            "end": [bx + 6000.0, by + 2000.0],
            "near": 0.0,
            "depth": 5000.0,
            "crop": [bz - 500.0, bz + 3500.0],
            "graphics": { "scale": 50.0 }
        },
        "100030": {
            "guid": LINE1_GUID,
            "category": "line",
            "view": LVL1_GUID,
            "style": "ls-thin-guid",
            "start": [bx + 1000.0, by - 500.0],
            "end": [bx + 1000.0, by + 4500.0]
        },
        "100050": {
            "guid": TAG_DOOR_GUID,
            "category": "tag",
            "host": DOOR1_GUID,
            "offset": [0.0, 500.0],
            "leader": true,
            "label": "Mark"
        },
        "100051": {
            "guid": TAG_ROOM_GUID,
            "category": "tag",
            "host": ROOM1_GUID,
            "offset": [150.0, -200.0],
            "leader": false
        },
        "100060": {
            "guid": SPOT_ELEV_GUID,
            "category": "spot",
            "view": LVL1_GUID,
            "host": FLOOR1_GUID,
            "at": [bx + 1500.0, by + 1500.0],
            "end": [bx + 2000.0, by + 1900.0],
            "type": "Spot Elevation"
        },
        "100061": {
            "guid": SPOT_COORD_GUID,
            "category": "spot",
            "view": LVL1_GUID,
            "at": [bx + 500.0, by + 500.0],
            "end": [bx + 900.0, by + 900.0],
            "coordinate": true,
            "origin": "survey",
            "type": "Spot Coordinate - Survey Point",
            "shoulder": false
        },
        "100062": {
            "guid": SPOT_SLOPE_GUID,
            "category": "spot",
            "view": LVL1_GUID,
            "host": FLOOR1_GUID,
            "at": [bx + 4500.0, by + 2500.0],
            "slope": true
        },
        "100063": {
            "guid": SPOT_SEC_GUID,
            "category": "spot",
            "view": SEC1_GUID,
            "at": [2000.0, bz + 3000.0],
            "type": "Spot Elevation"
        },
        "100070": {
            "guid": DIM_ALIGNED_GUID,
            "category": "dimension",
            "level": LVL1_GUID,
            "kind": "aligned",
            "refs": [
                { "id": WALL1_GUID, "face": "left" },
                { "id": WALL2_GUID, "face": "right" }
            ],
            "at": [bx + 7000.0, by + 2000.0],
            "type": "Diagonal - 2.5mm Arial",
            "locked": true
        },
        "100071": {
            "guid": DIM_LINEAR_GUID,
            "category": "dimension",
            "level": LVL1_GUID,
            "kind": "linear",
            "orient": "horizontal",
            "refs": [
                { "id": GRID_A_GUID, "face": "centre" },
                { "id": DOOR1_GUID, "face": "centre" },
                { "id": GRID_B_GUID, "face": "centre" }
            ],
            "at": [bx + 3000.0, by - 1200.0],
            "type": "Diagonal - 2.5mm Arial",
            "prefix": "CL ",
            "texts": [
                { "segment": 0, "prefix": "MIN ", "suffix": " mm" },
                { "segment": 1, "replace": "EQ-SPAN" }
            ],
            "equal": true,
            "locked": [{ "segment": 0, "length": 2500.0 }]
        },
        "100072": {
            "guid": DIM_SEC_GUID,
            "category": "dimension",
            "level": SEC1_GUID,
            "view": SEC1_GUID,
            "kind": "linear",
            "orient": "vertical",
            "refs": [
                { "id": LVL1_GUID, "face": "centre" },
                { "id": WALL1_GUID, "face": "top" }
            ],
            "at": [500.0, bz + 1500.0],
            "type": "Diagonal - 2.5mm Arial"
        },
        "100073": {
            "guid": DIM_DLINE_GUID,
            "category": "dimension",
            "level": LVL1_GUID,
            "kind": "aligned",
            "refs": [
                { "id": GRID_A_GUID, "face": "centre" },
                { "id": LINE1_GUID, "face": "centre" }
            ],
            "at": [bx + 500.0, by + 4800.0],
            "type": "Diagonal - 2.5mm Arial"
        }
    });

    let mut root = json!({
        "format": 22,
        "name": "Sample Phase 2a Project",
        "uid": 21501,
        "next_id": 100300,
        "units": "mm",
        "types": {
            "wall": { "Ext 200": { "thickness": 200.0 } },
            "floor": { "Slab 200": { "thickness": 200.0 } }
        },
        "families": {
            "Single Door": {
                "category": "door",
                "parameters": [
                    { "name": "Width", "kind": "length", "value": 900.0 },
                    { "name": "Height", "kind": "length", "value": 2100.0 }
                ],
                "types": { "900x2100": { "Width": 900.0, "Height": 2100.0 } }
            }
        },
        "line_styles": {
            "Thin Lines": { "pen": 1, "color": [0, 0, 0] }
        },
        "library": {
            "999990": { "kind": "type:wall", "name": "Ext 200", "guid": "wt-200-guid" },
            "999991": { "kind": "type:floor", "name": "Slab 200", "guid": "fl-200-guid" },
            "999992": { "kind": "family", "name": "Single Door", "guid": "f-door-guid" },
            "999993": { "kind": "family-type", "name": "Single Door: 900x2100", "guid": "ft-door-guid" },
            "999994": { "kind": "line-style", "name": "Thin Lines", "guid": "ls-thin-guid" }
        },
        "elements": elements
    });
    if let Some(base) = base_coords {
        root.as_object_mut().unwrap().insert(
            "coordinates".to_string(),
            json!({ "base": base, "survey": [1000.0, 2000.0, 50.0] }),
        );
    }
    root
}

#[test]
fn phase2a_export_validates_with_load_ir_and_emits_tags_spots_and_dimensions() {
    let project = sample_phase2a_project(None);
    let mut ir = convert_bimc_project_with_drawings(
        &project, None, None, "internal", None, false, true, None,
    )
    .unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();

    // Validate through bimmux_ir::ir::load_ir from disk
    let tmp = std::env::temp_dir().join(format!("bimmux_arc215a_load_{}.json", std::process::id()));
    fs::write(&tmp, serde_json::to_vec_pretty(&ir).unwrap()).unwrap();
    let loaded = load_ir(Some(&tmp)).unwrap();
    let _ = fs::remove_file(&tmp);

    assert_eq!(loaded.doc["schema_version"], "0.4");
    assert_eq!(loaded.doc["drawings"]["complete"], true);

    let items = loaded.doc["drawings"]["items"].as_array().unwrap();
    assert_eq!(items.iter().filter(|i| i["kind"] == "tag").count(), 2);
    assert_eq!(items.iter().filter(|i| i["kind"] == "spot").count(), 4);
    assert_eq!(items.iter().filter(|i| i["kind"] == "dimension").count(), 4);

    // Check door tag
    let door_tag_key = format!("bimcraft/tag/{}", TAG_DOOR_GUID.replace('-', ""));
    let door_tag = items.iter().find(|i| i["sync_key"] == door_tag_key).unwrap();
    assert_eq!(door_tag["leader"], true);
    assert_eq!(door_tag["field"], "Mark");
    assert_eq!(door_tag["measured_text"], "D-01");
    assert!((door_tag["host_center"][0].as_f64().unwrap() - 2500.0).abs() < 1e-6);
    assert!((door_tag["at"][1].as_f64().unwrap() - 500.0).abs() < 1e-6);

    // Check room tag
    let room_tag_key = format!("bimcraft/tag/{}", TAG_ROOM_GUID.replace('-', ""));
    let room_tag = items.iter().find(|i| i["sync_key"] == room_tag_key).unwrap();
    assert_eq!(room_tag["measured_text"], "Office");
    assert!((room_tag["at"][0].as_f64().unwrap() - 3150.0).abs() < 1e-6);
    assert!((room_tag["at"][1].as_f64().unwrap() - 1800.0).abs() < 1e-6);

    // Check spot kinds
    let spot_elev = items
        .iter()
        .find(|i| i["sync_key"] == format!("bimcraft/spot/{}", SPOT_ELEV_GUID.replace('-', "")))
        .unwrap();
    assert_eq!(spot_elev["spot_kind"], "elevation");
    assert!(spot_elev["target_key"].as_str().unwrap().contains("floor"));

    let spot_coord = items
        .iter()
        .find(|i| i["sync_key"] == format!("bimcraft/spot/{}", SPOT_COORD_GUID.replace('-', "")))
        .unwrap();
    assert_eq!(spot_coord["spot_kind"], "coordinate");
    assert_eq!(spot_coord["relative_to"], "survey");
    assert!(spot_coord["target_key"].is_null());

    let spot_slope = items
        .iter()
        .find(|i| i["sync_key"] == format!("bimcraft/spot/{}", SPOT_SLOPE_GUID.replace('-', "")))
        .unwrap();
    assert_eq!(spot_slope["spot_kind"], "slope");

    // Check aligned dimension measured distance (WALL1 left = +100, WALL2 right = 4000 - 100 = 3900 => 3800 mm)
    let dim_aligned = items
        .iter()
        .find(|i| i["sync_key"] == format!("bimcraft/dimension/{}", DIM_ALIGNED_GUID.replace('-', "")))
        .unwrap();
    assert_eq!(dim_aligned["dim_kind"], "aligned");
    assert_eq!(dim_aligned["measured"].as_array().unwrap().len(), 1);
    assert!((dim_aligned["measured"][0].as_f64().unwrap() - 3800.0).abs() < 1e-4);

    // Check 3-ref linear dimension measured distances (0 -> 2500 -> 6000 => [2500, 3500]) and segment_texts
    let dim_linear = items
        .iter()
        .find(|i| i["sync_key"] == format!("bimcraft/dimension/{}", DIM_LINEAR_GUID.replace('-', "")))
        .unwrap();
    assert_eq!(dim_linear["dim_kind"], "linear");
    assert_eq!(dim_linear["orient"], "horizontal");
    assert_eq!(dim_linear["prefix"], "CL ");
    let meas = dim_linear["measured"].as_array().unwrap();
    assert_eq!(meas.len(), 2);
    assert!((meas[0].as_f64().unwrap() - 2500.0).abs() < 1e-4);
    assert!((meas[1].as_f64().unwrap() - 3500.0).abs() < 1e-4);
    assert_eq!(dim_linear["extensions"]["segment_texts"][0]["prefix"], "MIN ");
    assert_eq!(dim_linear["extensions"]["segment_texts"][1]["replace"], "EQ-SPAN");

    // Check section vertical dimension (Level 1 = 0, Wall1 top = 3000 => [3000])
    let dim_sec = items
        .iter()
        .find(|i| i["sync_key"] == format!("bimcraft/dimension/{}", DIM_SEC_GUID.replace('-', "")))
        .unwrap();
    assert!((dim_sec["measured"][0].as_f64().unwrap() - 3000.0).abs() < 1e-4);

    // Check detail_line dimension (Grid A at x=0 to DetailLine at x=1000 => [1000])
    let dim_dline = items
        .iter()
        .find(|i| i["sync_key"] == format!("bimcraft/dimension/{}", DIM_DLINE_GUID.replace('-', "")))
        .unwrap();
    assert_eq!(
        dim_dline["refs"][1]["target_key"],
        format!("bimcraft/detail_line/{}", LINE1_GUID.replace('-', ""))
    );
    assert!((dim_dline["measured"][0].as_f64().unwrap() - 1000.0).abs() < 1e-4);

    // Non-fatal info diagnostic emitted for unsynced constraints (`locked` / `equal`)
    assert!(loaded.doc["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["code"] == "BIMCRAFT_DIMENSION_CONSTRAINTS_NOT_SYNCED"));
}

#[test]
fn phase2a_roundtrip_with_base_preserves_guids_targets_locked_and_positions() {
    let base = sample_phase2a_project(Some([15000.0, 22000.0, 350.0]));
    let mut ir = convert_bimc_project_with_drawings(
        &base, None, None, "project_base", None, false, true, None,
    )
    .unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();

    let res = convert_ir_to_bimc_project_with_diagnostics(&ir, Some(base.clone()), None).unwrap();
    let out = &res.project;

    // Zero-edit round-trip must preserve every Phase 2a record verbatim including `locked: true`,
    // `locked: [...]`, `equal: true`, `shoulder: false`, target GUIDs, and positions within 0.5 mm!
    for id in [
        "100050", "100051", "100060", "100061", "100062", "100063", "100070", "100071", "100072",
        "100073",
    ] {
        assert_eq!(
            out["elements"][id], base["elements"][id],
            "Phase 2a record id={id} mutated during zero-edit --base round-trip"
        );
    }
    assert_eq!(out["elements"]["100070"]["locked"], true);
    assert_eq!(out["elements"]["100071"]["equal"], true);
    assert_eq!(
        out["elements"]["100071"]["locked"],
        json!([{ "segment": 0, "length": 2500.0 }])
    );

    // Surgical edit on dimension text & tag position preserves `locked: true` & `equal: true`
    let dim_key = format!("bimcraft/dimension/{}", DIM_LINEAR_GUID.replace('-', ""));
    let tag_key = format!("bimcraft/tag/{}", TAG_DOOR_GUID.replace('-', ""));
    for item in ir["drawings"]["items"].as_array_mut().unwrap() {
        if item["sync_key"] == dim_key {
            item["suffix"] = json!(" TYP");
            item["extensions"]["segment_texts"][0]["prefix"] = json!("CLR ");
        }
        if item["sync_key"] == tag_key {
            item["at"][1] = json!(800.0);
        }
    }
    let res2 = convert_ir_to_bimc_project_with_diagnostics(&ir, Some(base.clone()), None).unwrap();
    let out2 = &res2.project;
    assert_eq!(out2["elements"]["100071"]["suffix"], " TYP");
    assert_eq!(out2["elements"]["100071"]["texts"][0]["prefix"], "CLR ");
    assert_eq!(out2["elements"]["100071"]["equal"], true);
    assert_eq!(
        out2["elements"]["100071"]["locked"],
        json!([{ "segment": 0, "length": 2500.0 }])
    );
    assert!((out2["elements"]["100050"]["offset"][1].as_f64().unwrap() - 800.0).abs() <= 0.5);
}

#[test]
fn phase2a_project_base_and_rotation_roundtrip_within_half_mm() {
    let base_pt = [10000.0, 20000.0, 500.0];
    let ir = json!({
        "schema_version": "0.4",
        "units": "mm",
        "coord_system": {
            "origin": "project_base",
            "offset": [500.0, -300.0, 100.0],
            "rotation_deg": 30.0
        },
        "source": { "id": "revit:phase2a-rot" },
        "extensions": {
            "bimcraft_coordinates": { "base": base_pt, "survey": [0.0, 0.0, 0.0] }
        },
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            {
                "sync_key": "grid/a",
                "kind": "grid",
                "name": "A",
                "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [0.0, 4000.0, 0.0] }
            },
            {
                "sync_key": "grid/b",
                "kind": "grid",
                "name": "B",
                "curve": { "type": "line", "start": [3000.0, 0.0, 0.0], "end": [3000.0, 4000.0, 0.0] }
            },
            {
                "sync_key": "room/101",
                "kind": "room",
                "level": "Level 1",
                "name": "Lobby",
                "number": "101",
                "location": [1500.0, 2000.0, 0.0]
            }
        ],
        "drawings": {
            "complete": true,
            "views": [
                {
                    "sync_key": "revit/floor_plan/L1",
                    "kind": "floor_plan",
                    "name": "Level 1",
                    "level": "Level 1",
                    "primary": true,
                    "revit": { "unique_id": "uid-view-l1" }
                }
            ],
            "items": [
                {
                    "sync_key": "revit/tag/T1",
                    "kind": "tag",
                    "revit": { "unique_id": "uid-tag-1" },
                    "view_key": "revit/floor_plan/L1",
                    "target_key": "room/101",
                    "at": [1800.0, 2400.0],
                    "host_center": [1500.0, 2000.0],
                    "leader": true,
                    "field": "Name"
                },
                {
                    "sync_key": "revit/spot/S1",
                    "kind": "spot",
                    "revit": { "unique_id": "uid-spot-1" },
                    "view_key": "revit/floor_plan/L1",
                    "spot_kind": "coordinate",
                    "at": [1000.0, 1000.0],
                    "end": [1400.0, 1400.0],
                    "relative_to": "project_base"
                },
                {
                    "sync_key": "revit/dimension/D1",
                    "kind": "dimension",
                    "revit": { "unique_id": "uid-dim-1" },
                    "view_key": "revit/floor_plan/L1",
                    "dim_kind": "aligned",
                    "line_at": [1500.0, -500.0],
                    "refs": [
                        {
                            "target_key": "grid/a",
                            "anchor": { "face": "centre" },
                            "hint": { "line": [[0.0, 0.0], [0.0, 4000.0]] }
                        },
                        {
                            "target_key": "grid/b",
                            "anchor": { "face": "centre" },
                            "hint": { "line": [[3000.0, 0.0], [3000.0, 4000.0]] }
                        }
                    ]
                }
            ]
        }
    });

    let written = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    let elems = written.project["elements"].as_object().unwrap();

    let (sin30, cos30) = 30.0_f64.to_radians().sin_cos();
    let xform_pt = |x: f64, y: f64| -> [f64; 2] {
        [
            10000.0 + 500.0 + x * cos30 - y * sin30,
            20000.0 - 300.0 + x * sin30 + y * cos30,
        ]
    };

    // Room tag offset must equal R(30°) * [300, 400] within 0.5 mm
    let room = elems.values().find(|e| e["category"] == "room").unwrap();
    let tag = elems.values().find(|e| e["category"] == "tag").unwrap();
    assert_eq!(tag["host"], room["guid"]);
    let exp_tag_at = xform_pt(1800.0, 2400.0);
    let actual_tag_at = [
        room["point"][0].as_f64().unwrap() + tag["offset"][0].as_f64().unwrap(),
        room["point"][1].as_f64().unwrap() + tag["offset"][1].as_f64().unwrap(),
    ];
    assert!((actual_tag_at[0] - exp_tag_at[0]).abs() <= 0.5);
    assert!((actual_tag_at[1] - exp_tag_at[1]).abs() <= 0.5);

    // Spot coordinate `at` and `end` match transformed points within 0.5 mm
    let spot = elems.values().find(|e| e["category"] == "spot").unwrap();
    assert_eq!(spot["coordinate"], true);
    let exp_spot_at = xform_pt(1000.0, 1000.0);
    let exp_spot_end = xform_pt(1400.0, 1400.0);
    assert!((spot["at"][0].as_f64().unwrap() - exp_spot_at[0]).abs() <= 0.5);
    assert!((spot["at"][1].as_f64().unwrap() - exp_spot_at[1]).abs() <= 0.5);
    assert!((spot["end"][0].as_f64().unwrap() - exp_spot_end[0]).abs() <= 0.5);
    assert!((spot["end"][1].as_f64().unwrap() - exp_spot_end[1]).abs() <= 0.5);

    // Dimension `at` and grid GUIDs match
    let dim = elems.values().find(|e| e["category"] == "dimension").unwrap();
    let exp_dim_at = xform_pt(1500.0, -500.0);
    assert!((dim["at"][0].as_f64().unwrap() - exp_dim_at[0]).abs() <= 0.5);
    assert!((dim["at"][1].as_f64().unwrap() - exp_dim_at[1]).abs() <= 0.5);

    // Sidecar preserves Revit sync_keys on re-export
    let sc = written.sidecar.expect("sidecar populated for Revit Phase 2a items");
    let re_ir = convert_bimc_project_with_drawings(
        &written.project,
        None,
        None,
        "internal",
        None,
        false,
        true,
        Some(&sc),
    )
    .unwrap();
    let re_items = re_ir["drawings"]["items"].as_array().unwrap();
    assert!(re_items.iter().any(|i| i["sync_key"] == "revit/tag/T1"));
    assert!(re_items.iter().any(|i| i["sync_key"] == "revit/spot/S1"));
    assert!(re_items.iter().any(|i| i["sync_key"] == "revit/dimension/D1"));
}

#[test]
fn phase2a_unresolved_targets_and_unsupported_dim_kinds_set_complete_false() {
    let mut proj = sample_phase2a_project(None);
    // Add dimension referencing non-existent target GUID
    proj["elements"].as_object_mut().unwrap().insert(
        "100080".to_string(),
        json!({
            "guid": "dddddddd-dddd-4ddd-8ddd-dddddddddd01",
            "category": "dimension",
            "level": LVL1_GUID,
            "kind": "aligned",
            "refs": [
                { "id": GRID_A_GUID, "face": "centre" },
                { "id": "99999999-9999-4999-8999-999999999999", "face": "centre" }
            ],
            "at": [1000.0, -500.0],
            "type": "Diagonal - 2.5mm Arial"
        }),
    );
    // Add Phase 3 angular dimension
    proj["elements"].as_object_mut().unwrap().insert(
        "100081".to_string(),
        json!({
            "guid": "dddddddd-dddd-4ddd-8ddd-dddddddddd02",
            "category": "dimension",
            "level": LVL1_GUID,
            "kind": "angular",
            "refs": [
                { "id": WALL1_GUID, "face": "centre" },
                { "id": GRID_A_GUID, "face": "centre" }
            ],
            "at": [500.0, 500.0],
            "type": "Diagonal - 2.5mm Arial"
        }),
    );
    // Add Tag referencing missing host GUID
    proj["elements"].as_object_mut().unwrap().insert(
        "100082".to_string(),
        json!({
            "guid": "dddddddd-dddd-4ddd-8ddd-dddddddddd03",
            "category": "tag",
            "view": LVL1_GUID,
            "host": "88888888-8888-4888-8888-888888888888",
            "offset": [100.0, 100.0],
            "leader": false
        }),
    );

    let mut ir = convert_bimc_project_with_drawings(
        &proj, None, None, "internal", None, false, true, None,
    )
    .unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();
    assert_eq!(ir["drawings"]["complete"], false);

    let diags = ir["diagnostics"].as_array().unwrap();
    assert!(diags.iter().any(|d| d["code"] == "BIMCRAFT_DRAWING_SKIPPED"));
    assert!(diags.iter().any(|d| d["code"] == "BIMCRAFT_DRAWING_UNSUPPORTED"));
}

#[test]
fn phase2a_split_slab_routes_spot_reference_to_part_zero_and_all_faces_roundtrip() {
    // 1. Add a shaft cutting FLOOR1 into 2 disjoint parts -> Spot on FLOOR1 must point to part 0's sync_key
    let mut proj = sample_phase2a_project(None);
    proj["elements"].as_object_mut().unwrap().insert(
        "100090".to_string(),
        json!({
            "guid": "eeeeeeee-eeee-4eee-8eee-eeeeeeeeee01",
            "category": "shaft",
            "level": LVL1_GUID,
            "base_offset": -500.0,
            "height": 2000.0,
            "boundary": [
                [2500.0, -500.0],
                [3500.0, -500.0],
                [3500.0, 4500.0],
                [2500.0, 4500.0]
            ]
        }),
    );
    let mut ir = convert_bimc_project_with_drawings(
        &proj, None, None, "internal", None, false, true, None,
    )
    .unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();

    let floor_parts: Vec<&Value> = ir["elements"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "floor")
        .collect();
    assert_eq!(floor_parts.len(), 2, "shaft should split floor into 2 parts");
    let part0_sk = floor_parts
        .iter()
        .find(|e| e["extensions"]["bimcraft_split_part"] == 0)
        .unwrap()["sync_key"]
        .as_str()
        .unwrap();

    let spot_elev = ir["drawings"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["sync_key"] == format!("bimcraft/spot/{}", SPOT_ELEV_GUID.replace('-', "")))
        .unwrap();
    assert_eq!(spot_elev["target_key"], part0_sk);

    // 2. All Face variants (`centre`, `across`, `left`, `right`, `start`, `end`, `top`, `bottom`,
    //    `edge(n)`, `plane(guid)`) + `End` (`start`, `end`) round-trip losslessly
    let mut targets = HashMap::new();
    targets.insert("el/1".to_string(), WALL1_GUID.to_string());
    let wt = refs::WriteTargetIndex::from_map(&targets);
    let plane_guid = "12345678-1234-4123-8123-123456789abc";
    let cases = [
        (json!("centre"), "centre", None, Some("start")),
        (json!("across"), "across", None, None),
        (json!("left"), "left", None, Some("end")),
        (json!("right"), "right", None, None),
        (json!("start"), "start", None, None),
        (json!("end"), "end", None, None),
        (json!("top"), "top", None, None),
        (json!("bottom"), "bottom", None, None),
        (json!({ "edge": 3 }), "edge", Some("3"), None),
        (json!({ "plane": plane_guid }), "plane", Some(plane_guid), None),
    ];
    for (bimc_face, ir_face, ir_idx, pt) in cases {
        let (parsed_face, parsed_idx) = refs::parse_bimc_face(Some(&bimc_face)).unwrap();
        assert_eq!(parsed_face, ir_face);
        assert_eq!(parsed_idx.as_deref(), ir_idx);

        let ir_ref = json!({
            "target_key": "el/1",
            "link_key": Value::Null,
            "anchor": { "face": ir_face, "index": ir_idx, "point": pt },
            "hint": { "point": [0.0, 0.0] }
        });
        let back = wt.ir_dim_ref_to_bimc(&ir_ref).unwrap();
        assert_eq!(back["id"], WALL1_GUID);
        assert_eq!(back["face"], bimc_face);
        assert_eq!(back.get("point").and_then(Value::as_str), pt);
    }
}

#[test]
fn phase2a_cross_level_and_levelless_host_tags_preserve_implicit_plan_view_and_railing_level() {
    const LVL2_GUID: &str = "11111122-1111-4111-8111-111111111122";
    const LVL2_HEX: &str = "11111122111141118111111111111122";
    const TAG_CROSS_GUID: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaa10";
    const TAG_GRID_GUID: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaa11";
    const STAIR1_GUID: &str = "22222240-2222-4222-8222-222222222240";
    const RAIL1_GUID: &str = "22222241-2222-4222-8222-222222222241";

    let mut base = sample_phase2a_project(None);
    base["elements"].as_object_mut().unwrap().insert(
        "100008".to_string(),
        json!({
            "guid": LVL2_GUID,
            "category": "level",
            "name": "Level 2",
            "elevation": 3000.0
        }),
    );
    // Stair on Level 1 + stair-hosted railing whose own `level` is absent -> host_level_in_project must follow host
    base["elements"].as_object_mut().unwrap().insert(
        "100009".to_string(),
        json!({
            "guid": STAIR1_GUID,
            "category": "stair",
            "level": LVL1_GUID,
            "start": [1000.0, 1000.0],
            "end": [3000.0, 1000.0]
        }),
    );
    base["elements"].as_object_mut().unwrap().insert(
        "100012".to_string(),
        json!({
            "guid": RAIL1_GUID,
            "category": "railing",
            "host": STAIR1_GUID
        }),
    );
    assert_eq!(
        refs::host_level_in_project(base.as_object().unwrap(), RAIL1_GUID).as_deref(),
        Some(LVL1_GUID)
    );

    let lvl1_key = format!("bimcraft/floor_plan/{LVL1_HEX}");
    let lvl2_key = format!("bimcraft/floor_plan/{LVL2_HEX}");
    let base_ir = convert_bimc_project_with_drawings(
        &base, None, None, "internal", None, false, true, None,
    )
    .unwrap();
    let base_elems = base_ir["elements"].as_array().unwrap();
    let wall1_key = base_elems
        .iter()
        .find(|e| e["extensions"]["bimcraft_guid"] == WALL1_GUID)
        .unwrap()["sync_key"]
        .as_str()
        .unwrap()
        .to_string();
    let door1_key = base_elems
        .iter()
        .find(|e| e["extensions"]["bimcraft_guid"] == DOOR1_GUID)
        .unwrap()["sync_key"]
        .as_str()
        .unwrap()
        .to_string();

    // 1. Create a cross-level tag (Level 1 wall tagged in Level 2 implicit primary plan),
    //    a level-less host tag (Grid A tagged in Level 1 implicit primary plan),
    //    and move an existing door tag (100050, originally on Level 1 with no `view`) to Level 2!
    let ir = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "test:cross-level-tags" },
        "elements": [],
        "drawings": {
            "complete": false,
            "views": [
                { "sync_key": lvl1_key, "kind": "floor_plan", "name": "Level 1", "level": "Level 1", "primary": true },
                { "sync_key": lvl2_key, "kind": "floor_plan", "name": "Level 2", "level": "Level 2", "primary": true }
            ],
            "items": [
                {
                    "sync_key": format!("bimcraft/tag/{}", TAG_CROSS_GUID.replace('-', "")),
                    "kind": "tag",
                    "view_key": lvl2_key,
                    "target_key": wall1_key,
                    "at": [3000.0, 500.0],
                    "leader": false
                },
                {
                    "sync_key": format!("bimcraft/tag/{}", TAG_GRID_GUID.replace('-', "")),
                    "kind": "tag",
                    "view_key": lvl1_key,
                    "target_key": "bimcraft/grid/A",
                    "at": [200.0, 2000.0],
                    "leader": false
                },
                {
                    "sync_key": format!("bimcraft/tag/{}", TAG_DOOR_GUID.replace('-', "")),
                    "kind": "tag",
                    "view_key": lvl2_key,
                    "target_key": door1_key,
                    "at": [2500.0, 500.0],
                    "leader": true,
                    "field": "Mark"
                }
            ]
        }
    });

    let written = convert_ir_to_bimc_project_with_diagnostics(&ir, Some(base), None).unwrap();
    let elems = written.project["elements"].as_object().unwrap();

    let cross_tag = elems.values().find(|e| e["guid"] == TAG_CROSS_GUID).unwrap();
    assert_eq!(cross_tag["view"], LVL2_GUID, "cross-level tag on implicit plan must retain explicit view GUID");

    let grid_tag = elems.values().find(|e| e["guid"] == TAG_GRID_GUID).unwrap();
    assert_eq!(grid_tag["view"], LVL1_GUID, "level-less host tag must retain explicit view GUID");

    let moved_door_tag = &written.project["elements"]["100050"];
    assert_eq!(moved_door_tag["view"], LVL2_GUID, "moving existing tag to another level's implicit plan must set view");

    // Re-exporting must preserve both tags in their exact target views with drawings.complete == true
    let mut re_ir = convert_bimc_project_with_drawings(
        &written.project, None, None, "internal", None, false, true, None,
    )
    .unwrap();
    validate_and_enrich_ir(&mut re_ir).unwrap();
    assert_eq!(re_ir["drawings"]["complete"], true);
    let re_items = re_ir["drawings"]["items"].as_array().unwrap();
    let re_cross = re_items
        .iter()
        .find(|i| i["sync_key"] == format!("bimcraft/tag/{}", TAG_CROSS_GUID.replace('-', "")))
        .unwrap();
    assert_eq!(re_cross["view_key"], lvl2_key);
    let re_grid = re_items
        .iter()
        .find(|i| i["sync_key"] == format!("bimcraft/tag/{}", TAG_GRID_GUID.replace('-', "")))
        .unwrap();
    assert_eq!(re_grid["view_key"], lvl1_key);
}

#[test]
fn phase2a_partial_base_write_resolves_unchanged_detail_lines_by_canonical_and_sidecar_keys() {
    const REVIT_DLINE_GUID: &str = "66666666-6666-4666-8666-666666666699";
    const NEW_DIM_CANON_GUID: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccc91";
    const NEW_DIM_SIDECAR_GUID: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccc92";

    let mut base = sample_phase2a_project(None);
    base["elements"].as_object_mut().unwrap().insert(
        "100031".to_string(),
        json!({
            "guid": REVIT_DLINE_GUID,
            "category": "line",
            "view": LVL1_GUID,
            "style": "ls-thin-guid",
            "start": [2000.0, -500.0],
            "end": [2000.0, 4500.0]
        }),
    );

    let mut sc = DrawingSidecar::new("revit:partial-dline");
    sc.upsert(
        "revit/detail_line/uid-dl-99".to_string(),
        "detail_line".to_string(),
        REVIT_DLINE_GUID.to_string(),
        Some("uid-dl-99"),
        None,
    );

    let lvl1_key = format!("bimcraft/floor_plan/{LVL1_HEX}");
    let canon_dline_key = format!("bimcraft/detail_line/{}", LINE1_GUID.replace('-', ""));

    // Partial IR omits ALL detail_lines (they already exist unchanged in base) and writes 2 dimensions referencing them
    let partial_ir = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "revit:partial-dline" },
        "elements": [],
        "drawings": {
            "complete": false,
            "views": [
                { "sync_key": lvl1_key, "kind": "floor_plan", "name": "Level 1", "level": "Level 1", "primary": true }
            ],
            "items": [
                {
                    "sync_key": format!("bimcraft/dimension/{}", NEW_DIM_CANON_GUID.replace('-', "")),
                    "kind": "dimension",
                    "view_key": lvl1_key,
                    "dim_kind": "aligned",
                    "line_at": [500.0, 2000.0],
                    "refs": [
                        { "target_key": "bimcraft/grid/A", "anchor": { "face": "centre" }, "hint": { "line": [[0.0, 0.0], [0.0, 4000.0]] } },
                        { "target_key": canon_dline_key, "anchor": { "face": "centre" }, "hint": { "line": [[1000.0, 0.0], [1000.0, 4000.0]] } }
                    ]
                },
                {
                    "sync_key": format!("bimcraft/dimension/{}", NEW_DIM_SIDECAR_GUID.replace('-', "")),
                    "kind": "dimension",
                    "view_key": lvl1_key,
                    "dim_kind": "aligned",
                    "line_at": [1500.0, 2000.0],
                    "refs": [
                        { "target_key": canon_dline_key, "anchor": { "face": "centre" }, "hint": { "line": [[1000.0, 0.0], [1000.0, 4000.0]] } },
                        { "target_key": "revit/detail_line/uid-dl-99", "anchor": { "face": "centre" }, "hint": { "line": [[2000.0, 0.0], [2000.0, 4000.0]] } }
                    ]
                }
            ]
        }
    });

    let res = convert_ir_to_bimc_project_with_options(
        &partial_ir,
        Some(base),
        None,
        BimcWriteOptions {
            base_sidecar: Some(sc),
            prune_drawings: false,
        },
    )
    .unwrap();
    let elems = res.project["elements"].as_object().unwrap();

    let dim_canon = elems
        .values()
        .find(|e| e["guid"] == NEW_DIM_CANON_GUID)
        .expect("dimension referencing unchanged canonical detail_line must be written");
    assert_eq!(dim_canon["refs"][1]["id"], LINE1_GUID);

    let dim_sidecar = elems
        .values()
        .find(|e| e["guid"] == NEW_DIM_SIDECAR_GUID)
        .expect("dimension referencing unchanged sidecar detail_line must be written");
    assert_eq!(dim_sidecar["refs"][1]["id"], REVIT_DLINE_GUID);
}

#[test]
fn phase2a_section_tag_and_section_coordinate_spot_are_rejected_symmetrically() {
    let mut proj = sample_phase2a_project(None);
    proj["elements"].as_object_mut().unwrap().insert(
        "100085".to_string(),
        json!({
            "guid": "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaa85",
            "category": "tag",
            "view": SEC1_GUID,
            "host": DOOR1_GUID,
            "offset": [100.0, 200.0],
            "leader": false
        }),
    );
    proj["elements"].as_object_mut().unwrap().insert(
        "100086".to_string(),
        json!({
            "guid": "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbb86",
            "category": "spot",
            "view": SEC1_GUID,
            "at": [1500.0, 1200.0],
            "coordinate": true
        }),
    );

    let mut ir = convert_bimc_project_with_drawings(
        &proj, None, None, "internal", None, false, true, None,
    )
    .unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();
    assert_eq!(ir["drawings"]["complete"], false);

    let items = ir["drawings"]["items"].as_array().unwrap();
    assert!(!items
        .iter()
        .any(|i| i["sync_key"] == "bimcraft/tag/aaaaaaaaaaaa4aaa8aaaaaaaaaaaaa85"));
    assert!(!items
        .iter()
        .any(|i| i["sync_key"] == "bimcraft/spot/bbbbbbbbbbbb4bbb8bbbbbbbbbbbbb86"));

    let diags = ir["diagnostics"].as_array().unwrap();
    assert!(diags
        .iter()
        .any(|d| d["code"] == "BIMCRAFT_DRAWING_UNSUPPORTED" && d["metrics"]["bimcraft_id"] == "100085"));
    assert!(diags
        .iter()
        .any(|d| d["code"] == "BIMCRAFT_DRAWING_UNSUPPORTED" && d["metrics"]["bimcraft_id"] == "100086"));
}

#[test]
fn phase2a_non_orthogonal_linear_dim_warns_oblique_section_wall_intersects_and_spot_inherits_type_origin() {
    // 1. Non-orthogonal rotation on a linear dimension emits BIMCRAFT_DRAWING_ROTATION_APPROX
    let ir_rot = json!({
        "schema_version": "0.4",
        "units": "mm",
        "coord_system": { "origin": "internal", "offset": [0.0, 0.0, 0.0], "rotation_deg": 30.0 },
        "source": { "id": "revit:non-ortho-lin" },
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            { "sync_key": "grid/a", "kind": "grid", "name": "A", "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [0.0, 4000.0, 0.0] } },
            { "sync_key": "grid/b", "kind": "grid", "name": "B", "curve": { "type": "line", "start": [3000.0, 0.0, 0.0], "end": [3000.0, 4000.0, 0.0] } }
        ],
        "drawings": {
            "complete": true,
            "views": [
                { "sync_key": "revit/floor_plan/L1", "kind": "floor_plan", "name": "Level 1", "level": "Level 1", "primary": true }
            ],
            "items": [
                {
                    "sync_key": "revit/dimension/Dlin",
                    "kind": "dimension",
                    "view_key": "revit/floor_plan/L1",
                    "dim_kind": "linear",
                    "orient": "horizontal",
                    "line_at": [1500.0, -400.0],
                    "refs": [
                        { "target_key": "grid/a", "anchor": { "face": "centre" }, "hint": { "line": [[0.0, 0.0], [0.0, 4000.0]] } },
                        { "target_key": "grid/b", "anchor": { "face": "centre" }, "hint": { "line": [[3000.0, 0.0], [3000.0, 4000.0]] } }
                    ]
                }
            ]
        }
    });
    let res_rot = convert_ir_to_bimc_project_with_diagnostics(&ir_rot, None, None).unwrap();
    assert!(res_rot
        .diagnostics
        .iter()
        .any(|d| d["code"] == "BIMCRAFT_DRAWING_ROTATION_APPROX"));

    // 2. Oblique wall cut by Section 1 (y=2000 from x=0..6000):
    //    Wall from (1000, 0) to (3000, 4000) crosses y=2000 at x=2000 (not at endpoint a.x=1000!)
    //    And coordinate spot without its own `origin` inherits `origin: "survey"` from `spot_coordinate_types`.
    const OBLIQUE_WALL_GUID: &str = "22222299-2222-4222-8222-222222222299";
    const DIM_OBLIQUE_GUID: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccc99";
    const SPOT_INHERIT_GUID: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbb99";

    let mut proj = sample_phase2a_project(None);
    proj.as_object_mut().unwrap().insert(
        "spot_coordinate_types".to_string(),
        json!({
            "Survey Inherited": { "origin": "survey" }
        }),
    );
    proj["elements"].as_object_mut().unwrap().insert(
        "100095".to_string(),
        json!({
            "guid": OBLIQUE_WALL_GUID,
            "category": "wall",
            "type": "wt-200-guid",
            "level": LVL1_GUID,
            "start": [1000.0, 0.0],
            "end": [3000.0, 4000.0],
            "height": 3000.0
        }),
    );
    proj["elements"].as_object_mut().unwrap().insert(
        "100096".to_string(),
        json!({
            "guid": DIM_OBLIQUE_GUID,
            "category": "dimension",
            "level": SEC1_GUID,
            "view": SEC1_GUID,
            "kind": "linear",
            "orient": "horizontal",
            "refs": [
                { "id": GRID_A_GUID, "face": "centre" },
                { "id": OBLIQUE_WALL_GUID, "face": "centre" }
            ],
            "at": [1000.0, 1500.0],
            "type": "Diagonal - 2.5mm Arial"
        }),
    );
    proj["elements"].as_object_mut().unwrap().insert(
        "100097".to_string(),
        json!({
            "guid": SPOT_INHERIT_GUID,
            "category": "spot",
            "view": LVL1_GUID,
            "at": [500.0, 500.0],
            "coordinate": true,
            "type": "Survey Inherited"
        }),
    );

    let mut ir = convert_bimc_project_with_drawings(
        &proj, None, None, "internal", None, false, true, None,
    )
    .unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();
    let items = ir["drawings"]["items"].as_array().unwrap();

    let dim_oblique = items
        .iter()
        .find(|i| i["sync_key"] == format!("bimcraft/dimension/{}", DIM_OBLIQUE_GUID.replace('-', "")))
        .unwrap();
    let wall_hint_x = dim_oblique["refs"][1]["hint"]["line"][0][0].as_f64().unwrap();
    assert!((wall_hint_x - 2000.0).abs() < 1e-4, "expected oblique wall section cut at x=2000, got {wall_hint_x}");
    assert!((dim_oblique["measured"][0].as_f64().unwrap() - 2000.0).abs() < 1e-4);

    let spot_inh = items
        .iter()
        .find(|i| i["sync_key"] == format!("bimcraft/spot/{}", SPOT_INHERIT_GUID.replace('-', "")))
        .unwrap();
    assert_eq!(spot_inh["relative_to"], "survey");

    // Zero-edit --base round-trip preserves omitted `origin` on the inherited coordinate spot
    let rt = convert_ir_to_bimc_project_with_diagnostics(&ir, Some(proj.clone()), None).unwrap();
    assert_eq!(rt.project["elements"]["100097"], proj["elements"]["100097"]);

    // (a) Updating `relative_to` -> `"project_base"` on a survey-inherited type writes explicit `"origin": "base"`
    let spot_inh_key = format!("bimcraft/spot/{}", SPOT_INHERIT_GUID.replace('-', ""));
    let mut ir_override_base = ir.clone();
    for item in ir_override_base["drawings"]["items"].as_array_mut().unwrap() {
        if item["sync_key"] == spot_inh_key {
            item["relative_to"] = json!("project_base");
        }
    }
    let res_a = convert_ir_to_bimc_project_with_diagnostics(&ir_override_base, Some(proj.clone()), None).unwrap();
    assert_eq!(res_a.project["elements"]["100097"]["origin"], "base");
    let re_a = convert_bimc_project_with_drawings(
        &res_a.project, None, None, "internal", None, false, true, None,
    )
    .unwrap();
    let re_a_spot = re_a["drawings"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["sync_key"] == spot_inh_key)
        .unwrap();
    assert_eq!(re_a_spot["relative_to"], "project_base");

    // (b) Changing `type_name` away from a survey-inherited type to Project Base Point type
    //     while keeping `relative_to: "survey"` writes explicit `"origin": "survey"`
    let mut ir_retype = ir.clone();
    for item in ir_retype["drawings"]["items"].as_array_mut().unwrap() {
        if item["sync_key"] == spot_inh_key {
            item["type_name"] = json!("Spot Coordinate - Project Base Point");
            item["relative_to"] = json!("survey");
        }
    }
    let res_b = convert_ir_to_bimc_project_with_diagnostics(&ir_retype, Some(proj.clone()), None).unwrap();
    assert_eq!(
        res_b.project["elements"]["100097"]["type"],
        "Spot Coordinate - Project Base Point"
    );
    assert_eq!(res_b.project["elements"]["100097"]["origin"], "survey");
    let re_b = convert_bimc_project_with_drawings(
        &res_b.project, None, None, "internal", None, false, true, None,
    )
    .unwrap();
    let re_b_spot = re_b["drawings"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["sync_key"] == spot_inh_key)
        .unwrap();
    assert_eq!(re_b_spot["relative_to"], "survey");

    // (c) Creating a brand-new coordinate spot with `"Spot Coordinate - Survey Point"` and
    //     `relative_to: "project_base"` writes explicit `"origin": "base"` so it does not inherit survey
    const SPOT_NEW_GUID: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbb98";
    let ir_create = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "test:spot-origin-create" },
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 }
        ],
        "drawings": {
            "complete": true,
            "views": [
                { "sync_key": "revit/floor_plan/L1", "kind": "floor_plan", "name": "Level 1", "level": "Level 1", "primary": true }
            ],
            "items": [
                {
                    "sync_key": format!("bimcraft/spot/{}", SPOT_NEW_GUID.replace('-', "")),
                    "kind": "spot",
                    "view_key": "revit/floor_plan/L1",
                    "spot_kind": "coordinate",
                    "at": [1000.0, 1000.0],
                    "type_name": "Spot Coordinate - Survey Point",
                    "relative_to": "project_base"
                }
            ]
        }
    });
    let res_c = convert_ir_to_bimc_project_with_diagnostics(&ir_create, None, None).unwrap();
    let created_spot = res_c.project["elements"]
        .as_object()
        .unwrap()
        .values()
        .find(|e| e["guid"] == SPOT_NEW_GUID)
        .unwrap();
    assert_eq!(created_spot["type"], "Spot Coordinate - Survey Point");
    assert_eq!(created_spot["origin"], "base");
    let re_c = convert_bimc_project_with_drawings(
        &res_c.project, None, None, "internal", None, false, true, None,
    )
    .unwrap();
    let re_c_spot = re_c["drawings"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["sync_key"] == format!("bimcraft/spot/{}", SPOT_NEW_GUID.replace('-', "")))
        .unwrap();
    assert_eq!(re_c_spot["relative_to"], "project_base");
}

/// Assert every BIMCraft `Model::check()` view invariant on a written `.bimc` project:
/// 1. Every `primary: true` PlanView sets `parent == level`.
/// 2. At most one `primary: true` PlanView per `(level, ceiling)` pair.
/// 3. No PlanView has `ceiling: true && !primary`.
/// 4. No two named views share a `name`, and no view shares a `Level` name except a primary
///    PlanView taking its own level's name.
fn assert_bimcraft_view_invariants(project: &Value) {
    let elems = project["elements"].as_object().expect("elements map");
    let mut level_name_by_guid: HashMap<String, String> = HashMap::new();
    let mut level_names: HashSet<String> = HashSet::new();
    for el in elems.values() {
        if el.get("category").and_then(Value::as_str) == Some("level") {
            let g = el["guid"].as_str().unwrap().to_ascii_lowercase();
            let n = el["name"].as_str().unwrap().to_string();
            level_name_by_guid.insert(g, n.clone());
            level_names.insert(n);
        }
    }

    let mut primary_plans: HashSet<(String, bool)> = HashSet::new();
    let mut primary_names: HashMap<String, String> = HashMap::new();
    let mut view_names: HashSet<String> = HashSet::new();

    for (id, el) in elems {
        let cat = el.get("category").and_then(Value::as_str).unwrap_or("");
        match cat {
            "planview" => {
                let name = el["name"].as_str().expect("planview name");
                assert!(!name.trim().is_empty(), "planview {id} has empty name");
                let level = el["level"].as_str().expect("planview level").to_ascii_lowercase();
                assert!(
                    level_name_by_guid.contains_key(&level),
                    "planview {id} references unknown level {level}"
                );
                let primary = el.get("primary").and_then(Value::as_bool).unwrap_or(false);
                let ceiling = el.get("ceiling").and_then(Value::as_bool).unwrap_or(false);
                let parent = el
                    .get("parent")
                    .and_then(Value::as_str)
                    .map(str::to_ascii_lowercase);
                if primary {
                    assert_eq!(
                        parent.as_deref(),
                        Some(level.as_str()),
                        "planview {id} (`{name}`): primary plan must set parent == level"
                    );
                    assert!(
                        primary_plans.insert((level.clone(), ceiling)),
                        "planview {id} (`{name}`): duplicate primary plan for ({level}, ceiling={ceiling})"
                    );
                    let own_lvl_name = level_name_by_guid[&level].clone();
                    primary_names.insert(name.to_string(), own_lvl_name);
                } else {
                    assert!(
                        !ceiling,
                        "planview {id} (`{name}`): non-primary ceiling plan is forbidden in BIMCraft"
                    );
                }
                let own_lvl_name = &level_name_by_guid[&level];
                if level_names.contains(name) {
                    assert!(
                        primary && own_lvl_name == name,
                        "planview {id} (`{name}`): collides with level name"
                    );
                }
                assert!(
                    view_names.insert(name.to_string()),
                    "planview {id}: duplicate view name `{name}`"
                );
            }
            "section" | "elevation" | "detail" | "view3d" | "schedule" | "panelschedule"
            | "rebardetail" => {
                let name = el["name"].as_str().expect("view name");
                assert!(!name.trim().is_empty(), "{cat} {id} has empty name");
                assert!(
                    !level_names.contains(name),
                    "{cat} {id} (`{name}`): non-planview cannot share a level name"
                );
                assert!(
                    view_names.insert(name.to_string()),
                    "{cat} {id}: duplicate view name `{name}`"
                );
            }
            _ => {}
        }
    }

    for n in view_names.intersection(&level_names) {
        assert_eq!(
            primary_names.get(n).map(String::as_str),
            Some(n.as_str()),
            "check_shared: view `{n}` shares a level name without being that level's primary plan"
        );
    }
}

#[test]
fn revit_default_pull_primary_floor_ceiling_and_site_plans_satisfy_bimcraft_invariants_and_roundtrip() {
    let ir = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "revit:default-pull" },
        "annotation_types": [
            { "kind": "text", "name": "2.5mm Arial", "font": "Arial", "size_mm": 2.5 }
        ],
        "elements": [
            { "sync_key": "revit/level/L1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            { "sync_key": "revit/level/L2", "kind": "level", "name": "Level 2", "elevation": 4000.0 },
            {
                "sync_key": "revit/wall/W1",
                "kind": "wall",
                "level": "Level 1",
                "type_name": "Generic - 200mm",
                "height": 4000.0,
                "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [6000.0, 0.0, 0.0] }
            }
        ],
        "drawings": {
            "complete": true,
            "views": [
                {
                    "sync_key": "revit/floor_plan/uid-fp-l1",
                    "kind": "floor_plan",
                    "revit": { "unique_id": "uid-fp-l1" },
                    "name": "Level 1",
                    "level": "Level 1",
                    "primary": true,
                    "parent_view_key": null,
                    "scale": 100.0,
                    "crop": [[-1000.0, -1000.0], [7000.0, 5000.0]],
                    "crop_visible": false
                },
                {
                    "sync_key": "revit/ceiling_plan/uid-cp-l1",
                    "kind": "ceiling_plan",
                    "revit": { "unique_id": "uid-cp-l1" },
                    "name": "Level 1",
                    "level": "Level 1",
                    "primary": true,
                    "parent_view_key": null,
                    "scale": 100.0,
                    "crop": [[-1000.0, -1000.0], [7000.0, 5000.0]],
                    "crop_visible": false
                },
                {
                    "sync_key": "revit/floor_plan/uid-fp-l2",
                    "kind": "floor_plan",
                    "revit": { "unique_id": "uid-fp-l2" },
                    "name": "Level 2",
                    "level": "Level 2",
                    "primary": true,
                    "parent_view_key": null,
                    "scale": 100.0,
                    "crop": null,
                    "crop_visible": true
                },
                {
                    "sync_key": "revit/ceiling_plan/uid-cp-l2",
                    "kind": "ceiling_plan",
                    "revit": { "unique_id": "uid-cp-l2" },
                    "name": "Level 2",
                    "level": "Level 2",
                    "primary": true,
                    "parent_view_key": null,
                    "scale": 100.0,
                    "crop": null,
                    "crop_visible": true
                },
                {
                    "sync_key": "revit/floor_plan/uid-fp-site",
                    "kind": "floor_plan",
                    "revit": { "unique_id": "uid-fp-site" },
                    "name": "Site",
                    "level": "Level 1",
                    "primary": false,
                    "parent_view_key": null,
                    "scale": 200.0,
                    "crop": null,
                    "crop_visible": false
                }
            ],
            "items": [
                {
                    "sync_key": "revit/text_note/uid-n-cp1",
                    "kind": "text_note",
                    "revit": { "unique_id": "uid-n-cp1" },
                    "view_key": "revit/ceiling_plan/uid-cp-l1",
                    "at": [1500.0, 1200.0],
                    "text": "RCP Note",
                    "type_name": "2.5mm Arial"
                },
                {
                    "sync_key": "revit/text_note/uid-n-fp1",
                    "kind": "text_note",
                    "revit": { "unique_id": "uid-n-fp1" },
                    "view_key": "revit/floor_plan/uid-fp-l1",
                    "at": [1500.0, 800.0],
                    "text": "Floor Note",
                    "type_name": "2.5mm Arial"
                }
            ]
        }
    });

    let res = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    assert_bimcraft_view_invariants(&res.project);

    let elems = res.project["elements"].as_object().unwrap();
    let planviews: Vec<&Value> = elems
        .values()
        .filter(|e| e.get("category").and_then(Value::as_str) == Some("planview"))
        .collect();
    // 2 primary ceiling PlanViews (Level 1 + Level 2) + 1 non-primary Site PlanView
    assert_eq!(planviews.len(), 3, "expected 2 primary ceiling plans + 1 Site planview");

    let primary_ceilings: Vec<&Value> = planviews
        .iter()
        .copied()
        .filter(|pv| pv.get("primary") == Some(&json!(true)) && pv.get("ceiling") == Some(&json!(true)))
        .collect();
    assert_eq!(primary_ceilings.len(), 2);
    for pv in &primary_ceilings {
        assert_eq!(
            pv["parent"], pv["level"],
            "every primary ceiling planview must set parent == level"
        );
    }

    // Re-export WITHOUT sidecar AND WITH sidecar: ceiling plans must come back as
    // kind: "ceiling_plan", primary: true, parent_view_key: null (NEVER dependent views!).
    for (label, sc_opt) in [("without sidecar", None), ("with sidecar", res.sidecar.as_ref())] {
        let mut re_ir = convert_bimc_project_with_drawings(
            &res.project,
            None,
            None,
            "internal",
            None,
            false,
            true,
            sc_opt,
        )
        .unwrap();
        validate_and_enrich_ir(&mut re_ir).unwrap();
        let views = re_ir["drawings"]["views"].as_array().unwrap();
        let ceilings: Vec<&Value> = views
            .iter()
            .filter(|v| v["kind"] == "ceiling_plan")
            .collect();
        assert_eq!(ceilings.len(), 2, "{label}: expected 2 ceiling_plan views");
        for cp in ceilings {
            assert_eq!(cp["primary"], true, "{label}: ceiling_plan must have primary=true");
            assert!(
                cp["parent_view_key"].is_null(),
                "{label}: primary ceiling_plan must have parent_view_key=null, got {:?}",
                cp["parent_view_key"]
            );
        }
        let site = views.iter().find(|v| v["name"] == "Site").expect("Site plan re-exported");
        assert_eq!(site["kind"], "floor_plan");
        assert_eq!(site["primary"], false);
        assert!(site["parent_view_key"].is_null());
    }

    // Also verify updating an existing --base primary PlanView whose `parent` was missing repairs `parent == level`
    let mut broken_base = res.project.clone();
    for el in broken_base["elements"].as_object_mut().unwrap().values_mut() {
        if el.get("category") == Some(&json!("planview")) && el.get("primary") == Some(&json!(true)) {
            el.as_object_mut().unwrap().remove("parent");
        }
    }
    let repaired = convert_ir_to_bimc_project_with_options(
        &ir,
        Some(broken_base),
        None,
        BimcWriteOptions {
            base_sidecar: res.sidecar.clone(),
            prune_drawings: false,
        },
    )
    .unwrap();
    assert_bimcraft_view_invariants(&repaired.project);
}

#[test]
fn non_primary_and_duplicate_primary_ceiling_plans_are_skipped_safely_and_block_prune() {
    let base = sample_drawing_project(None);
    let mut sc = DrawingSidecar::new("revit:ceil-guard");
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
        "source": { "id": "revit:ceil-guard" },
        "elements": [],
        "drawings": {
            "complete": true,
            "views": [
                {
                    "sync_key": "revit/ceiling_plan/primary-1",
                    "kind": "ceiling_plan",
                    "name": "Level 1",
                    "level": "Level 1",
                    "primary": true,
                    "scale": 100.0
                },
                {
                    "sync_key": "revit/ceiling_plan/primary-dup",
                    "kind": "ceiling_plan",
                    "name": "Level 1 RCP Alt",
                    "level": "Level 1",
                    "primary": true,
                    "scale": 50.0
                },
                {
                    "sync_key": "revit/ceiling_plan/non-primary",
                    "kind": "ceiling_plan",
                    "name": "Level 1 RCP Dependent",
                    "level": "Level 1",
                    "primary": false,
                    "scale": 50.0
                }
            ],
            "items": []
        }
    });

    let res = convert_ir_to_bimc_project_with_options(
        &ir,
        Some(base),
        None,
        BimcWriteOptions {
            base_sidecar: Some(sc),
            prune_drawings: true,
        },
    )
    .unwrap();
    assert_bimcraft_view_invariants(&res.project);

    // Only ONE primary ceiling planview exists; neither duplicate primary nor non-primary ceiling was written
    let ceiling_pvs: Vec<&Value> = res.project["elements"]
        .as_object()
        .unwrap()
        .values()
        .filter(|e| e.get("category") == Some(&json!("planview")) && e.get("ceiling") == Some(&json!(true)))
        .collect();
    assert_eq!(ceiling_pvs.len(), 1);
    assert_eq!(ceiling_pvs[0]["primary"], true);
    assert_eq!(ceiling_pvs[0]["parent"], LVL1_GUID);

    let unsupported_diags: Vec<&Value> = res
        .diagnostics
        .iter()
        .filter(|d| d["code"] == "BIMCRAFT_DRAWING_UNSUPPORTED")
        .collect();
    assert_eq!(unsupported_diags.len(), 2, "both duplicate primary and non-primary ceiling plans must emit BIMCRAFT_DRAWING_UNSUPPORTED");

    // Skipped views mark had_failure = true, blocking --prune-drawings
    assert_eq!(res.drawings_pruned, 0);
    assert!(res.project["elements"].get("100020").is_some());
}

#[test]
fn view_name_and_level_name_collisions_disambiguate_cleanly_and_stay_stable_on_base_rewrite() {
    let ir = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "revit:name-collisions" },
        "elements": [
            { "sync_key": "revit/level/L1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            { "sync_key": "revit/level/L2", "kind": "level", "name": "Level 2", "elevation": 3500.0 }
        ],
        "drawings": {
            "complete": true,
            "views": [
                // Renamed primary floor plan + primary ceiling plan on Level 1 both named "Ground"
                {
                    "sync_key": "revit/floor_plan/L1-fp",
                    "kind": "floor_plan",
                    "name": "Ground",
                    "level": "Level 1",
                    "primary": true,
                    "scale": 100.0
                },
                {
                    "sync_key": "revit/ceiling_plan/L1-cp",
                    "kind": "ceiling_plan",
                    "name": "Ground",
                    "level": "Level 1",
                    "primary": true,
                    "scale": 100.0
                },
                // Duplicate primary floor plan on Level 1 -> demoted to non-primary, name collides with Level 1
                {
                    "sync_key": "revit/floor_plan/L1-fp-dup",
                    "kind": "floor_plan",
                    "name": "Level 1",
                    "level": "Level 1",
                    "primary": true,
                    "scale": 50.0
                },
                // Primary floor plan on Level 2 trying to use Level 1's name (another level's name!)
                {
                    "sync_key": "revit/floor_plan/L2-fp",
                    "kind": "floor_plan",
                    "name": "Level 1",
                    "level": "Level 2",
                    "primary": true,
                    "scale": 100.0
                },
                // Non-primary plan colliding with Level 2's name
                {
                    "sync_key": "revit/floor_plan/np-lvl2",
                    "kind": "floor_plan",
                    "name": "Level 2",
                    "level": "Level 2",
                    "primary": false,
                    "scale": 100.0
                },
                // Section colliding with Level 1's name + second section colliding on "Section A"
                {
                    "sync_key": "revit/section/sec-lvl1",
                    "kind": "section",
                    "name": "Level 1",
                    "line": { "start": [0.0, 0.0], "end": [5000.0, 0.0] }
                },
                {
                    "sync_key": "revit/section/sec-a1",
                    "kind": "section",
                    "name": "Section A",
                    "line": { "start": [0.0, 1000.0], "end": [5000.0, 1000.0] }
                },
                {
                    "sync_key": "revit/section/sec-a2",
                    "kind": "section",
                    "name": "Section A",
                    "line": { "start": [0.0, 2000.0], "end": [5000.0, 2000.0] }
                }
            ],
            "items": []
        }
    });

    let res = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    assert_bimcraft_view_invariants(&res.project);

    let elems = res.project["elements"].as_object().unwrap();
    // Ceiling plan colliding with primary floor plan "Ground" should disambiguate to "Ground (Ceiling)"
    let ceil_pv = elems
        .values()
        .find(|e| e.get("category") == Some(&json!("planview")) && e.get("ceiling") == Some(&json!(true)))
        .expect("primary ceiling planview written");
    assert_eq!(ceil_pv["name"], "Ground (Ceiling)");
    assert_eq!(ceil_pv["parent"], ceil_pv["level"]);

    // Second "Section A" disambiguated to "Section A (2)"
    let sec_names: HashSet<&str> = elems
        .values()
        .filter(|e| e.get("category") == Some(&json!("section")))
        .filter_map(|e| e.get("name").and_then(Value::as_str))
        .collect();
    assert!(sec_names.contains("Section A"));
    assert!(sec_names.contains("Section A (2)"));
    assert!(!sec_names.contains("Level 1"));

    // Non-fatal BIMCRAFT_DRAWING_VIEW_RENAMED diagnostics emitted for each disambiguation
    assert!(res
        .diagnostics
        .iter()
        .any(|d| d["code"] == "BIMCRAFT_DRAWING_VIEW_RENAMED" && d["metrics"]["resolved_name"] == "Ground (Ceiling)"));
    assert!(res
        .diagnostics
        .iter()
        .any(|d| d["code"] == "BIMCRAFT_DRAWING_VIEW_RENAMED" && d["metrics"]["resolved_name"] == "Section A (2)"));
    assert!(res
        .diagnostics
        .iter()
        .any(|d| d["code"] == "BIMCRAFT_DRAWING_VIEW_DEMOTED"));

    // Re-writing the exact same IR onto --base + sidecar must remain valid and NOT cascade suffixes!
    let res2 = convert_ir_to_bimc_project_with_options(
        &ir,
        Some(res.project.clone()),
        None,
        BimcWriteOptions {
            base_sidecar: res.sidecar.clone(),
            prune_drawings: false,
        },
    )
    .unwrap();
    assert_bimcraft_view_invariants(&res2.project);
    let ceil_pv2 = res2.project["elements"]
        .as_object()
        .unwrap()
        .values()
        .find(|e| e.get("category") == Some(&json!("planview")) && e.get("ceiling") == Some(&json!(true)))
        .unwrap();
    assert_eq!(
        ceil_pv2["name"], "Ground (Ceiling)",
        "re-writing onto --base must keep disambiguated name stably without cascading"
    );
}

// ===========================================================================
// ARC-216 Part A (Phase 2b): elevation, detail, drafting, sheet, viewport,
// title blocks, annotation_symbol, and sheet-hosted 2D items in paper mm.
// ===========================================================================

const ELEV1_GUID: &str = "a1111111-1111-4111-8111-111111111101";
const ELEV1_HEX: &str = "a1111111111141118111111111111101";
const DET_PLAN_GUID: &str = "a1111111-1111-4111-8111-111111111102";
const DET_PLAN_HEX: &str = "a1111111111141118111111111111102";
const DET_SEC_GUID: &str = "a1111111-1111-4111-8111-111111111103";
const DET_SEC_HEX: &str = "a1111111111141118111111111111103";
const SHEET1_GUID: &str = "a1111111-1111-4111-8111-111111111104";
const SHEET1_HEX: &str = "a1111111111141118111111111111104";
const SHEET2_GUID: &str = "a1111111-1111-4111-8111-111111111105";
const SHEET2_HEX: &str = "a1111111111141118111111111111105";
const CEIL_PV_GUID: &str = "a1111111-1111-4111-8111-111111111106";
const VP_PLAN_GUID: &str = "a1111111-1111-4111-8111-111111111110";
const VP_CEIL_GUID: &str = "a1111111-1111-4111-8111-111111111111";
const VP_SEC_GUID: &str = "a1111111-1111-4111-8111-111111111112";
const VP_ELEV_GUID: &str = "a1111111-1111-4111-8111-111111111113";
const VP_DET_GUID: &str = "a1111111-1111-4111-8111-111111111114";
const TB_ANN1_GUID: &str = "a1111111-1111-4111-8111-111111111120";
const SYM_PLAN_GUID: &str = "a1111111-1111-4111-8111-111111111121";
const SYM_SHEET_GUID: &str = "a1111111-1111-4111-8111-111111111122";
const NOTE_SHEET_GUID: &str = "a1111111-1111-4111-8111-111111111123";
const LINE_SHEET_GUID: &str = "a1111111-1111-4111-8111-111111111124";
const NOTE_DET_GUID: &str = "a1111111-1111-4111-8111-111111111125";
const NOTE_DET_SEC_GUID: &str = "a1111111-1111-4111-8111-111111111126";

fn sample_phase2b_project(base_coords: Option<[f64; 3]>) -> Value {
    let bx = base_coords.map(|b| b[0]).unwrap_or(0.0);
    let by = base_coords.map(|b| b[1]).unwrap_or(0.0);
    let bz = base_coords.map(|b| b[2]).unwrap_or(0.0);

    let mut proj = sample_drawing_project(base_coords);

    // Add title block family, annotation family, and sheet parameter
    proj["families"] = json!({
        "Standard Title Block": {
            "category": "title_block",
            "parameters": [
                { "name": "Sheet Width", "kind": "length", "value": 841.0 },
                { "name": "Sheet Height", "kind": "length", "value": 594.0 }
            ],
            "types": {
                "A1": { "Sheet Width": 841.0, "Sheet Height": 594.0 },
                "A3": { "Sheet Width": 420.0, "Sheet Height": 297.0 }
            },
            "symbols": [
                {
                    "line": [
                        [10.0, 10.0],
                        ["Sheet Width - 10", 10.0],
                        ["Sheet Width - 10", "Sheet Height - 10"],
                        [10.0, "Sheet Height - 10"],
                        [10.0, 10.0]
                    ]
                }
            ]
        },
        "Generic Marker": {
            "category": "annotation",
            "parameters": [
                { "name": "Label Text", "kind": "text", "instance": true, "value": "" }
            ],
            "types": {
                "Circle 4mm": {}
            },
            "symbols": [
                { "line": [[-2.0, 0.0], [2.0, 0.0]] },
                { "line": [[0.0, -2.0], [0.0, 2.0]] }
            ]
        }
    });

    proj["parameters"] = json!({
        "Drawn By": {
            "kind": "text",
            "scope": "instance",
            "categories": ["sheet"]
        }
    });

    let lib = proj["library"].as_object_mut().unwrap();
    lib.insert(
        "999980".to_string(),
        json!({ "kind": "family", "name": "Standard Title Block", "guid": "f-tb-guid" }),
    );
    lib.insert(
        "999981".to_string(),
        json!({ "kind": "family-type", "name": "Standard Title Block: A1", "guid": "ft-tb-a1-guid" }),
    );
    lib.insert(
        "999982".to_string(),
        json!({ "kind": "family", "name": "Generic Marker", "guid": "f-sym-guid" }),
    );
    lib.insert(
        "999983".to_string(),
        json!({ "kind": "family-type", "name": "Generic Marker: Circle 4mm", "guid": "ft-sym-c4-guid" }),
    );
    lib.insert(
        "999984".to_string(),
        json!({ "kind": "family-parameter", "name": "Generic Marker: Label Text", "guid": "fp-sym-lbl-guid" }),
    );
    lib.insert(
        "999985".to_string(),
        json!({ "kind": "parameter", "name": "Drawn By", "guid": "p-drawn-by-guid" }),
    );

    let elems = proj["elements"].as_object_mut().unwrap();
    // Primary ceiling PlanView on Level 1
    elems.insert(
        "100050".to_string(),
        json!({
            "guid": CEIL_PV_GUID,
            "category": "planview",
            "level": LVL1_GUID,
            "parent": LVL1_GUID,
            "name": "Level 1 (Ceiling)",
            "primary": true,
            "ceiling": true,
            "graphics": { "scale": 100.0 }
        }),
    );
    // Elevation view with mark and reference
    elems.insert(
        "100051".to_string(),
        json!({
            "guid": ELEV1_GUID,
            "category": "elevation",
            "name": "South Elevation",
            "number": "E-1",
            "start": [bx, by - 1000.0],
            "end": [bx + 6000.0, by - 1000.0],
            "near": 0.0,
            "depth": 8000.0,
            "crop": [bz - 300.0, bz + 4000.0],
            "mark": [bx + 3000.0, by - 1500.0],
            "reference": [[bx, by], [bx + 6000.0, by]],
            "graphics": { "scale": 100.0 }
        }),
    );
    // Plan-hosted DetailView
    elems.insert(
        "100052".to_string(),
        json!({
            "guid": DET_PLAN_GUID,
            "category": "detail",
            "name": "Corner Detail",
            "number": "D-01",
            "parent": LVL1_GUID,
            "region": [[bx, by], [bx + 1500.0, by + 1500.0]],
            "mark": [bx + 1700.0, by + 1700.0],
            "scale": 10.0
        }),
    );
    // Section-hosted DetailView
    elems.insert(
        "100053".to_string(),
        json!({
            "guid": DET_SEC_GUID,
            "category": "detail",
            "name": "Parapet Detail",
            "number": "D-02",
            "parent": SEC1_GUID,
            "region": [[500.0, bz + 2000.0], [2000.0, bz + 3400.0]],
            "mark": [2200.0, bz + 3500.0],
            "scale": 20.0
        }),
    );
    // Sheet 1 (A1 landscape with FORMAT 22 title block & sheet parameter)
    elems.insert(
        "100054".to_string(),
        json!({
            "guid": SHEET1_GUID,
            "category": "sheet",
            "number": "A-101",
            "name": "Plans and Sections",
            "size": "A1",
            "params": { "p-drawn-by-guid": "Designer A" }
        }),
    );
    elems.insert(
        "100055".to_string(),
        json!({
            "guid": TB_ANN1_GUID,
            "category": "annotation",
            "view": SHEET1_GUID,
            "family": "f-tb-guid",
            "type": "ft-tb-a1-guid",
            "at": [0.0, 0.0]
        }),
    );
    // Sheet 2 (A3 portrait, no title block)
    elems.insert(
        "100056".to_string(),
        json!({
            "guid": SHEET2_GUID,
            "category": "sheet",
            "number": "A-102",
            "name": "Ceiling and Details",
            "size": "A3",
            "orientation": "portrait"
        }),
    );
    // Viewports: primary floor plan (Level GUID), primary ceiling plan (primary PlanView GUID),
    // section (with detail_number & custom title), elevation, and detail view
    elems.insert(
        "100060".to_string(),
        json!({
            "guid": VP_PLAN_GUID,
            "category": "viewport",
            "sheet": SHEET1_GUID,
            "view": LVL1_GUID,
            "at": [220.0, 380.0],
            "scale": 100.0,
            "follow_scale": false,
            "title_margin": 15.0
        }),
    );
    elems.insert(
        "100061".to_string(),
        json!({
            "guid": VP_CEIL_GUID,
            "category": "viewport",
            "sheet": SHEET2_GUID,
            "view": CEIL_PV_GUID,
            "at": [150.0, 260.0],
            "scale": 100.0
        }),
    );
    elems.insert(
        "100062".to_string(),
        json!({
            "guid": VP_SEC_GUID,
            "category": "viewport",
            "sheet": SHEET1_GUID,
            "view": SEC1_GUID,
            "at": [560.0, 380.0],
            "scale": 50.0,
            "angle": 90.0,
            "detail_number": 1,
            "title_visible": true,
            "title_offset": [5.0, -4.0],
            "title_text": "{View Name} ({View Scale})"
        }),
    );
    elems.insert(
        "100063".to_string(),
        json!({
            "guid": VP_ELEV_GUID,
            "category": "viewport",
            "sheet": SHEET1_GUID,
            "view": ELEV1_GUID,
            "at": [560.0, 160.0],
            "scale": 100.0
        }),
    );
    elems.insert(
        "100064".to_string(),
        json!({
            "guid": VP_DET_GUID,
            "category": "viewport",
            "sheet": SHEET2_GUID,
            "view": DET_PLAN_GUID,
            "at": [150.0, 110.0],
            "scale": 10.0
        }),
    );
    // Annotation symbols: plan-hosted + sheet-hosted
    elems.insert(
        "100070".to_string(),
        json!({
            "guid": SYM_PLAN_GUID,
            "category": "annotation",
            "view": LVL1_GUID,
            "family": "f-sym-guid",
            "type": "ft-sym-c4-guid",
            "at": [bx + 2000.0, by + 1000.0],
            "angle": 45.0,
            "mirrored": true,
            "params": { "fp-sym-lbl-guid": "M-01" }
        }),
    );
    elems.insert(
        "100071".to_string(),
        json!({
            "guid": SYM_SHEET_GUID,
            "category": "annotation",
            "view": SHEET1_GUID,
            "family": "f-sym-guid",
            "type": "ft-sym-c4-guid",
            "at": [80.0, 60.0],
            "angle": 15.0,
            "params": { "fp-sym-lbl-guid": "S-KEY" }
        }),
    );
    // Sheet-hosted text note & detail line (paper mm)
    elems.insert(
        "100072".to_string(),
        json!({
            "guid": NOTE_SHEET_GUID,
            "category": "text",
            "view": SHEET1_GUID,
            "at": [45.0, 520.0],
            "text": "GENERAL NOTES",
            "type": "tt-note25-guid"
        }),
    );
    elems.insert(
        "100073".to_string(),
        json!({
            "guid": LINE_SHEET_GUID,
            "category": "line",
            "view": SHEET1_GUID,
            "style": "ls-thin-guid",
            "start": [40.0, 510.0],
            "end": [180.0, 510.0]
        }),
    );
    // Detail-hosted text notes (plan detail + section detail)
    elems.insert(
        "100074".to_string(),
        json!({
            "guid": NOTE_DET_GUID,
            "category": "text",
            "view": DET_PLAN_GUID,
            "at": [bx + 400.0, by + 600.0],
            "text": "Corner joint",
            "type": "tt-note25-guid"
        }),
    );
    elems.insert(
        "100075".to_string(),
        json!({
            "guid": NOTE_DET_SEC_GUID,
            "category": "text",
            "view": DET_SEC_GUID,
            "at": [1000.0, bz + 2800.0],
            "text": "Flashing",
            "type": "tt-note25-guid"
        }),
    );

    proj
}

#[test]
fn phase2b_export_validates_through_load_ir_and_is_complete() {
    let project = sample_phase2b_project(None);
    let mut ir = convert_bimc_project_with_drawings(
        &project, None, None, "internal", None, false, true, None,
    )
    .unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();

    // Validate through bimmux_ir::ir::load_ir from disk
    let tmp = std::env::temp_dir().join(format!("bimmux_arc216a_load_{}.json", std::process::id()));
    fs::write(&tmp, serde_json::to_vec_pretty(&ir).unwrap()).unwrap();
    let loaded = load_ir(Some(&tmp)).unwrap();
    let _ = fs::remove_file(&tmp);

    assert_eq!(loaded.doc["schema_version"], "0.4");
    assert_eq!(loaded.doc["drawings"]["complete"], true);

    let views = loaded.doc["drawings"]["views"].as_array().unwrap();
    // primary floor_plan + primary ceiling_plan + non-primary floor_plan + section + elevation + 2 details + 2 sheets = 9
    assert_eq!(views.len(), 9, "expected 9 views, got: {views:#?}");

    let elev = views
        .iter()
        .find(|v| v["sync_key"] == format!("bimcraft/elevation/{ELEV1_HEX}"))
        .expect("elevation exported");
    assert_eq!(elev["kind"], "elevation");
    assert_eq!(elev["mark"], json!([3000.0, -1500.0]));

    let det_plan = views
        .iter()
        .find(|v| v["sync_key"] == format!("bimcraft/detail/{DET_PLAN_HEX}"))
        .expect("plan detail exported");
    assert_eq!(det_plan["parent_view_key"], format!("bimcraft/floor_plan/{LVL1_HEX}"));
    assert_eq!(det_plan["scale"], 10.0);

    let det_sec = views
        .iter()
        .find(|v| v["sync_key"] == format!("bimcraft/detail/{DET_SEC_HEX}"))
        .expect("section detail exported");
    assert_eq!(det_sec["parent_view_key"], format!("bimcraft/section/{SEC1_HEX}"));

    let sh1 = views
        .iter()
        .find(|v| v["sync_key"] == format!("bimcraft/sheet/{SHEET1_HEX}"))
        .expect("sheet 1 exported");
    assert_eq!(sh1["number"], "A-101");
    assert_eq!(sh1["size"], "A1");
    assert_eq!(sh1["orientation"], "landscape");
    assert_eq!(sh1["width_mm"], 841.0);
    assert_eq!(sh1["height_mm"], 594.0);
    assert_eq!(
        sh1["titleblock"],
        json!({ "family_name": "Standard Title Block", "type_name": "A1" })
    );
    assert_eq!(sh1["parameters"]["Drawn By"], "Designer A");

    let sh2 = views
        .iter()
        .find(|v| v["sync_key"] == format!("bimcraft/sheet/{SHEET2_HEX}"))
        .expect("sheet 2 exported");
    assert_eq!(sh2["size"], "A3");
    assert_eq!(sh2["orientation"], "portrait");
    assert_eq!(sh2["width_mm"], 297.0);
    assert_eq!(sh2["height_mm"], 420.0);
    assert!(sh2["titleblock"].is_null());

    let items = loaded.doc["drawings"]["items"].as_array().unwrap();
    // Title block annotation MUST NOT be duplicated as a standalone annotation_symbol!
    let syms: Vec<&Value> = items
        .iter()
        .filter(|i| i["kind"] == "annotation_symbol")
        .collect();
    assert_eq!(syms.len(), 2, "expected 2 annotation_symbols (plan + sheet, excluding titleblock)");
    assert!(syms
        .iter()
        .any(|s| s["view_key"] == format!("bimcraft/sheet/{SHEET1_HEX}") && s["parameters"]["Label Text"] == "S-KEY"));

    let vps: Vec<&Value> = items.iter().filter(|i| i["kind"] == "viewport").collect();
    assert_eq!(vps.len(), 5);
    // Primary floor plan viewport resolves Level GUID -> canonical bimcraft/floor_plan/<LVL1_HEX>
    let vp_plan = vps
        .iter()
        .find(|v| v["sync_key"] == format!("bimcraft/viewport/{}", VP_PLAN_GUID.replace('-', "")))
        .unwrap();
    assert_eq!(vp_plan["view_key"], format!("bimcraft/floor_plan/{LVL1_HEX}"));
    // Primary ceiling plan viewport resolves primary PlanView GUID -> canonical bimcraft/ceiling_plan/<LVL1_HEX>
    let vp_ceil = vps
        .iter()
        .find(|v| v["sync_key"] == format!("bimcraft/viewport/{}", VP_CEIL_GUID.replace('-', "")))
        .unwrap();
    assert_eq!(vp_ceil["view_key"], format!("bimcraft/ceiling_plan/{LVL1_HEX}"));
    // Section viewport preserves detail_number, angle, and custom title
    let vp_sec = vps
        .iter()
        .find(|v| v["sync_key"] == format!("bimcraft/viewport/{}", VP_SEC_GUID.replace('-', "")))
        .unwrap();
    assert_eq!(vp_sec["detail_number"], 1);
    assert_eq!(vp_sec["rotation_deg"], 90.0);
    assert_eq!(vp_sec["title"]["offset_mm"], json!([5.0, -4.0]));
}

#[test]
fn phase2b_zero_edit_base_roundtrip_preserves_guids_titleblocks_viewports_and_symbols() {
    let base = sample_phase2b_project(None);
    let mut ir = convert_bimc_project_with_drawings(
        &base, None, None, "internal", None, false, true, None,
    )
    .unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();

    let res = convert_ir_to_bimc_project_with_diagnostics(&ir, Some(base.clone()), None).unwrap();
    let out = &res.project;

    for id in [
        "100050", "100051", "100052", "100053", "100054", "100055", "100056", "100060", "100061",
        "100062", "100063", "100064", "100070", "100071", "100072", "100073", "100074", "100075",
    ] {
        assert_eq!(
            out["elements"][id], base["elements"][id],
            "Phase 2b record id={id} mutated during zero-edit --base round-trip"
        );
    }
    assert_eq!(
        out["elements"].as_object().unwrap().len(),
        base["elements"].as_object().unwrap().len(),
        "no duplicate elements added on Phase 2b zero-edit round-trip"
    );
    assert_eq!(out["families"], base["families"]);
}

#[test]
fn phase2b_coord_system_shifts_and_rotates_model_views_while_sheets_stay_paper_mm_invariant() {
    let base_pt = [10000.0, 20000.0, 500.0];
    let ir = json!({
        "schema_version": "0.4",
        "units": "mm",
        "coord_system": {
            "origin": "project_base",
            "offset": [500.0, -300.0, 100.0],
            "rotation_deg": 30.0
        },
        "source": { "id": "revit:phase2b-rot" },
        "extensions": {
            "bimcraft_coordinates": { "base": base_pt, "survey": [0.0, 0.0, 0.0] }
        },
        "annotation_types": [
            { "kind": "text", "name": "Note 2.5", "font": "Arial", "size_mm": 2.5 },
            { "kind": "line_style", "name": "Thin Lines", "pen": 1, "color_rgb": [0, 0, 0] }
        ],
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 }
        ],
        "drawings": {
            "complete": true,
            "views": [
                {
                    "sync_key": "revit/floor_plan/L1",
                    "kind": "floor_plan",
                    "name": "Level 1",
                    "level": "Level 1",
                    "primary": true
                },
                {
                    "sync_key": "revit/elevation/E1",
                    "kind": "elevation",
                    "name": "South Elev",
                    "line": { "start": [1000.0, 0.0], "end": [4000.0, 0.0] },
                    "z_range": [-200.0, 3500.0],
                    "mark": [2500.0, -500.0],
                    "host_view_key": "revit/floor_plan/L1"
                },
                {
                    "sync_key": "revit/detail/D1",
                    "kind": "detail",
                    "name": "Plan Detail 1",
                    "number": "D1",
                    "parent_view_key": "revit/floor_plan/L1",
                    "region": [[0.0, 0.0], [1000.0, 1000.0]],
                    "mark": [1200.0, 1200.0],
                    "scale": 10.0
                },
                {
                    "sync_key": "revit/detail/D2",
                    "kind": "detail",
                    "name": "Elev Detail 1",
                    "number": "D2",
                    "parent_view_key": "revit/elevation/E1",
                    "region": [[400.0, 1000.0], [1600.0, 2500.0]],
                    "mark": [1800.0, 2600.0],
                    "scale": 20.0
                },
                {
                    "sync_key": "revit/sheet/A101",
                    "kind": "sheet",
                    "number": "A-101",
                    "name": "Main Sheet",
                    "size": "A1",
                    "orientation": "landscape",
                    "width_mm": 841.0,
                    "height_mm": 594.0,
                    "titleblock": { "family_name": "Studio TB", "type_name": "A1" },
                    "parameters": { "Project Stage": "DD" }
                }
            ],
            "items": [
                {
                    "sync_key": "revit/annotation_symbol/sym-plan",
                    "kind": "annotation_symbol",
                    "view_key": "revit/floor_plan/L1",
                    "family_name": "Key Symbol",
                    "type_name": "Default",
                    "at": [1000.0, 0.0],
                    "angle_deg": 10.0,
                    "mirrored": false,
                    "parameters": { "Code": "K1" }
                },
                {
                    "sync_key": "revit/annotation_symbol/sym-sheet",
                    "kind": "annotation_symbol",
                    "view_key": "revit/sheet/A101",
                    "family_name": "Key Symbol",
                    "type_name": "Default",
                    "at": [120.0, 80.0],
                    "angle_deg": 15.0,
                    "mirrored": true,
                    "parameters": { "Code": "KS" }
                },
                {
                    "sync_key": "revit/text_note/sheet-note",
                    "kind": "text_note",
                    "view_key": "revit/sheet/A101",
                    "at": [50.0, 500.0],
                    "text": "Sheet Note",
                    "type_name": "Note 2.5",
                    "angle_deg": 12.0
                },
                {
                    "sync_key": "revit/detail_line/sheet-line",
                    "kind": "detail_line",
                    "view_key": "revit/sheet/A101",
                    "style": "Thin Lines",
                    "curves": [{ "type": "line", "start": [50.0, 490.0], "end": [200.0, 490.0] }]
                },
                {
                    "sync_key": "revit/viewport/vp1",
                    "kind": "viewport",
                    "sheet_key": "revit/sheet/A101",
                    "view_key": "revit/floor_plan/L1",
                    "center_mm": [300.0, 320.0],
                    "rotation_deg": 0.0,
                    "scale": 100.0
                },
                {
                    "sync_key": "revit/viewport/vp2",
                    "kind": "viewport",
                    "sheet_key": "revit/sheet/A101",
                    "view_key": "revit/elevation/E1",
                    "center_mm": [620.0, 320.0],
                    "rotation_deg": 0.0,
                    "scale": 100.0
                }
            ]
        }
    });

    let res = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    let elems = res.project["elements"].as_object().unwrap();

    let (sin30, cos30) = 30.0_f64.to_radians().sin_cos();
    let ox = 10000.0 + 500.0;
    let oy = 20000.0 - 300.0;
    let oz = 500.0 + 100.0;

    // 1. Elevation cut line start & mark shifted and rotated within 0.5 mm; crop Z shifted by +oz
    let elev = elems.values().find(|e| e["category"] == "elevation").unwrap();
    let exp_es = [ox + 1000.0 * cos30, oy + 1000.0 * sin30];
    let exp_mark = [
        ox + 2500.0 * cos30 - (-500.0) * sin30,
        oy + 2500.0 * sin30 + (-500.0) * cos30,
    ];
    assert!((elev["start"][0].as_f64().unwrap() - exp_es[0]).abs() <= 0.5);
    assert!((elev["start"][1].as_f64().unwrap() - exp_es[1]).abs() <= 0.5);
    assert!((elev["mark"][0].as_f64().unwrap() - exp_mark[0]).abs() <= 0.5);
    assert!((elev["mark"][1].as_f64().unwrap() - exp_mark[1]).abs() <= 0.5);
    assert!((elev["crop"][0].as_f64().unwrap() - (-200.0 + oz)).abs() <= 0.5);
    assert!((elev["crop"][1].as_f64().unwrap() - (3500.0 + oz)).abs() <= 0.5);

    // 2. Elevation-hosted detail shifts Z only, X stays unshifted
    let det_elev = elems
        .values()
        .find(|e| e["category"] == "detail" && e["name"] == "Elev Detail 1")
        .unwrap();
    assert!((det_elev["region"][0][0].as_f64().unwrap() - 400.0).abs() <= 0.5);
    assert!((det_elev["region"][0][1].as_f64().unwrap() - (1000.0 + oz)).abs() <= 0.5);
    assert!((det_elev["mark"][0].as_f64().unwrap() - 1800.0).abs() <= 0.5);
    assert!((det_elev["mark"][1].as_f64().unwrap() - (2600.0 + oz)).abs() <= 0.5);

    // 3. Plan annotation symbol shifted and angle rotated (+30 deg)
    let lvl_guid = elems
        .values()
        .find(|e| e["category"] == "level")
        .unwrap()["guid"]
        .as_str()
        .unwrap();
    let sheet_guid = elems
        .values()
        .find(|e| e["category"] == "sheet")
        .unwrap()["guid"]
        .as_str()
        .unwrap();
    let sym_plan = elems
        .values()
        .find(|e| e["category"] == "annotation" && e["view"] == lvl_guid)
        .unwrap();
    assert!((sym_plan["at"][0].as_f64().unwrap() - exp_es[0]).abs() <= 0.5);
    assert!((sym_plan["at"][1].as_f64().unwrap() - exp_es[1]).abs() <= 0.5);
    assert!((sym_plan["angle"].as_f64().unwrap() - 40.0).abs() < 1e-6);

    // 4. Sheet-hosted items & viewports MUST STAY 100% INVARIANT in paper mm!
    let sym_sheet = elems
        .values()
        .find(|e| {
            e["category"] == "annotation"
                && e["view"] == sheet_guid
                && e["at"][0].as_f64().unwrap_or(0.0) > 1.0
        })
        .unwrap();
    assert!((sym_sheet["at"][0].as_f64().unwrap() - 120.0).abs() < 1e-6);
    assert!((sym_sheet["at"][1].as_f64().unwrap() - 80.0).abs() < 1e-6);
    assert!((sym_sheet["angle"].as_f64().unwrap() - 15.0).abs() < 1e-6);

    let note_sheet = elems.values().find(|e| e["category"] == "text").unwrap();
    assert!((note_sheet["at"][0].as_f64().unwrap() - 50.0).abs() < 1e-6);
    assert!((note_sheet["at"][1].as_f64().unwrap() - 500.0).abs() < 1e-6);
    assert!((note_sheet["angle"].as_f64().unwrap() - 12.0).abs() < 1e-6);

    let line_sheet = elems.values().find(|e| e["category"] == "line").unwrap();
    assert!((line_sheet["start"][0].as_f64().unwrap() - 50.0).abs() < 1e-6);
    assert!((line_sheet["end"][0].as_f64().unwrap() - 200.0).abs() < 1e-6);

    let vp1 = elems
        .values()
        .find(|e| e["category"] == "viewport" && e["view"] == lvl_guid)
        .unwrap();
    assert!((vp1["at"][0].as_f64().unwrap() - 300.0).abs() < 1e-6);
    assert!((vp1["at"][1].as_f64().unwrap() - 320.0).abs() < 1e-6);
}

#[test]
fn unsupported_detail_on_drafting_view_skips_gracefully_and_blocks_prune() {
    let base = sample_drawing_project(None);
    let mut sc = DrawingSidecar::new("revit:unsup-test");
    sc.upsert(
        "revit/text_note/stale-keep".to_string(),
        "text_note".to_string(),
        NOTE1_GUID.to_string(),
        Some("stale-keep"),
        None,
    );

    let ir = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "revit:unsup-test" },
        "annotation_types": [
            { "kind": "text", "name": "Note 2.5", "font": "Arial", "size_mm": 2.5 }
        ],
        "elements": [],
        "drawings": {
            "complete": true,
            "views": [
                {
                    "sync_key": "revit/drafting/D-01",
                    "kind": "drafting",
                    "name": "Typical Wall Detail",
                    "scale": 10.0
                },
                {
                    "sync_key": "revit/sheet/S-01",
                    "kind": "sheet",
                    "number": "S-01",
                    "name": "Details",
                    "size": "A3",
                    "width_mm": 420.0,
                    "height_mm": 297.0
                },
                {
                    "sync_key": "revit/detail/on-drafting",
                    "kind": "detail",
                    "name": "Invalid Drafting Child Detail",
                    "parent_view_key": "revit/drafting/D-01",
                    "region": [[0.0, 0.0], [100.0, 100.0]],
                    "scale": 10.0
                }
            ],
            "items": [
                {
                    "sync_key": "revit/text_note/on-bad-detail",
                    "kind": "text_note",
                    "view_key": "revit/detail/on-drafting",
                    "at": [10.0, 10.0],
                    "text": "Blocked note",
                    "type_name": "Note 2.5"
                },
                {
                    "sync_key": "revit/viewport/on-bad-detail",
                    "kind": "viewport",
                    "sheet_key": "revit/sheet/S-01",
                    "view_key": "revit/detail/on-drafting",
                    "center_mm": [200.0, 150.0],
                    "scale": 10.0
                }
            ]
        }
    });

    let res = convert_ir_to_bimc_project_with_options(
        &ir,
        Some(base),
        None,
        BimcWriteOptions {
            base_sidecar: Some(sc),
            prune_drawings: true,
        },
    )
    .unwrap();

    // Must emit BIMCRAFT_DRAWING_UNSUPPORTED for invalid detail view, its note, and its viewport
    let unsup_count = res
        .diagnostics
        .iter()
        .filter(|d| d["code"] == "BIMCRAFT_DRAWING_UNSUPPORTED")
        .count();
    assert_eq!(unsup_count, 3, "expected 3 unsupported diagnostics, got: {:?}", res.diagnostics);

    // had_failure = true MUST block --prune-drawings so stale-keep survives!
    assert_eq!(res.drawings_pruned, 0);
    assert!(res.project["elements"].get("100020").is_some());
    // Sheet and drafting view themselves were written cleanly without any broken detail/viewport
    let elems = res.project["elements"].as_object().unwrap();
    assert!(elems.values().any(|e| e["category"] == "sheet" && e["number"] == "S-01"));
    assert!(elems.values().any(|e| e["category"] == "drafting" && e["name"] == "Typical Wall Detail"));
    assert!(!elems.values().any(|e| e["category"] == "viewport"));
}

#[test]
fn phase2b_viewport_duplicate_placement_and_non_section_detail_number_guarded() {
    let ir = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "revit:vp-guards" },
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 }
        ],
        "drawings": {
            "complete": true,
            "views": [
                { "sync_key": "revit/floor_plan/L1", "kind": "floor_plan", "name": "Level 1", "level": "Level 1", "primary": true },
                { "sync_key": "revit/sheet/S1", "kind": "sheet", "number": "A-1", "name": "Sheet 1", "size": "A3", "width_mm": 420.0, "height_mm": 297.0 },
                { "sync_key": "revit/sheet/S2", "kind": "sheet", "number": "A-2", "name": "Sheet 2", "size": "A3", "width_mm": 420.0, "height_mm": 297.0 }
            ],
            "items": [
                {
                    "sync_key": "revit/viewport/vp1",
                    "kind": "viewport",
                    "sheet_key": "revit/sheet/S1",
                    "view_key": "revit/floor_plan/L1",
                    "center_mm": [200.0, 150.0],
                    "scale": 100.0,
                    "detail_number": 3
                },
                {
                    "sync_key": "revit/viewport/vp2-dup",
                    "kind": "viewport",
                    "sheet_key": "revit/sheet/S2",
                    "view_key": "revit/floor_plan/L1",
                    "center_mm": [200.0, 150.0],
                    "scale": 100.0
                }
            ]
        }
    });

    let res = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    let vps: Vec<&Value> = res.project["elements"]
        .as_object()
        .unwrap()
        .values()
        .filter(|e| e["category"] == "viewport")
        .collect();
    assert_eq!(vps.len(), 1, "duplicate placement of Level 1 view must be skipped");
    assert!(
        vps[0].get("detail_number").is_none(),
        "detail_number on non-section viewport must be omitted for BIMCraft Model::check()"
    );
    assert_eq!(
        vps[0]["title_text"], "3 {View Name}",
        "floor_plan viewport must preserve detail_number=3 in title_text (#61)"
    );
    assert!(res
        .diagnostics
        .iter()
        .any(|d| d["code"] == "BIMCRAFT_DRAWING_UNSUPPORTED"));
}

#[test]
fn phase2b_base_annotation_symbol_and_titleblock_family_switch_clears_stale_params() {
    let mut base = sample_phase2b_project(None);
    // Add a type-scoped parameter to Generic Marker and an instance param to the base titleblock
    base["families"]["Generic Marker"]["parameters"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "name": "Fixed Diameter", "kind": "length", "instance": false, "value": 4.0 }));
    base["families"]["Standard Title Block"]["parameters"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "name": "Stamp Note", "kind": "text", "instance": true, "value": "" }));
    base["library"].as_object_mut().unwrap().insert(
        "999986".to_string(),
        json!({ "kind": "family-parameter", "name": "Standard Title Block: Stamp Note", "guid": "fp-tb-note-guid" }),
    );
    base["elements"]["100055"]["params"] = json!({ "fp-tb-note-guid": "Old Stamp" });

    // Switch SYM_PLAN_GUID from "Generic Marker" -> "Arrow Marker" with new param,
    // switch SYM_SHEET_GUID from "Generic Marker" -> "Empty Marker" with NO params,
    // switch SHEET1 titleblock from "Standard Title Block" -> "New Studio TB",
    // and try writing to type-scoped "Fixed Diameter" on an annotation staying on "Generic Marker".
    let ir = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "test:fam-switch" },
        "elements": [],
        "drawings": {
            "complete": false,
            "views": [
                {
                    "sync_key": format!("bimcraft/floor_plan/{LVL1_HEX}"),
                    "kind": "floor_plan",
                    "name": "Level 1",
                    "level": "Level 1",
                    "primary": true
                },
                {
                    "sync_key": format!("bimcraft/sheet/{SHEET1_HEX}"),
                    "kind": "sheet",
                    "number": "A-101",
                    "name": "Plans and Sections",
                    "size": "A1",
                    "orientation": "landscape",
                    "width_mm": 841.0,
                    "height_mm": 594.0,
                    "titleblock": { "family_name": "New Studio TB", "type_name": "A1" },
                    "parameters": { "Drawn By": "Designer A" }
                }
            ],
            "items": [
                {
                    "sync_key": format!("bimcraft/annotation_symbol/{}", SYM_PLAN_GUID.replace('-', "")),
                    "kind": "annotation_symbol",
                    "view_key": format!("bimcraft/floor_plan/{LVL1_HEX}"),
                    "family_name": "Arrow Marker",
                    "type_name": "Type B",
                    "at": [2000.0, 1000.0],
                    "angle_deg": 45.0,
                    "mirrored": true,
                    "parameters": { "Arrow Code": "A-9" }
                },
                {
                    "sync_key": format!("bimcraft/annotation_symbol/{}", SYM_SHEET_GUID.replace('-', "")),
                    "kind": "annotation_symbol",
                    "view_key": format!("bimcraft/sheet/{SHEET1_HEX}"),
                    "family_name": "Empty Marker",
                    "type_name": "Plain",
                    "at": [80.0, 60.0],
                    "angle_deg": 15.0,
                    "mirrored": false,
                    "parameters": {}
                },
                {
                    "sync_key": "revit/annotation_symbol/type-param-check",
                    "kind": "annotation_symbol",
                    "view_key": format!("bimcraft/floor_plan/{LVL1_HEX}"),
                    "family_name": "Generic Marker",
                    "type_name": "Circle 4mm",
                    "at": [500.0, 500.0],
                    "parameters": { "Fixed Diameter": 8.0, "Label Text": "OK" }
                }
            ]
        }
    });

    let res = convert_ir_to_bimc_project_with_diagnostics(&ir, Some(base), None).unwrap();
    let elems = &res.project["elements"];

    // 1. Switched symbol with new param has ONLY the new param GUID, not old "fp-sym-lbl-guid"
    let sym_plan_params = elems["100070"]["params"].as_object().unwrap();
    assert!(!sym_plan_params.contains_key("fp-sym-lbl-guid"));
    assert_eq!(sym_plan_params.len(), 1);

    // 2. Switched symbol with empty params has "params" completely removed
    assert!(elems["100071"].get("params").is_none());

    // 3. Switched titleblock annotation has old "params" cleared
    assert!(elems["100055"].get("params").is_none());

    // 4. Re-exporting must NOT leak "Generic Marker: Label Text" onto Arrow Marker or Empty Marker
    let re_ir = convert_bimc_project_with_drawings(
        &res.project, None, None, "internal", None, false, true, None,
    )
    .unwrap();
    let re_items = re_ir["drawings"]["items"].as_array().unwrap();
    let re_sym_plan = re_items
        .iter()
        .find(|i| i["sync_key"] == format!("bimcraft/annotation_symbol/{}", SYM_PLAN_GUID.replace('-', "")))
        .unwrap();
    assert_eq!(re_sym_plan["family_name"], "Arrow Marker");
    assert_eq!(re_sym_plan["parameters"], json!({ "Arrow Code": "A-9" }));

    let re_sym_sheet = re_items
        .iter()
        .find(|i| i["sync_key"] == format!("bimcraft/annotation_symbol/{}", SYM_SHEET_GUID.replace('-', "")))
        .unwrap();
    assert_eq!(re_sym_sheet["family_name"], "Empty Marker");
    assert_eq!(re_sym_sheet["parameters"], json!({}));

    // 5. Attempting to write type-scoped parameter emits warning diagnostic and skips it
    assert!(res.diagnostics.iter().any(|d| {
        d["code"] == "BIMCRAFT_DRAWING_SKIPPED"
            && d["metrics"]["parameter"] == "Fixed Diameter"
    }));
}

#[test]
fn phase2b_base_viewport_retarget_or_resheet_clears_invalid_or_colliding_detail_number_when_omitted()
{
    // Case A: base viewport 100062 (VP_SEC_GUID) has detail_number=1 on a section;
    // retargeting it to floor_plan with detail_number OMITTED must remove detail_number.
    let mut base_a = sample_phase2b_project(None);
    // Remove existing floor plan viewport so Level 1 is free to be placed by VP_SEC_GUID
    base_a["elements"].as_object_mut().unwrap().remove("100060");

    let ir_a = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "test:vp-retarget" },
        "elements": [],
        "drawings": {
            "complete": false,
            "views": [
                {
                    "sync_key": format!("bimcraft/floor_plan/{LVL1_HEX}"),
                    "kind": "floor_plan",
                    "name": "Level 1",
                    "level": "Level 1",
                    "primary": true
                },
                {
                    "sync_key": format!("bimcraft/sheet/{SHEET1_HEX}"),
                    "kind": "sheet",
                    "number": "A-101",
                    "name": "Plans and Sections",
                    "size": "A1",
                    "orientation": "landscape",
                    "width_mm": 841.0,
                    "height_mm": 594.0
                }
            ],
            "items": [
                {
                    "sync_key": format!("bimcraft/viewport/{}", VP_SEC_GUID.replace('-', "")),
                    "kind": "viewport",
                    "sheet_key": format!("bimcraft/sheet/{SHEET1_HEX}"),
                    "view_key": format!("bimcraft/floor_plan/{LVL1_HEX}"),
                    "center_mm": [240.0, 340.0],
                    "scale": 100.0
                }
            ]
        }
    });

    let res_a = convert_ir_to_bimc_project_with_diagnostics(&ir_a, Some(base_a), None).unwrap();
    assert!(
        res_a.project["elements"]["100062"].get("detail_number").is_none(),
        "stale detail_number must be removed when viewport switches from section to floor_plan with detail_number omitted"
    );
    assert!(res_a
        .diagnostics
        .iter()
        .any(|d| d["code"] == "DRAWING_TYPE_SIMPLIFIED"));

    // Case B: moving section viewport 100062 (detail_number=1) onto SHEET2 which already has a
    // section viewport with detail_number=1 while omitting detail_number must clear the collision.
    let mut base_b = sample_phase2b_project(None);
    let sec2_guid = "33333333-3333-4333-8333-333333333399";
    let vp_sec2_guid = "a1111111-1111-4111-8111-111111111199";
    base_b["elements"].as_object_mut().unwrap().insert(
        "100090".to_string(),
        json!({
            "guid": sec2_guid,
            "category": "section",
            "name": "Section B",
            "start": [0.0, 4000.0],
            "end": [6000.0, 4000.0],
            "depth": 4000.0
        }),
    );
    base_b["elements"].as_object_mut().unwrap().insert(
        "100091".to_string(),
        json!({
            "guid": vp_sec2_guid,
            "category": "viewport",
            "sheet": SHEET2_GUID,
            "view": sec2_guid,
            "at": [150.0, 200.0],
            "scale": 50.0,
            "detail_number": 1
        }),
    );

    let ir_b = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "test:vp-resheet" },
        "elements": [],
        "drawings": {
            "complete": false,
            "views": [
                {
                    "sync_key": format!("bimcraft/section/{SEC1_HEX}"),
                    "kind": "section",
                    "name": "Section A",
                    "line": { "start": [0.0, 2000.0], "end": [6000.0, 2000.0] }
                },
                {
                    "sync_key": format!("bimcraft/sheet/{SHEET2_HEX}"),
                    "kind": "sheet",
                    "number": "A-102",
                    "name": "Ceiling and Details",
                    "size": "A3",
                    "orientation": "portrait",
                    "width_mm": 297.0,
                    "height_mm": 420.0
                }
            ],
            "items": [
                {
                    "sync_key": format!("bimcraft/viewport/{}", VP_SEC_GUID.replace('-', "")),
                    "kind": "viewport",
                    "sheet_key": format!("bimcraft/sheet/{SHEET2_HEX}"),
                    "view_key": format!("bimcraft/section/{SEC1_HEX}"),
                    "center_mm": [150.0, 320.0],
                    "scale": 50.0
                }
            ]
        }
    });

    let res_b = convert_ir_to_bimc_project_with_diagnostics(&ir_b, Some(base_b), None).unwrap();
    assert!(
        res_b.project["elements"]["100062"].get("detail_number").is_none(),
        "colliding detail_number=1 must be cleared when viewport moves to a sheet that already uses 1"
    );
    assert_eq!(res_b.project["elements"]["100091"]["detail_number"], 1);
}

#[test]
fn phase2b_detail_named_like_materialized_ceiling_plan_keeps_all_view_names_unique() {
    let ir = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "revit:ceil-detail-name" },
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 }
        ],
        "drawings": {
            "complete": true,
            "views": [
                // Matches Level 1 defaults, so Pass 1 keeps it implicit until Pass 3 materializes it
                {
                    "sync_key": "revit/ceiling_plan/L1",
                    "kind": "ceiling_plan",
                    "name": "Level 1",
                    "level": "Level 1",
                    "primary": true
                },
                {
                    "sync_key": "revit/detail/D-ceil",
                    "kind": "detail",
                    "name": "Level 1 (Ceiling)",
                    "parent_view_key": "revit/ceiling_plan/L1",
                    "region": [[0.0, 0.0], [1000.0, 1000.0]],
                    "scale": 10.0
                }
            ],
            "items": []
        }
    });

    let res = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    assert_bimcraft_view_invariants(&res.project);

    let elems = res.project["elements"].as_object().unwrap();
    let ceil_pv = elems
        .values()
        .find(|e| e["category"] == "planview" && e["ceiling"] == true)
        .expect("materialized primary ceiling PlanView");
    let det = elems
        .values()
        .find(|e| e["category"] == "detail")
        .expect("detail view");
    assert_eq!(ceil_pv["name"], "Level 1 (Ceiling)");
    assert_ne!(
        det["name"], ceil_pv["name"],
        "detail view must be disambiguated against the materialized primary ceiling PlanView name"
    );
    assert_eq!(det["name"], "Level 1 (Ceiling) (2)");
}

#[test]
fn phase2b_revit_default_elevations_dash_number_and_duplicate_section_numbers_stay_valid() {
    let ir = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "revit:default-elevs" },
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 }
        ],
        "drawings": {
            "complete": true,
            "views": [
                {
                    "sync_key": "revit/elevation/east",
                    "kind": "elevation",
                    "name": "East",
                    "number": "-",
                    "line": { "start": [5000.0, 0.0], "end": [5000.0, 6000.0] },
                    "mark": [5500.0, 3000.0]
                },
                {
                    "sync_key": "revit/elevation/north",
                    "kind": "elevation",
                    "name": "North",
                    "number": "-",
                    "line": { "start": [6000.0, 6000.0], "end": [0.0, 6000.0] },
                    "mark": [3000.0, 6500.0]
                },
                {
                    "sync_key": "revit/elevation/south",
                    "kind": "elevation",
                    "name": "South",
                    "number": "---",
                    "line": { "start": [0.0, 0.0], "end": [6000.0, 0.0] },
                    "mark": [3000.0, -500.0]
                },
                {
                    "sync_key": "revit/elevation/west",
                    "kind": "elevation",
                    "name": "West",
                    "number": "-",
                    "line": { "start": [0.0, 6000.0], "end": [0.0, 0.0] },
                    "mark": [-500.0, 3000.0]
                },
                {
                    "sync_key": "revit/section/sec-a1",
                    "kind": "section",
                    "name": "Section A1",
                    "number": "A",
                    "line": { "start": [0.0, 2000.0], "end": [6000.0, 2000.0] }
                },
                {
                    "sync_key": "revit/section/sec-a2",
                    "kind": "section",
                    "name": "Section A2",
                    "number": "A",
                    "line": { "start": [0.0, 4000.0], "end": [6000.0, 4000.0] }
                }
            ],
            "items": []
        }
    });

    let res = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    assert_bimcraft_view_invariants(&res.project);

    let elems = res.project["elements"].as_object().unwrap();

    // All 4 default Revit elevations must omit placeholder "-" / "---" numbers
    let elevs: Vec<&Value> = elems
        .values()
        .filter(|e| e["category"] == "elevation")
        .collect();
    assert_eq!(elevs.len(), 4);
    for e in &elevs {
        assert!(
            e.get("number").is_none(),
            "placeholder dash number must be omitted on elevation '{}', got: {:?}",
            e["name"],
            e.get("number")
        );
    }

    // Two sections with colliding number "A": first keeps "A", second omits it with diagnostic
    let secs: Vec<&Value> = elems
        .values()
        .filter(|e| e["category"] == "section")
        .collect();
    assert_eq!(secs.len(), 2);
    let mut seen_sec_nums: HashSet<String> = HashSet::new();
    for s in &secs {
        if let Some(n) = s.get("number").and_then(Value::as_str) {
            assert!(!n.trim().is_empty());
            assert!(
                seen_sec_nums.insert(n.to_string()),
                "duplicate section number '{n}' violates BIMCraft Model::check()"
            );
        }
    }
    assert_eq!(seen_sec_nums.len(), 1);
    assert!(seen_sec_nums.contains("A"));
    assert!(res.diagnostics.iter().any(|d| {
        d["code"] == "BIMCRAFT_DRAWING_NUMBER_CONFLICT"
            && d["metrics"]["kind"] == "section"
            && d["metrics"]["number"] == "A"
    }));
}

#[test]
fn s5_s10_synthesized_titleblock_and_north_arrow_emit_real_geometry_and_stub_warn() {
    let ir = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "revit:stub-families" },
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 }
        ],
        "drawings": {
            "complete": true,
            "views": [
                { "sync_key": "revit/floor_plan/L1", "kind": "floor_plan", "name": "Level 1", "level": "Level 1", "primary": true },
                {
                    "sync_key": "revit/sheet/A101",
                    "kind": "sheet",
                    "number": "A-101",
                    "name": "Floor Plan & Elevations",
                    "size": "A3",
                    "width_mm": 420.0,
                    "height_mm": 297.0,
                    "titleblock": { "family_name": "A3 Metric Title Block", "type_name": "A3 Landscape" },
                    "parameters": {
                        "Drawn By": "Architect A",
                        "Checked By": "Reviewer B"
                    }
                },
                {
                    "sync_key": "revit/sheet/SMALL",
                    "kind": "sheet",
                    "number": "S-1",
                    "name": "Small Sheet",
                    "size": "Custom",
                    "width_mm": 120.0,
                    "height_mm": 100.0,
                    "titleblock": { "family_name": "Compact TB", "type_name": "Mini" }
                }
            ],
            "items": [
                {
                    "sync_key": "revit/sym/north-en",
                    "kind": "annotation_symbol",
                    "view_key": "revit/sheet/A101",
                    "family_name": "M_North Arrow 1",
                    "type_name": "Standard",
                    "at": [60.0, 250.0]
                },
                {
                    "sync_key": "revit/sym/north-ru",
                    "kind": "annotation_symbol",
                    "view_key": "revit/floor_plan/L1",
                    "family_name": "Стрелка Севера",
                    "type_name": "Default",
                    "at": [500.0, 500.0]
                },
                {
                    "sync_key": "revit/sym/generic",
                    "kind": "annotation_symbol",
                    "view_key": "revit/sheet/A101",
                    "family_name": "Custom Datum Marker",
                    "type_name": "Type 1",
                    "at": [100.0, 250.0]
                }
            ]
        }
    });

    let res = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    let fams = res.project["families"].as_object().unwrap();

    // 1. Starter Title Block has outer paper border, inner margin border, ISO box dividers,
    //    Drawn By / Checked By parameters, and labels for Sheet Number, Sheet Name, Scale, Drawn By, Checked By, Date.
    let tb = &fams["A3 Metric Title Block"];
    assert_eq!(tb["category"], "title_block");
    let tb_params = tb["parameters"].as_array().unwrap();
    assert!(tb_params.iter().any(|p| p["name"] == "Sheet Width"));
    assert!(tb_params.iter().any(|p| p["name"] == "Sheet Height"));
    assert!(tb_params.iter().any(|p| p["name"] == "Drawn By" && p["instance"] == true));
    assert!(tb_params.iter().any(|p| p["name"] == "Checked By" && p["instance"] == true));

    let tb_syms = tb["symbols"].as_array().unwrap();
    assert!(tb_syms.len() >= 18, "title block must include borders, dividers, captions, and dynamic labels");
    let label_params: HashSet<String> = tb_syms
        .iter()
        .filter_map(|s| s.get("text")?.get("parts")?.as_array())
        .flatten()
        .filter_map(|p| p.get("parameter").and_then(Value::as_str).map(str::to_string))
        .collect();
    for expected in ["Sheet Number", "Sheet Name", "Scale", "Drawn By", "Checked By", "Sheet Issue Date"] {
        assert!(
            label_params.contains(expected),
            "title block missing label for '{expected}'; found {label_params:?}"
        );
    }

    // Small sheet title block still synthesizes cleanly without error
    assert!(fams.contains_key("Compact TB"));

    // 2. North Arrow (EN & RU) has full circle arc (0..360), crosshairs, fill arrow, and "N" text
    for fam_name in ["M_North Arrow 1", "Стрелка Севера"] {
        let na = &fams[fam_name];
        assert_eq!(na["category"], "annotation");
        let syms = na["symbols"].as_array().unwrap();
        assert!(syms.iter().any(|s| s.get("arc").is_some()), "{fam_name} needs compass ring arc");
        assert!(syms.iter().any(|s| s.get("fill").is_some()), "{fam_name} needs filled directional pointer");
        assert!(
            syms.iter().any(|s| s.get("text").and_then(|t| t.get("value")).and_then(Value::as_str) == Some("N")),
            "{fam_name} needs 'N' label"
        );
    }

    // 3. Explicit BIMCRAFT_DRAWING_STUB_FAMILY warnings emitted for every synthesized family
    let stub_warns: Vec<&Value> = res
        .diagnostics
        .iter()
        .filter(|d| d["code"] == "BIMCRAFT_DRAWING_STUB_FAMILY" && d["level"] == "warn")
        .collect();
    assert_eq!(stub_warns.len(), 5, "2 title blocks + 3 annotation symbols must emit stub warnings");
    assert!(stub_warns.iter().any(|d| d["metrics"]["family_name"] == "M_North Arrow 1" && d["metrics"]["preset"] == "north_arrow"));
    assert!(stub_warns.iter().any(|d| d["metrics"]["family_name"] == "Custom Datum Marker" && d["metrics"]["preset"] == "generic_crosshair"));
}

#[test]
fn p4_suppresses_redundant_room_tag_while_preserving_leader_and_custom_field_tags() {
    let ir = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "revit:room-tags-p4" },
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            { "sync_key": "room/living", "kind": "room", "level": "Level 1", "name": "LIVING", "number": "101", "location": [2500.0, 2000.0, 0.0] }
        ],
        "drawings": {
            "complete": true,
            "views": [
                { "sync_key": "revit/floor_plan/L1", "kind": "floor_plan", "name": "Level 1", "level": "Level 1", "primary": true }
            ],
            "items": [
                {
                    "sync_key": "revit/tag/room-default",
                    "kind": "tag",
                    "view_key": "revit/floor_plan/L1",
                    "target_key": "room/living",
                    "at": [2500.0, 2000.0],
                    "host_center": [2500.0, 2000.0],
                    "leader": false,
                    "field": "Name"
                },
                {
                    "sync_key": "revit/tag/room-leader",
                    "kind": "tag",
                    "view_key": "revit/floor_plan/L1",
                    "target_key": "room/living",
                    "at": [3500.0, 2800.0],
                    "host_center": [2500.0, 2000.0],
                    "leader": true,
                    "field": "Name"
                },
                {
                    "sync_key": "revit/tag/room-custom",
                    "kind": "tag",
                    "view_key": "revit/floor_plan/L1",
                    "target_key": "room/living",
                    "at": [2500.0, 1700.0],
                    "host_center": [2500.0, 2000.0],
                    "leader": false,
                    "field": "Department"
                }
            ]
        }
    });

    let res = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    let tags: Vec<&Value> = res.project["elements"]
        .as_object()
        .unwrap()
        .values()
        .filter(|e| e["category"] == "tag")
        .collect();
    assert_eq!(tags.len(), 2, "redundant non-leader Name room tag suppressed; leader & custom-field tags kept");
    assert!(tags.iter().any(|t| t["leader"] == true));
    assert!(tags.iter().any(|t| t["label"] == "Department"));
    assert!(
        res.diagnostics.iter().any(|d| d["code"] == "BIMCRAFT_ROOM_TAG_REDUNDANT" && d["metrics"]["sync_key"] == "revit/tag/room-default"),
        "must emit BIMCRAFT_ROOM_TAG_REDUNDANT diagnostic"
    );
}

#[test]
fn s7_s8_elevation_and_detail_viewports_backfill_view_number_and_title_text_with_warn() {
    let ir = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "revit:s7-s8" },
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 }
        ],
        "drawings": {
            "complete": true,
            "views": [
                { "sync_key": "revit/floor_plan/L1", "kind": "floor_plan", "name": "Level 1", "level": "Level 1", "primary": true },
                {
                    "sync_key": "revit/elevation/south",
                    "kind": "elevation",
                    "name": "South Elevation",
                    "number": "-",
                    "line": { "start": [0.0, -1000.0], "end": [6000.0, -1000.0] },
                    "mark": [3000.0, -1500.0]
                },
                {
                    "sync_key": "revit/detail/door-1",
                    "kind": "detail",
                    "name": "DOOR DETAIL 1",
                    "number": null,
                    "parent_view_key": "revit/floor_plan/L1",
                    "region": [[1000.0, -500.0], [2500.0, 1000.0]],
                    "scale": 10.0
                },
                {
                    "sync_key": "revit/sheet/A101",
                    "kind": "sheet",
                    "number": "A-101",
                    "name": "Plans & Details",
                    "size": "A3",
                    "width_mm": 420.0,
                    "height_mm": 297.0
                }
            ],
            "items": [
                {
                    "sync_key": "revit/vp/elev",
                    "kind": "viewport",
                    "sheet_key": "revit/sheet/A101",
                    "view_key": "revit/elevation/south",
                    "center_mm": [120.0, 180.0],
                    "scale": 100.0,
                    "detail_number": 3
                },
                {
                    "sync_key": "revit/vp/detail",
                    "kind": "viewport",
                    "sheet_key": "revit/sheet/A101",
                    "view_key": "revit/detail/door-1",
                    "center_mm": [300.0, 180.0],
                    "scale": 10.0,
                    "detail_number": 4
                }
            ]
        }
    });

    let res = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    assert_bimcraft_view_invariants(&res.project);
    let elems = res.project["elements"].as_object().unwrap();

    let elev = elems.values().find(|e| e["category"] == "elevation").unwrap();
    assert_eq!(elev["number"], "3", "Elevation.number must be backfilled from viewport detail_number");

    let det = elems.values().find(|e| e["category"] == "detail").unwrap();
    assert_eq!(det["number"], "4", "DetailView.number must be backfilled from viewport detail_number");

    let vp_elev = elems
        .values()
        .find(|e| e["category"] == "viewport" && e["view"] == elev["guid"])
        .unwrap();
    assert!(vp_elev.get("detail_number").is_none(), "Viewport.detail_number forbidden on elevation by Model::check()");
    assert_eq!(vp_elev["title_text"], "3 {View Name}");

    let vp_det = elems
        .values()
        .find(|e| e["category"] == "viewport" && e["view"] == det["guid"])
        .unwrap();
    assert!(vp_det.get("detail_number").is_none(), "Viewport.detail_number forbidden on detail by Model::check()");
    assert_eq!(vp_det["title_text"], "4 {View Name}");

    let warns: Vec<&Value> = res
        .diagnostics
        .iter()
        .filter(|d| {
            d["code"] == "DRAWING_TYPE_SIMPLIFIED"
                && d["level"] == "warn"
                && d["metrics"]["bimcraft_limitation"] == "viewport_detail_number_section_only"
        })
        .collect();
    assert_eq!(warns.len(), 2, "elevation & detail viewports must emit warn diagnostic explaining BIMCraft limitation");
}

#[test]
fn pr50_review_rotated_site_transforms_hinge_side_vector_and_bbox_mm_axis() {
    for rotation_deg in [90.0_f64, 180.0_f64] {
        let ir = json!({
            "schema_version": "0.4",
            "units": "mm",
            "coord_system": {
                "origin": "project_base",
                "offset": [0.0, 0.0, 0.0],
                "rotation_deg": rotation_deg
            },
            "source": { "id": "revit:rotated-hinge-bbox" },
            "extensions": {
                "bimcraft_coordinates": { "base": [5000.0, 8000.0, 0.0], "survey": [0.0, 0.0, 0.0] }
            },
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
                {
                    "sync_key": "wall/south",
                    "kind": "wall",
                    "level": "Level 1",
                    "type_name": "Ext 200",
                    "height": 3000.0,
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [9000.0, 0.0, 0.0] }
                },
                {
                    "sync_key": "door/hinge-vec-start",
                    "kind": "family_instance",
                    "category": "OST_Doors",
                    "family_name": "Single-Flush",
                    "type_name": "0915 x 2134mm",
                    "host_sync_key": "wall/south",
                    "level": "Level 1",
                    "location": [2000.0, 0.0, 0.0],
                    "facing": [0.0, 1.0, 0.0],
                    "hand": [1.0, 0.0, 0.0],
                    "extensions": { "hinge_side": [-1.0, 0.0, 0.0] }
                },
                {
                    "sync_key": "door/hinge-vec-end",
                    "kind": "family_instance",
                    "category": "OST_Doors",
                    "family_name": "Single-Flush",
                    "type_name": "0915 x 2134mm",
                    "host_sync_key": "wall/south",
                    "level": "Level 1",
                    "location": [4500.0, 0.0, 0.0],
                    "facing": [0.0, 1.0, 0.0],
                    "hand": [-1.0, 0.0, 0.0],
                    "extensions": { "hinge_side": [1.0, 0.0, 0.0] }
                },
                {
                    "sync_key": "win/bbox-rotated",
                    "kind": "family_instance",
                    "category": "OST_Windows",
                    "family_name": "Fixed Window",
                    "type_name": "Special Glazing",
                    "host_sync_key": "wall/south",
                    "level": "Level 1",
                    "location": [7000.0, 0.0, 900.0],
                    "sill_height": 900.0,
                    "bbox_mm": [[6575.0, -100.0, 900.0], [7425.0, 100.0, 2100.0]]
                }
            ]
        });

        let res = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
        let elems = res.project["elements"].as_object().unwrap();

        let d_start = elems
            .values()
            .find(|e| e["category"] == "door" && (e["offset"].as_f64().unwrap() - 2000.0).abs() < 1.0)
            .expect("door at 2000 written");
        assert_eq!(
            d_start["flip_hand"], false,
            "rot={rotation_deg}: vector extensions.hinge_side=[-1,0,0] must rotate with wall -> flip_hand=false"
        );

        let d_end = elems
            .values()
            .find(|e| e["category"] == "door" && (e["offset"].as_f64().unwrap() - 4500.0).abs() < 1.0)
            .expect("door at 4500 written");
        assert_eq!(
            d_end["flip_hand"], true,
            "rot={rotation_deg}: vector extensions.hinge_side=[1,0,0] must rotate with wall -> flip_hand=true"
        );

        let win_ty = &res.project["types"]["window"]["Special Glazing"];
        assert!(
            (win_ty["width"].as_f64().unwrap() - 850.0).abs() < 1e-6,
            "rot={rotation_deg}: bbox_mm width must pick dx=850 along unrotated wall, not wall thickness dy=200; got {}",
            win_ty["width"]
        );
        assert!(
            (win_ty["height"].as_f64().unwrap() - 1200.0).abs() < 1e-6,
            "rot={rotation_deg}: bbox_mm height must be dz=1200; got {}",
            win_ty["height"]
        );
        assert!(
            !res.diagnostics.iter().any(|d| d["code"] == "BIMCRAFT_OPENING_DIMS_FALLBACK"),
            "rot={rotation_deg}: bbox_mm should resolve without fallback warning"
        );
    }
}

#[test]
fn s5_titleblock_populates_project_info_drawn_checked_and_issue_date() {
    // S5 regression test:
    // 1. `project_info` populates `project.name` (instead of `source.id`) and writes the singleton
    //    `category: "project"` element with `number`, `client`, etc. so BIMCraft renders
    //    `Project Name` and `Project Number` in the starter ISO title block.
    // 2. Both English (`Drawn By`, `Checked By`, `Sheet Issue Date`) and localized Russian
    //    (`Чертил`, `Проверил`, `Дата утверждения листа`) sheet parameters populate
    //    BIMCraft's sheet-scoped project parameters, `sheet.params`, and `sheet.fields["DATE"]`.
    let ir = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "revit:verify_v3_enu" },
        "project_info": {
            "parameters": {
                "Project Name": "Office Pavilion",
                "Project Number": "PRJ-2026-07",
                "Client Name": "City Corp",
                "Project Status": "Schematic"
            }
        },
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 }
        ],
        "drawings": {
            "views": [
                {
                    "sync_key": "revit/sheet/A101",
                    "kind": "sheet",
                    "number": "A101",
                    "name": "Ground Floor Plan",
                    "width_mm": 420.0,
                    "height_mm": 297.0,
                    "titleblock": { "family_name": "A3 Metric Title Block", "type_name": "A3" },
                    "parameters": {
                        "Drawn By": "Architect A",
                        "Checked By": "Reviewer B",
                        "Sheet Issue Date": "2026-06-15"
                    }
                },
                {
                    "sync_key": "revit/sheet/A102",
                    "kind": "sheet",
                    "number": "A102",
                    "name": "План этажа",
                    "width_mm": 420.0,
                    "height_mm": 297.0,
                    "titleblock": { "family_name": "A3 Metric Title Block", "type_name": "A3" },
                    "parameters": {
                        "Чертил": "Author C",
                        "Проверил": "Reviewer D",
                        "Дата утверждения листа": "2026-07-01"
                    }
                }
            ],
            "items": []
        }
    });

    let res = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    let proj = &res.project;

    // Project Name comes from project_info (NOT source.id "revit:verify_v3_enu")
    assert_eq!(proj["name"], "Office Pavilion");

    // Singleton ProjectInfo element (`category: "project"`) holds Project Number & Client Name
    let elems = proj["elements"].as_object().unwrap();
    let proj_infos: Vec<&Value> = elems
        .values()
        .filter(|e| e["category"] == "project")
        .collect();
    assert_eq!(proj_infos.len(), 1, "must emit exactly one project info element");
    assert_eq!(proj_infos[0]["number"], "PRJ-2026-07");
    assert_eq!(proj_infos[0]["client"], "City Corp");
    assert_eq!(proj_infos[0]["status"], "Schematic");

    // `Drawn By` and `Checked By` are registered as sheet-scoped project parameters
    let pdefs = proj["parameters"].as_object().unwrap();
    for pname in ["Drawn By", "Checked By"] {
        let cats = pdefs[pname]["categories"].as_array().unwrap();
        assert!(
            cats.iter().any(|c| c == "sheet"),
            "parameter '{pname}' must target 'sheet' category so BIMCraft title_block::values_on binds it"
        );
    }

    // Resolve parameter GUIDs from library
    let lib = proj["library"].as_object().unwrap();
    let param_guid = |want_name: &str| -> String {
        lib.values()
            .find(|e| e["kind"] == "parameter" && e["name"] == want_name)
            .and_then(|e| e["guid"].as_str())
            .unwrap_or_else(|| panic!("missing library parameter entry for '{want_name}'"))
            .to_string()
    };
    let drawn_guid = param_guid("Drawn By");
    let checked_guid = param_guid("Checked By");

    let sh_en = elems
        .values()
        .find(|e| e["category"] == "sheet" && e["number"] == "A101")
        .expect("sheet A101");
    assert_eq!(sh_en["params"][&drawn_guid], "Architect A");
    assert_eq!(sh_en["params"][&checked_guid], "Reviewer B");
    assert_eq!(sh_en["fields"]["DATE"], "2026-06-15");

    let sh_ru = elems
        .values()
        .find(|e| e["category"] == "sheet" && e["number"] == "A102")
        .expect("sheet A102");
    assert_eq!(sh_ru["params"][&drawn_guid], "Author C");
    assert_eq!(sh_ru["params"][&checked_guid], "Reviewer D");
    assert_eq!(sh_ru["fields"]["DATE"], "2026-07-01");
}

#[test]
fn s5_base_titleblock_param_binding_validates_scope_kind_and_roundtrips() {
    // PR #52 review Finding 3:
    // - `--base` titleblock-scoped parameters must validate `scope == "instance"` on the project
    //   parameter, `instance == true` on the titleblock family parameter, and `kind` compatibility,
    //   emitting `BIMCRAFT_DRAWING_SKIPPED` on mismatch.
    // - Updating a `titleblock`-only parameter removes any stale `sheet.params` value; updating a
    //   dual `["titleblock", "sheet"]` parameter keeps `sheet.params` in sync so round-trip
    //   `extract_sheet` reads back the updated values rather than stale ones.
    let base = json!({
        "format": 22,
        "name": "Office Base",
        "uid": 95203,
        "next_id": 100100,
        "units": "mm",
        "materials": {},
        "types": {
            "wall": {}, "floor": {}, "door": {}, "window": {},
            "column": {}, "roof": {}, "ceiling": {}, "railing": {}, "toposolid": {}
        },
        "parameters": {
            "Drawn By": { "kind": "text", "scope": "instance", "categories": ["titleblock"] },
            "Checked By": { "kind": "text", "scope": "instance", "categories": ["titleblock", "sheet"] },
            "TB Code": { "kind": "integer", "scope": "instance", "categories": ["titleblock"] },
            "Fixed Stamp": { "kind": "text", "scope": "instance", "categories": ["titleblock"] },
            "Type Scoped": { "kind": "text", "scope": "type", "categories": ["titleblock"] }
        },
        "families": {
            "Office TB": {
                "category": "title_block",
                "parameters": [
                    { "name": "Sheet Width", "kind": "length", "value": 420.0 },
                    { "name": "Sheet Height", "kind": "length", "value": 297.0 },
                    { "name": "Drawn By", "kind": "text", "instance": true, "value": "" },
                    { "name": "Checked By", "kind": "text", "instance": true, "value": "" },
                    { "name": "TB Code", "kind": "integer", "instance": true, "value": 0 },
                    { "name": "Fixed Stamp", "kind": "text", "instance": false, "value": "ISSUED" },
                    { "name": "Type Scoped", "kind": "text", "instance": true, "value": "" }
                ],
                "types": { "A3": { "Sheet Width": 420.0, "Sheet Height": 297.0 } },
                "symbols": []
            }
        },
        "library": {
            "1": { "kind": "family", "name": "Office TB", "guid": "fam-tb" },
            "2": { "kind": "family-type", "name": "Office TB: A3", "guid": "ft-tb-a3" },
            "3": { "kind": "parameter", "name": "Drawn By", "guid": "p-drawn" },
            "4": { "kind": "parameter", "name": "Checked By", "guid": "p-checked" },
            "5": { "kind": "family-parameter", "name": "Office TB: Drawn By", "guid": "fp-drawn" },
            "6": { "kind": "family-parameter", "name": "Office TB: Checked By", "guid": "fp-checked" }
        },
        "elements": {
            "10": { "guid": "11111111-1111-5111-8111-111111111110", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "20": {
                "guid": "11111111-1111-5111-8111-111111111120",
                "category": "sheet",
                "number": "A101",
                "name": "Ground Floor",
                "size": "A3",
                "params": {
                    "p-checked": "Stale Checked"
                }
            },
            "21": {
                "guid": "11111111-1111-5111-8111-111111111121",
                "category": "annotation",
                "view": "11111111-1111-5111-8111-111111111120",
                "family": "fam-tb",
                "type": "ft-tb-a3",
                "at": [0.0, 0.0],
                "params": {
                    "fp-drawn": "Stale Drawn",
                    "fp-checked": "Stale Checked"
                }
            }
        }
    });

    let mut base_sidecar = DrawingSidecar::default();
    base_sidecar.upsert(
        "revit/sheet/A101".to_string(),
        "sheet".to_string(),
        "11111111-1111-5111-8111-111111111120".to_string(),
        None,
        None,
    );

    let ir = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "revit:tb-base-binding" },
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 }
        ],
        "drawings": {
            "views": [
                {
                    "sync_key": "revit/sheet/A101",
                    "kind": "sheet",
                    "number": "A101",
                    "name": "Ground Floor",
                    "width_mm": 420.0,
                    "height_mm": 297.0,
                    "titleblock": { "family_name": "Office TB", "type_name": "A3" },
                    "parameters": {
                        "Drawn By": "New Architect",
                        "Checked By": "New Reviewer",
                        "TB Code": "not-an-integer",
                        "Fixed Stamp": "Should Skip Type Param",
                        "Type Scoped": "Should Skip Project Scope"
                    }
                }
            ],
            "items": []
        }
    });

    let res = convert_ir_to_bimc_project_with_options(
        &ir,
        Some(base),
        None,
        BimcWriteOptions {
            base_sidecar: Some(base_sidecar),
            prune_drawings: false,
        },
    )
    .unwrap();

    let elems = res.project["elements"].as_object().unwrap();
    let sheet_el = &elems["20"];
    let tb_el = &elems["21"];

    // 1. Valid titleblock instance params updated on tb_el; stale sheet.params cleaned/synced
    assert_eq!(tb_el["params"]["fp-drawn"], "New Architect");
    assert_eq!(tb_el["params"]["fp-checked"], "New Reviewer");
    assert!(
        sheet_el["params"].get("p-drawn").is_none(),
        "titleblock-only stale sheet param must be removed: {:?}",
        sheet_el["params"]
    );
    assert_eq!(
        sheet_el["params"]["p-checked"], "New Reviewer",
        "dual titleblock+sheet param must stay synced on sheet.params"
    );

    // 2. Invalid scope/kind params must NOT be written and must emit BIMCRAFT_DRAWING_SKIPPED
    assert_eq!(
        tb_el["params"].as_object().unwrap().len(),
        2,
        "invalid scope/kind params must not be written to tb_el.params: {:?}",
        tb_el["params"]
    );
    let skipped: Vec<&Value> = res
        .diagnostics
        .iter()
        .filter(|d| d["code"] == "BIMCRAFT_DRAWING_SKIPPED")
        .collect();
    for bad_param in ["TB Code", "Fixed Stamp", "Type Scoped"] {
        assert!(
            skipped.iter().any(|d| d["metrics"]["parameter"] == bad_param),
            "expected BIMCRAFT_DRAWING_SKIPPED for '{bad_param}'; got {skipped:#?}"
        );
    }

    // 3. Round-trip read back through convert_bimc_project_with_drawings must report updated values
    let read_ir = convert_bimc_project_with_drawings(
        &res.project,
        None,
        None,
        "origin",
        None,
        false,
        true,
        res.sidecar.as_ref(),
    )
    .unwrap();
    let views = read_ir["drawings"]["views"].as_array().unwrap();
    let rt_sheet = views
        .iter()
        .find(|v| v["kind"] == "sheet" && v["number"] == "A101")
        .expect("roundtrip sheet A101");
    assert_eq!(rt_sheet["parameters"]["Drawn By"], "New Architect");
    assert_eq!(rt_sheet["parameters"]["Checked By"], "New Reviewer");
}

#[test]
fn native_drafting_view_items_viewport_and_roundtrip_invariant_under_coord_system() {
    let ir = json!({
        "schema_version": "0.4",
        "units": "mm",
        "coord_system": {
            "origin": "project_base",
            "offset": [500.0, -300.0, 200.0],
            "rotation_deg": 90.0
        },
        "source": { "id": "revit:drafting-native" },
        "extensions": {
            "bimcraft_coordinates": { "base": [10000.0, 20000.0, 1500.0], "survey": [0.0, 0.0, 0.0] }
        },
        "annotation_types": [
            { "kind": "text", "name": "Note 2.5", "font": "Arial", "size_mm": 2.5 },
            { "kind": "line_style", "name": "Detail Thin", "pen": 2, "color_rgb": [0, 0, 0] },
            { "kind": "filled_region", "name": "Insulation Solid", "masking": true, "foreground_color_rgb": [180, 180, 180] }
        ],
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 }
        ],
        "drawings": {
            "complete": true,
            "views": [
                {
                    "sync_key": "revit/drafting/D-01",
                    "kind": "drafting",
                    "name": "Typical Parapet Detail",
                    "scale": 10.0,
                    "extensions": {
                        "crop": [[-200.0, -100.0], [1400.0, 1100.0]],
                        "number": "-"
                    }
                },
                {
                    "sync_key": "revit/sheet/A-501",
                    "kind": "sheet",
                    "number": "A-501",
                    "name": "Construction Details",
                    "size": "A3",
                    "width_mm": 420.0,
                    "height_mm": 297.0
                }
            ],
            "items": [
                {
                    "sync_key": "revit/text_note/draft-1",
                    "kind": "text_note",
                    "view_key": "revit/drafting/D-01",
                    "at": [250.0, 820.0],
                    "text": "Waterproofing membrane",
                    "type_name": "Note 2.5",
                    "angle_deg": 15.0
                },
                {
                    "sync_key": "revit/detail_line/draft-bot",
                    "kind": "detail_line",
                    "view_key": "revit/drafting/D-01",
                    "style": "Detail Thin",
                    "curves": [
                        { "type": "line", "start": [0.0, 0.0], "end": [1000.0, 0.0] }
                    ]
                },
                {
                    "sync_key": "revit/detail_line/draft-top",
                    "kind": "detail_line",
                    "view_key": "revit/drafting/D-01",
                    "style": "Detail Thin",
                    "curves": [
                        { "type": "line", "start": [0.0, 600.0], "end": [1000.0, 600.0] }
                    ]
                },
                {
                    "sync_key": "revit/revision_cloud/draft-cloud",
                    "kind": "revision_cloud",
                    "view_key": "revit/drafting/D-01",
                    "style": "Detail Thin",
                    "arc_length": 150.0,
                    "revision": "Rev A",
                    "curves": [
                        { "type": "line", "start": [100.0, 100.0], "end": [400.0, 100.0] },
                        { "type": "line", "start": [400.0, 100.0], "end": [400.0, 300.0] },
                        { "type": "line", "start": [400.0, 300.0], "end": [100.0, 300.0] },
                        { "type": "line", "start": [100.0, 300.0], "end": [100.0, 100.0] }
                    ]
                },
                {
                    "sync_key": "revit/filled_region/draft-reg",
                    "kind": "filled_region",
                    "view_key": "revit/drafting/D-01",
                    "type_name": "Insulation Solid",
                    "boundary_style": "Detail Thin",
                    "loops": [[
                        { "type": "line", "start": [0.0, 0.0], "end": [1000.0, 0.0] },
                        { "type": "line", "start": [1000.0, 0.0], "end": [1000.0, 600.0] },
                        { "type": "line", "start": [1000.0, 600.0], "end": [0.0, 600.0] },
                        { "type": "line", "start": [0.0, 600.0], "end": [0.0, 0.0] }
                    ]]
                },
                {
                    "sync_key": "revit/sym/draft-sym",
                    "kind": "annotation_symbol",
                    "view_key": "revit/drafting/D-01",
                    "family_name": "Detail Marker",
                    "type_name": "Standard",
                    "at": [500.0, 300.0],
                    "angle_deg": 30.0
                },
                {
                    "sync_key": "revit/dim/draft-h",
                    "kind": "dimension",
                    "view_key": "revit/drafting/D-01",
                    "dim_kind": "aligned",
                    "refs": [
                        { "target_key": "revit/detail_line/draft-bot", "anchor": { "face": "centre" }, "hint": { "line": [[0.0, 0.0], [1000.0, 0.0]] } },
                        { "target_key": "revit/detail_line/draft-top", "anchor": { "face": "centre" }, "hint": { "line": [[0.0, 600.0], [1000.0, 600.0]] } }
                    ],
                    "line_at": [1150.0, 300.0]
                },
                {
                    "sync_key": "revit/viewport/vp-draft",
                    "kind": "viewport",
                    "sheet_key": "revit/sheet/A-501",
                    "view_key": "revit/drafting/D-01",
                    "center_mm": [210.0, 150.0],
                    "scale": 10.0,
                    "detail_number": 5
                }
            ]
        }
    });

    let res = convert_ir_to_bimc_project_with_options(
        &ir,
        None,
        None,
        BimcWriteOptions::default(),
    )
    .unwrap();

    // Zero BIMCRAFT_DRAWING_UNSUPPORTED diagnostics!
    assert!(
        !res.diagnostics
            .iter()
            .any(|d| d["code"] == "BIMCRAFT_DRAWING_UNSUPPORTED"),
        "unexpected unsupported diagnostics: {:?}",
        res.diagnostics
    );
    // Viewport detail_number on drafting view emits DRAWING_TYPE_SIMPLIFIED warning
    assert!(
        res.diagnostics
            .iter()
            .any(|d| d["code"] == "DRAWING_TYPE_SIMPLIFIED"
                && d["metrics"]["target_category"] == "drafting"),
        "expected DRAWING_TYPE_SIMPLIFIED for drafting viewport detail_number: {:?}",
        res.diagnostics
    );

    let elems = res.project["elements"].as_object().unwrap();
    let draft_el = elems
        .values()
        .find(|e| e["category"] == "drafting")
        .expect("native drafting view element");
    let draft_guid = draft_el["guid"].as_str().unwrap();
    assert_eq!(draft_el["name"], "Typical Parapet Detail");
    assert!((draft_el["scale"].as_f64().unwrap() - 10.0).abs() < 1e-6);
    // Crop NOT shifted/rotated by coord_system
    assert_eq!(draft_el["crop"], json!([[-200.0, -100.0], [1400.0, 1100.0]]));
    // "-" was sanitized away, then viewport detail_number=5 backfilled drafting.number="5"
    assert_eq!(draft_el["number"], "5");

    // Note NOT shifted/rotated
    let note_el = elems
        .values()
        .find(|e| e["category"] == "text")
        .expect("drafting note");
    assert_eq!(note_el["view"], draft_guid);
    assert_eq!(note_el["at"], json!([250.0, 820.0]));
    assert!((note_el["angle"].as_f64().unwrap() - 15.0).abs() < 1e-6);

    // Detail line NOT shifted/rotated
    let bot_line = elems
        .values()
        .find(|e| {
            e["category"] == "line"
                && e.get("cloud").is_none()
                && e["start"] == json!([0.0, 0.0])
                && e["end"] == json!([1000.0, 0.0])
        })
        .expect("unshifted drafting bottom line");
    assert_eq!(bot_line["view"], draft_guid);

    // Filled region NOT shifted/rotated
    let reg_el = elems
        .values()
        .find(|e| e["category"] == "region")
        .expect("drafting filled region");
    assert_eq!(reg_el["view"], draft_guid);
    assert_eq!(reg_el["sketch"][0]["start"], json!([0.0, 0.0]));
    assert_eq!(reg_el["sketch"][0]["end"], json!([1000.0, 0.0]));

    // Annotation symbol NOT shifted/rotated
    let sym_el = elems
        .values()
        .find(|e| e["category"] == "annotation")
        .expect("drafting annotation symbol");
    assert_eq!(sym_el["view"], draft_guid);
    assert_eq!(sym_el["at"], json!([500.0, 300.0]));
    assert!((sym_el["angle"].as_f64().unwrap() - 30.0).abs() < 1e-6);

    // Dimension anchored with level == view == drafting_guid, unshifted
    let dim_el = elems
        .values()
        .find(|e| e["category"] == "dimension")
        .expect("drafting dimension");
    assert_eq!(dim_el["level"], draft_guid);
    assert_eq!(dim_el["view"], draft_guid);
    assert_eq!(dim_el["at"], json!([1150.0, 300.0]));

    // Viewport targeting drafting view on sheet, detail_number omitted & title_text populated
    let vp_el = elems
        .values()
        .find(|e| e["category"] == "viewport")
        .expect("drafting viewport");
    assert_eq!(vp_el["view"], draft_guid);
    assert!(vp_el.get("detail_number").is_none());
    assert_eq!(vp_el["title_text"], "5 {View Name}");

    // Round-trip read back with non-zero origin_shift ("project_base"): drafting coords stay local!
    let read_ir = convert_bimc_project_with_drawings(
        &res.project,
        None,
        None,
        "project_base",
        None,
        false,
        true,
        res.sidecar.as_ref(),
    )
    .unwrap();
    assert_eq!(read_ir["drawings"]["complete"], true);

    let read_diags = read_ir
        .get("diagnostics")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    assert!(
        !read_diags.iter().any(|d| {
            matches!(
                d["code"].as_str(),
                Some("BIMCRAFT_DRAWING_UNSUPPORTED" | "BIMCRAFT_UNSUPPORTED_3D_CATEGORY")
            )
        }),
        "unexpected read diagnostics: {read_diags:?}"
    );

    let rt_views = read_ir["drawings"]["views"].as_array().unwrap();
    let rt_draft = rt_views
        .iter()
        .find(|v| v["kind"] == "drafting")
        .expect("round-tripped drafting view");
    assert_eq!(rt_draft["sync_key"], "revit/drafting/D-01");
    assert_eq!(rt_draft["name"], "Typical Parapet Detail");
    assert!((rt_draft["scale"].as_f64().unwrap() - 10.0).abs() < 1e-6);
    assert_eq!(
        rt_draft["extensions"]["crop"],
        json!([[-200.0, -100.0], [1400.0, 1100.0]])
    );
    assert_eq!(rt_draft["extensions"]["number"], "5");
    // No non-schema top-level properties on drafting view
    assert!(rt_draft.get("crop").is_none());
    assert!(rt_draft.get("number").is_none());

    let rt_items = read_ir["drawings"]["items"].as_array().unwrap();
    let rt_note = rt_items
        .iter()
        .find(|i| i["kind"] == "text_note")
        .expect("rt note");
    assert_eq!(rt_note["view_key"], "revit/drafting/D-01");
    assert_eq!(rt_note["at"], json!([250.0, 820.0]));

    let rt_dim = rt_items
        .iter()
        .find(|i| i["kind"] == "dimension")
        .expect("rt dim");
    assert_eq!(rt_dim["view_key"], "revit/drafting/D-01");
    assert_eq!(rt_dim["line_at"], json!([1150.0, 300.0]));
    let measured = rt_dim["measured"].as_array().unwrap();
    assert_eq!(measured.len(), 1);
    assert!((measured[0].as_f64().unwrap() - 600.0).abs() < 1e-3);

    let rt_vp = rt_items
        .iter()
        .find(|i| i["kind"] == "viewport")
        .expect("rt vp");
    assert_eq!(rt_vp["view_key"], "revit/drafting/D-01");
    assert_eq!(rt_vp["sheet_key"], "revit/sheet/A-501");

    // Also verify fresh read without sidecar produces canonical bimcraft/drafting/<32hex> key
    let bare_ir = convert_bimc_project_with_drawings(
        &res.project,
        None,
        None,
        "internal",
        None,
        false,
        true,
        None,
    )
    .unwrap();
    let bare_draft = bare_ir["drawings"]["views"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["kind"] == "drafting")
        .expect("bare drafting view");
    let bare_sk = bare_draft["sync_key"].as_str().unwrap();
    assert!(
        bare_sk.starts_with("bimcraft/drafting/") && bare_sk.len() == "bimcraft/drafting/".len() + 32,
        "expected canonical bimcraft/drafting/<32hex>, got '{bare_sk}'"
    );
}

#[test]
fn native_drafting_view_base_surgical_update_and_prune_preserves_untracked() {
    let tracked_guid = "11111111-1111-4111-8111-1111111111d1";
    let stale_guid = "22222222-2222-4222-8222-2222222222d2";
    let stale_note_guid = "33333333-3333-4333-8333-3333333333d3";
    let untracked_guid = "44444444-4444-4444-8444-4444444444d4";

    let base = json!({
        "format": 22,
        "name": "Drafting Base",
        "uid": 95300,
        "next_id": 100200,
        "units": "mm",
        "materials": {},
        "types": { "wall": {}, "floor": {}, "door": {}, "window": {}, "column": {}, "roof": {}, "ceiling": {}, "railing": {}, "toposolid": {} },
        "families": {},
        "library": {
            "1": { "kind": "text-type", "name": "2.5mm", "guid": "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa1" }
        },
        "parameters": {},
        "elements": {
            "100001": {
                "guid": "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa0",
                "category": "level",
                "name": "Level 1",
                "elevation": 0.0
            },
            "100010": {
                "guid": tracked_guid,
                "category": "drafting",
                "name": "Old Parapet",
                "scale": 10.0,
                "number": "DR-01",
                "graphics": { "detail": "fine" }
            },
            "100011": {
                "guid": stale_guid,
                "category": "drafting",
                "name": "Obsolete Detail",
                "scale": 20.0
            },
            "100012": {
                "guid": stale_note_guid,
                "category": "text",
                "view": stale_guid,
                "at": [100.0, 100.0],
                "text": "Old note",
                "type": "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa1"
            },
            "100013": {
                "guid": untracked_guid,
                "category": "drafting",
                "name": "User Native Drafting",
                "scale": 5.0,
                "number": "U-01"
            }
        }
    });

    let mut sc = DrawingSidecar::new("revit:draft-prune");
    sc.upsert(
        "revit/drafting/keep".to_string(),
        "drafting".to_string(),
        tracked_guid.to_string(),
        Some("uid-keep"),
        None,
    );
    sc.upsert(
        "revit/drafting/stale".to_string(),
        "drafting".to_string(),
        stale_guid.to_string(),
        Some("uid-stale"),
        None,
    );
    sc.upsert(
        "revit/text_note/stale-note".to_string(),
        "text_note".to_string(),
        stale_note_guid.to_string(),
        Some("uid-stale-note"),
        None,
    );

    let ir = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "revit:draft-prune" },
        "elements": [],
        "drawings": {
            "complete": true,
            "views": [
                {
                    "sync_key": "revit/drafting/keep",
                    "kind": "drafting",
                    "revit": { "unique_id": "uid-keep" },
                    "name": "Updated Parapet",
                    "scale": 0.5,
                    "extensions": {
                        "crop": [[0.0, 0.0], [800.0, 600.0]],
                        "number": "DR-09"
                    }
                }
            ],
            "items": []
        }
    });

    let res = convert_ir_to_bimc_project_with_options(
        &ir,
        Some(base),
        None,
        BimcWriteOptions {
            base_sidecar: Some(sc),
            prune_drawings: true,
        },
    )
    .unwrap();

    // Out-of-range scale 0.5 clamped to 1.0 with diagnostic
    assert!(res
        .diagnostics
        .iter()
        .any(|d| d["code"] == "BIMCRAFT_DRAWING_VIEW_ADJUSTED"));

    let elems = res.project["elements"].as_object().unwrap();

    // 1. Tracked drafting view updated surgically in-place, preserving `graphics`
    let kept = elems.get("100010").expect("tracked drafting view kept at id 100010");
    assert_eq!(kept["guid"], tracked_guid);
    assert_eq!(kept["name"], "Updated Parapet");
    assert!((kept["scale"].as_f64().unwrap() - 1.0).abs() < 1e-6);
    assert_eq!(kept["crop"], json!([[0.0, 0.0], [800.0, 600.0]]));
    assert_eq!(kept["number"], "DR-09");
    assert_eq!(kept["graphics"], json!({ "detail": "fine" }));

    // 2. Stale tracked drafting view + its stale note pruned
    assert_eq!(res.drawings_pruned, 2);
    assert!(elems.get("100011").is_none());
    assert!(elems.get("100012").is_none());

    // 3. Untracked base drafting view preserved intact
    let untracked = elems.get("100013").expect("untracked base drafting view must survive");
    assert_eq!(untracked["guid"], untracked_guid);
    assert_eq!(untracked["name"], "User Native Drafting");
}

#[test]
fn russian_sheet_drawn_by_priority_prefers_chertil_over_razrabotal_both_orders() {
    // Regression: Russian Revit sheets carry BOTH `"Чертил"` (SHEET_DRAWN_BY) AND
    // `"Разработал"` (SHEET_DESIGNED_BY, default "Проектировщик"). Because "Разработал"
    // sorts before "Чертил" in BTreeMap, "Чертил" must win via explicit priority regardless
    // of key insertion/sort order.
    let build_ir = |params_a: Value, params_b: Value, params_c: Value, params_d: Value| {
        json!({
            "schema_version": "0.4",
            "units": "mm",
            "source": { "id": "revit:ru_sheet_priority" },
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 }
            ],
            "drawings": {
                "views": [
                    {
                        "sync_key": "revit/sheet/A101",
                        "kind": "sheet",
                        "number": "A101",
                        "name": "Order Razrabotal First",
                        "width_mm": 420.0,
                        "height_mm": 297.0,
                        "parameters": params_a
                    },
                    {
                        "sync_key": "revit/sheet/A102",
                        "kind": "sheet",
                        "number": "A102",
                        "name": "Order Chertil First",
                        "width_mm": 420.0,
                        "height_mm": 297.0,
                        "parameters": params_b
                    },
                    {
                        "sync_key": "revit/sheet/A103",
                        "kind": "sheet",
                        "number": "A103",
                        "name": "English Overrides Russian",
                        "width_mm": 420.0,
                        "height_mm": 297.0,
                        "parameters": params_c
                    },
                    {
                        "sync_key": "revit/sheet/A104",
                        "kind": "sheet",
                        "number": "A104",
                        "name": "Fallback Only",
                        "width_mm": 420.0,
                        "height_mm": 297.0,
                        "parameters": params_d
                    }
                ],
                "items": []
            }
        })
    };

    // Order 1: "Разработал" inserted before "Чертил", "Утвердил" before "Проверил"
    let mut map_a = serde_json::Map::new();
    map_a.insert("Разработал".to_string(), json!("Проектировщик"));
    map_a.insert("Чертил".to_string(), json!("QA Engineer"));
    map_a.insert("Утвердил".to_string(), json!("Утверждающий"));
    map_a.insert("Проверил".to_string(), json!("QA Reviewer"));

    // Order 2: Reverse insertion ("Чертил" before "Разработал", "Проверил" before "Утвердил")
    let mut map_b = serde_json::Map::new();
    map_b.insert("Чертил".to_string(), json!("QA Engineer"));
    map_b.insert("Разработал".to_string(), json!("Проектировщик"));
    map_b.insert("Проверил".to_string(), json!("QA Reviewer"));
    map_b.insert("Утвердил".to_string(), json!("Утверждающий"));

    // Order 3: snake_case English beats Russian "Чертил" / "Проверил"
    let map_c = json!({
        "drawn_by": "Lead Author",
        "Чертил": "QA Engineer",
        "Разработал": "Проектировщик",
        "checked_by": "Lead Checker",
        "Проверил": "QA Reviewer",
        "Утвердил": "Утверждающий"
    });

    // Order 4: Designed By ("Разработал") and Approved By ("Утвердил") MUST NOT cross-role
    // fall back to Drawn By / Checked By when true aliases are absent (#57).
    let map_d = json!({
        "Разработал": "Designer B",
        "Утвердил": "Approver A"
    });

    let ir = build_ir(Value::Object(map_a), Value::Object(map_b), map_c, map_d);
    let res = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    let proj = &res.project;
    let elems = proj["elements"].as_object().unwrap();
    let lib = proj["library"].as_object().unwrap();

    let param_guid = |want_name: &str| -> String {
        lib.values()
            .find(|e| e["kind"] == "parameter" && e["name"] == want_name)
            .and_then(|e| e["guid"].as_str())
            .unwrap_or_else(|| panic!("missing library parameter entry for '{want_name}'"))
            .to_string()
    };
    let drawn_guid = param_guid("Drawn By");
    let checked_guid = param_guid("Checked By");

    let sheet_by_num = |num: &str| -> &Value {
        elems
            .values()
            .find(|e| e["category"] == "sheet" && e["number"] == num)
            .unwrap_or_else(|| panic!("missing sheet {num}"))
    };

    for num in ["A101", "A102"] {
        let sh = sheet_by_num(num);
        assert_eq!(
            sh["params"][&drawn_guid], "QA Engineer",
            "sheet {num}: 'Чертил' must win over 'Разработал'"
        );
        assert_eq!(
            sh["params"][&checked_guid], "QA Reviewer",
            "sheet {num}: 'Проверил' must win over 'Утвердил'"
        );
    }

    let sh_en = sheet_by_num("A103");
    assert_eq!(sh_en["params"][&drawn_guid], "Lead Author");
    assert_eq!(sh_en["params"][&checked_guid], "Lead Checker");

    let sh_fb = sheet_by_num("A104");
    assert!(
        sh_fb["params"].get(&drawn_guid).is_none(),
        "sheet A104: 'Разработал' must NOT fall back to 'Drawn By' (#57)"
    );
    assert!(
        sh_fb["params"].get(&checked_guid).is_none(),
        "sheet A104: 'Утвердил' must NOT fall back to 'Checked By' (#57)"
    );
}

#[test]
fn issue_57_blank_checked_by_and_drawn_by_never_fall_back_to_approved_or_designed_by() {
    let ir = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "revit:issue_57_no_cross_role_fallback" },
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 }
        ],
        "drawings": {
            "views": [
                {
                    "sync_key": "revit/sheet/S101",
                    "kind": "sheet",
                    "number": "S101",
                    "name": "Blank Russian Roles With Approver And Designer",
                    "width_mm": 420.0,
                    "height_mm": 297.0,
                    "parameters": {
                        "Проверил": "",
                        "Утвердил": "Approver A",
                        "Чертил": "",
                        "Разработал": "Designer B"
                    }
                },
                {
                    "sync_key": "revit/sheet/S102",
                    "kind": "sheet",
                    "number": "S102",
                    "name": "Whitespace Roles With Other Aliases",
                    "width_mm": 420.0,
                    "height_mm": 297.0,
                    "parameters": {
                        "Кем проверено": "   ",
                        "Approved By": "Approver C",
                        "Чертил": "  ",
                        "Designed By": "Designer C",
                        "Кем разработано": "Designer D",
                        "Выполнил": "Designer E"
                    }
                },
                {
                    "sync_key": "revit/sheet/S103",
                    "kind": "sheet",
                    "number": "S103",
                    "name": "Omitted Roles With Only Approver And Designer",
                    "width_mm": 420.0,
                    "height_mm": 297.0,
                    "parameters": {
                        "Approved By": "Approver F",
                        "Designed By": "Designer F",
                        "Утвердил": "Approver G",
                        "Разработал": "Designer G",
                        "Кем разработано": "Designer H",
                        "Выполнил": "Designer I"
                    }
                },
                {
                    "sync_key": "revit/sheet/S104",
                    "kind": "sheet",
                    "number": "S104",
                    "name": "True Aliases Still Populate",
                    "width_mm": 420.0,
                    "height_mm": 297.0,
                    "parameters": {
                        "Кем проверено": "Checker K",
                        "Чертил": "Drafter L"
                    }
                }
            ],
            "items": []
        }
    });

    let res = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    let elems = res.project["elements"].as_object().unwrap();
    let lib = res.project["library"].as_object().unwrap();

    let find_param_guid = |want_name: &str| -> Option<String> {
        lib.values()
            .find(|e| e["kind"] == "parameter" && e["name"] == want_name)
            .and_then(|e| e["guid"].as_str())
            .map(str::to_string)
    };
    let drawn_guid = find_param_guid("Drawn By").expect("Drawn By library entry");
    let checked_guid = find_param_guid("Checked By").expect("Checked By library entry");

    let sheet_by_num = |num: &str| -> &Value {
        elems
            .values()
            .find(|e| e["category"] == "sheet" && e["number"] == num)
            .unwrap_or_else(|| panic!("missing sheet {num}"))
    };

    // S101: blank "Проверил": "" + "Утвердил": "Approver A" -> Checked By empty;
    //       blank "Чертил": "" + "Разработал": "Designer B" -> Drawn By empty.
    let s101 = sheet_by_num("S101");
    assert_eq!(
        s101["params"].get(&checked_guid).and_then(Value::as_str).unwrap_or(""),
        "",
        "blank 'Проверил' must leave Checked By empty and NOT fall back to 'Утвердил'"
    );
    assert_eq!(
        s101["params"].get(&drawn_guid).and_then(Value::as_str).unwrap_or(""),
        "",
        "blank 'Чертил' must leave Drawn By empty and NOT fall back to 'Разработал'"
    );

    // S102: whitespace-only true aliases -> normalized to empty string, never cross-role fallback
    let s102 = sheet_by_num("S102");
    assert_eq!(
        s102["params"].get(&checked_guid).and_then(Value::as_str).unwrap_or(""),
        "",
        "whitespace-only 'Кем проверено' must leave Checked By empty"
    );
    assert_eq!(
        s102["params"].get(&drawn_guid).and_then(Value::as_str).unwrap_or(""),
        "",
        "whitespace-only 'Чертил' must leave Drawn By empty"
    );

    // S103: omitted Checked By / Drawn By -> absent (blank) even when Approver/Designer are populated
    let s103 = sheet_by_num("S103");
    assert!(
        s103["params"].get(&checked_guid).is_none(),
        "omitted Checked By must stay absent when only Approved By / Утвердил exist"
    );
    assert!(
        s103["params"].get(&drawn_guid).is_none(),
        "omitted Drawn By must stay absent when only Designed By / Разработал / Кем разработано / Выполнил exist"
    );

    // S104: true same-role aliases still populate Drawn By / Checked By
    let s104 = sheet_by_num("S104");
    assert_eq!(s104["params"][&checked_guid], "Checker K");
    assert_eq!(s104["params"][&drawn_guid], "Drafter L");
}

#[test]
fn issue_59_uncropped_drafting_viewport_synthesizes_crop_including_text_note_extent() {
    // Regression for #59: an uncropped Revit drafting view with detail lines on the left
    // and right-extending text notes previously had `crop: None` in BIMCraft, causing
    // `render::drafting_extent` to ignore text glyph width (only using `Note.at`) and
    // shifting the viewport ~22 mm horizontally on the sheet.
    let ir = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "revit:issue_59_drafting_crop" },
        "annotation_types": [
            { "kind": "text", "name": "Note 2.5", "font": "Arial", "size_mm": 2.5 },
            { "kind": "line_style", "name": "Detail Thin", "pen": 2, "color_rgb": [0, 0, 0] }
        ],
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 }
        ],
        "drawings": {
            "complete": true,
            "views": [
                {
                    "sync_key": "revit/drafting/D-AUTO",
                    "kind": "drafting",
                    "name": "Detail With Right Text",
                    "scale": 10.0
                },
                {
                    "sync_key": "revit/drafting/D-LINE-ONLY",
                    "kind": "drafting",
                    "name": "Single Horizontal Line",
                    "scale": 10.0
                },
                {
                    "sync_key": "revit/sheet/A501",
                    "kind": "sheet",
                    "number": "A-501",
                    "name": "Drafting Alignment Sheet",
                    "size": "A3",
                    "width_mm": 420.0,
                    "height_mm": 297.0
                }
            ],
            "items": [
                {
                    "sync_key": "revit/detail_line/d-box-bot",
                    "kind": "detail_line",
                    "view_key": "revit/drafting/D-AUTO",
                    "style": "Detail Thin",
                    "curves": [{ "type": "line", "start": [0.0, 0.0], "end": [400.0, 0.0] }]
                },
                {
                    "sync_key": "revit/detail_line/d-box-top",
                    "kind": "detail_line",
                    "view_key": "revit/drafting/D-AUTO",
                    "style": "Detail Thin",
                    "curves": [{ "type": "line", "start": [0.0, 300.0], "end": [400.0, 300.0] }]
                },
                {
                    "sync_key": "revit/text_note/d-right-label",
                    "kind": "text_note",
                    "view_key": "revit/drafting/D-AUTO",
                    "at": [420.0, 220.0],
                    "text": "Waterproofing membrane layer\nSecond callout line",
                    "type_name": "Note 2.5"
                },
                {
                    "sync_key": "revit/detail_line/d-flat",
                    "kind": "detail_line",
                    "view_key": "revit/drafting/D-LINE-ONLY",
                    "style": "Detail Thin",
                    "curves": [{ "type": "line", "start": [100.0, 200.0], "end": [600.0, 200.0] }]
                },
                {
                    "sync_key": "revit/viewport/vp-auto",
                    "kind": "viewport",
                    "sheet_key": "revit/sheet/A501",
                    "view_key": "revit/drafting/D-AUTO",
                    "center_mm": [150.0, 150.0],
                    "scale": 10.0,
                    "detail_number": 1
                },
                {
                    "sync_key": "revit/viewport/vp-flat",
                    "kind": "viewport",
                    "sheet_key": "revit/sheet/A501",
                    "view_key": "revit/drafting/D-LINE-ONLY",
                    "center_mm": [300.0, 150.0],
                    "scale": 10.0
                }
            ]
        }
    });

    let res = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    let elems = res.project["elements"].as_object().unwrap();

    let draft_auto = elems
        .values()
        .find(|e| e["category"] == "drafting" && e["name"] == "Detail With Right Text")
        .expect("D-AUTO drafting view");
    let crop = draft_auto["crop"]
        .as_array()
        .expect("uncropped drafting view placed on sheet must receive synthesized content crop");
    let lo = crop[0].as_array().unwrap();
    let hi = crop[1].as_array().unwrap();
    let x0 = lo[0].as_f64().unwrap();
    let y0 = lo[1].as_f64().unwrap();
    let x1 = hi[0].as_f64().unwrap();
    let y1 = hi[1].as_f64().unwrap();

    // Left edge starts at the detail line (x=0); right edge must extend well past Note.at.x (420 mm)
    // by the ~450-550 mm scaled text width (45-55 mm on paper at 1:10).
    assert!((x0 - 0.0).abs() < 1e-3, "expected x0 == 0, got {x0}");
    assert!(
        x1 > 800.0 && x1 < 1100.0,
        "expected x1 to include right-extending text width (800..1100 mm), got {x1}"
    );
    assert!((y0 - 0.0).abs() < 1e-3, "expected y0 == 0, got {y0}");
    assert!((y1 - 300.0).abs() < 1e-3, "expected y1 == 300, got {y1}");

    // Midpoint X must be shifted right by ~200+ drafting mm (~20+ paper mm at 1:10) compared to
    // BIMCraft's Note.at-only midpoint of 210 mm, eliminating the ~22 mm horizontal shift.
    let cx = 0.5 * (x0 + x1);
    assert!(
        cx > 400.0,
        "synthesized crop midpoint X ({cx}) must account for text width beyond Note.at-only midpoint 210 mm"
    );

    // Single horizontal line drafting view must still get a valid strictly non-degenerate crop centered on y=200
    let draft_flat = elems
        .values()
        .find(|e| e["category"] == "drafting" && e["name"] == "Single Horizontal Line")
        .expect("D-LINE-ONLY drafting view");
    let fcrop = draft_flat["crop"].as_array().expect("synthesized flat crop");
    let fx0 = fcrop[0][0].as_f64().unwrap();
    let fy0 = fcrop[0][1].as_f64().unwrap();
    let fx1 = fcrop[1][0].as_f64().unwrap();
    let fy1 = fcrop[1][1].as_f64().unwrap();
    assert!((fx0 - 100.0).abs() < 1e-3 && (fx1 - 600.0).abs() < 1e-3);
    assert!(fy0 < fy1 - 1e-3, "crop must be strictly non-degenerate in Y");
    assert!(((fy0 + fy1) * 0.5 - 200.0).abs() < 1e-6, "symmetric Y expansion preserves midpoint");
}

#[test]
fn issue_61_floor_plan_and_ceiling_plan_viewports_preserve_detail_number_in_title_text() {
    let ir = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "revit:issue_61_plan_detail_number" },
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            { "sync_key": "lvl/2", "kind": "level", "name": "Level 2", "elevation": 3000.0 }
        ],
        "drawings": {
            "complete": true,
            "views": [
                { "sync_key": "revit/floor_plan/L1", "kind": "floor_plan", "name": "Level 1", "level": "Level 1", "primary": true },
                { "sync_key": "revit/floor_plan/L1-dep", "kind": "floor_plan", "name": "Level 1 - Enlarged", "level": "Level 1", "primary": false, "parent_view_key": "revit/floor_plan/L1" },
                { "sync_key": "revit/ceiling_plan/L1-rcp", "kind": "ceiling_plan", "name": "Level 1 RCP", "level": "Level 1", "primary": true },
                { "sync_key": "revit/floor_plan/L2", "kind": "floor_plan", "name": "Level 2", "level": "Level 2", "primary": true },
                {
                    "sync_key": "revit/section/S1",
                    "kind": "section",
                    "name": "Section A-A",
                    "line": { "start": [0.0, 0.0], "end": [5000.0, 0.0] },
                    "z_range": [-500.0, 3500.0]
                },
                {
                    "sync_key": "revit/sheet/A101",
                    "kind": "sheet",
                    "number": "A-101",
                    "name": "Plans and Sections",
                    "size": "A2",
                    "width_mm": 594.0,
                    "height_mm": 420.0
                }
            ],
            "items": [
                {
                    "sync_key": "revit/viewport/vp-l1",
                    "kind": "viewport",
                    "sheet_key": "revit/sheet/A101",
                    "view_key": "revit/floor_plan/L1",
                    "center_mm": [150.0, 260.0],
                    "scale": 100.0,
                    "detail_number": 1
                },
                {
                    "sync_key": "revit/viewport/vp-sec",
                    "kind": "viewport",
                    "sheet_key": "revit/sheet/A101",
                    "view_key": "revit/section/S1",
                    "center_mm": [400.0, 260.0],
                    "scale": 100.0,
                    "detail_number": 2
                },
                {
                    "sync_key": "revit/viewport/vp-l1-dep",
                    "kind": "viewport",
                    "sheet_key": "revit/sheet/A101",
                    "view_key": "revit/floor_plan/L1-dep",
                    "center_mm": [150.0, 120.0],
                    "scale": 50.0,
                    "detail_number": 3
                },
                {
                    "sync_key": "revit/viewport/vp-rcp",
                    "kind": "viewport",
                    "sheet_key": "revit/sheet/A101",
                    "view_key": "revit/ceiling_plan/L1-rcp",
                    "center_mm": [400.0, 120.0],
                    "scale": 100.0,
                    "detail_number": 4
                },
                {
                    "sync_key": "revit/viewport/vp-l2-custom",
                    "kind": "viewport",
                    "sheet_key": "revit/sheet/A101",
                    "view_key": "revit/floor_plan/L2",
                    "center_mm": [280.0, 190.0],
                    "scale": 100.0,
                    "detail_number": 5,
                    "title": { "visible": true, "text": "Custom Plan Title" }
                }
            ]
        }
    });

    let res = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    let elems = res.project["elements"].as_object().unwrap();

    // Level & PlanView elements must NEVER receive an invalid `number` field
    for el in elems.values() {
        if matches!(el["category"].as_str(), Some("level" | "planview")) {
            assert!(
                el.get("number").is_none(),
                "BIMCraft level/planview does not support `number` field: {el}"
            );
        }
    }

    let vps: Vec<&Value> = elems
        .values()
        .filter(|e| e["category"] == "viewport")
        .collect();
    assert_eq!(vps.len(), 5);

    let vp_for_cat_and_name = |want_cat: &str, want_name: &str| -> &Value {
        let view_guid = elems
            .values()
            .find(|e| e["category"] == want_cat && e["name"] == want_name)
            .and_then(|e| e["guid"].as_str())
            .unwrap_or_else(|| panic!("missing {want_cat} '{want_name}'"));
        vps.iter()
            .copied()
            .find(|vp| vp["view"].as_str() == Some(view_guid))
            .unwrap_or_else(|| panic!("missing viewport for {want_cat} '{want_name}'"))
    };

    // Primary floor_plan (targeting Level): omits detail_number, populates title_text "1 {View Name}"
    let vp_l1 = vp_for_cat_and_name("level", "Level 1");
    assert!(vp_l1.get("detail_number").is_none());
    assert_eq!(vp_l1["title_text"], "1 {View Name}");

    // Section keeps native detail_number=2 (BIMCraft prepends "2 " automatically)
    let vp_sec = vp_for_cat_and_name("section", "Section A-A");
    assert_eq!(vp_sec["detail_number"], 2);
    assert!(vp_sec.get("title_text").is_none());

    // Non-primary PlanView: omits detail_number, populates title_text "3 {View Name}"
    let vp_dep = vp_for_cat_and_name("planview", "Level 1 - Enlarged");
    assert!(vp_dep.get("detail_number").is_none());
    assert_eq!(vp_dep["title_text"], "3 {View Name}");

    // Primary ceiling_plan (materialized PlanView): omits detail_number, populates title_text "4 {View Name}"
    let vp_rcp = vps
        .iter()
        .copied()
        .find(|vp| vp.get("title_text").and_then(Value::as_str) == Some("4 {View Name}"))
        .expect("ceiling_plan viewport with title_text '4 {View Name}'");
    assert!(vp_rcp.get("detail_number").is_none());

    // Explicit custom title text on floor_plan is preserved untouched
    let vp_l2 = vp_for_cat_and_name("level", "Level 2");
    assert!(vp_l2.get("detail_number").is_none());
    assert_eq!(vp_l2["title_text"], "Custom Plan Title");
}

#[test]
fn extract_sheet_reads_format23_native_date_fallback_into_sheet_issue_date() {
    let proj = json!({
        "format": 23,
        "name": "Format23 Sheet Date Test",
        "uid": 95400,
        "next_id": 100100,
        "units": "mm",
        "materials": {},
        "types": { "wall": {}, "floor": {}, "door": {}, "window": {}, "column": {}, "roof": {}, "ceiling": {}, "railing": {}, "toposolid": {} },
        "families": {},
        "library": {
            "1": { "kind": "parameter", "name": "Sheet Issue Date", "guid": "p-issue-date" }
        },
        "parameters": {},
        "elements": {
            "100001": {
                "guid": "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa1",
                "category": "sheet",
                "number": "A201",
                "name": "Native Date Only",
                "size": "A3",
                "orientation": "landscape",
                "date": "2026-09-15"
            },
            "100002": {
                "guid": "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa2",
                "category": "sheet",
                "number": "A202",
                "name": "Param Wins Over Native Date",
                "size": "A3",
                "orientation": "landscape",
                "date": "2026-09-15",
                "params": {
                    "p-issue-date": "2026-10-01"
                }
            },
            "100003": {
                "guid": "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa3",
                "category": "sheet",
                "number": "A203",
                "name": "Legacy Fields DATE Preserved",
                "size": "A3",
                "orientation": "landscape",
                "date": "2026-09-15",
                "fields": {
                    "DATE": "2026-08-20"
                }
            }
        }
    });

    let ir = convert_bimc_project_with_drawings(
        &proj,
        None,
        None,
        "internal",
        None,
        false,
        true,
        None,
    )
    .unwrap();
    let views = ir["drawings"]["views"].as_array().unwrap();

    let s201 = views.iter().find(|v| v["number"] == "A201").expect("A201");
    assert_eq!(
        s201["parameters"]["Sheet Issue Date"], "2026-09-15",
        "FORMAT 23+ sheet.date must populate Sheet Issue Date when params/fields are absent"
    );

    let s202 = views.iter().find(|v| v["number"] == "A202").expect("A202");
    assert_eq!(
        s202["parameters"]["Sheet Issue Date"], "2026-10-01",
        "explicit params['Sheet Issue Date'] must take precedence over sheet.date"
    );

    let s203 = views.iter().find(|v| v["number"] == "A203").expect("A203");
    assert_eq!(s203["parameters"]["DATE"], "2026-08-20");
    assert!(
        s203["parameters"].get("Sheet Issue Date").is_none(),
        "when legacy fields['DATE'] is set, sheet.date fallback should not duplicate it"
    );
}
