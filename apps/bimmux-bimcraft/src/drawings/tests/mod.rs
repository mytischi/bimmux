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

mod core_phase1;
mod tags_spots_dims;
mod view_invariants;
mod sheets_viewports;
mod titleblocks;
mod drafting;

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
