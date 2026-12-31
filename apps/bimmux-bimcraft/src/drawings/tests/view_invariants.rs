//! BIMCraft view/level invariants, ceiling/site plan rules, and view name/number collision tests.

use super::*;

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
