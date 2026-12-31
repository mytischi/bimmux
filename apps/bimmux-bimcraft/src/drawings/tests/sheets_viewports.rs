//! Phase 2b (ARC-216a): elevations, details, sheets, viewports, annotation symbols, and paper-mm invariance tests.

use super::*;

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
