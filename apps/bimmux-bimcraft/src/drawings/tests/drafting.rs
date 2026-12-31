//! Native drafting view, viewport crop synthesis, and surgical base update/prune tests.

use super::*;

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
