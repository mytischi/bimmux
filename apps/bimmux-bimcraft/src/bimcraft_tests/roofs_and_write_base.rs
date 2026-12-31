use super::*;

#[test]
fn arc212_base_merge_never_repeats_a_guid() {
    let taken = deterministic_guid("wall", "wall/W1");
    let base = json!({
        "uid": 21201,
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "L1", "elevation": 0.0 },
            // Same GUID as the one generated for wall/W1, but its sync_key was changed.
            "2": { "guid": taken, "category": "wall", "level": "lvl-1", "start": [0.0, 0.0], "end": [1000.0, 0.0],
                   "height": 3000.0, "params": { "bimmux_sync_key": "wall/renamed" } }
        }
    });
    let wall = |sk: &str, y: f64, ext: Value| json!({
        "sync_key": sk, "kind": "wall", "level": "L1", "height": 3000.0, "extensions": ext,
        "curve": { "type": "line", "start": [0.0, y, 0.0], "end": [4000.0, y, 0.0] }
    });
    let ir = json!({
        "schema_version": "0.3", "units": "mm", "source": { "id": "t" },
        "elements": [
            { "sync_key": "level/L1", "kind": "level", "name": "L1", "elevation": 0.0 },
            wall("wall/W1", 0.0, json!({})),
            // Copies of one BIMCraft element carry its GUID twice.
            wall("wall/W2", 1000.0, json!({ "bimcraft_guid": "src-guid" })),
            wall("wall/W3", 2000.0, json!({ "bimcraft_guid": "src-guid" })),
            { "sync_key": "site/PL", "kind": "property_line", "level": "L1",
              "boundary": [[0.0, 0.0, 0.0], [9000.0, 0.0, 0.0], [9000.0, 9000.0, 0.0]] }
        ]
    });
    let guids = |p: &Value| -> Vec<String> {
        let elems = p["elements"].as_object().unwrap();
        elems.values().map(|e| e["guid"].as_str().unwrap().to_string()).collect()
    };

    let (first, _, _) = convert_ir_to_bimc_project(&ir, Some(base), None).unwrap();
    let mut unique: HashSet<String> = guids(&first).into_iter().collect();
    assert_eq!(unique.len(), 6);
    assert!(unique.contains("src-guid"));

    // A second write onto its own result updates every element, also the one without params.
    let (second, _, updated) = convert_ir_to_bimc_project(&ir, Some(first), None).unwrap();
    assert_eq!(updated, 5);
    assert_eq!(guids(&second).len(), 6);
    unique.extend(guids(&second));
    assert_eq!(unique.len(), 6);
}

#[test]
fn arc183_fresh_write_emits_u64_uid_required_type_buckets_and_system_types() {
    let ir = json!({
        "ir_version": "0.3",
        "units": "mm",
        "source": { "id": "bimcraft:424242" },
        "materials": [
            { "name": "Concrete", "color_rgb": [150, 150, 150] },
            { "name": "Glass", "transparency": 0.7 }
        ],
        "system_types": [
            {
                "kind": "wall",
                "name": "Wall_220",
                "thickness_mm": 220.0,
                "layers": [
                    { "function": "structure", "material": "Concrete", "thickness_mm": 200.0 },
                    { "function": "finish1", "material": "Plaster", "thickness_mm": 20.0 }
                ]
            },
            { "kind": "floor", "name": "Slab_200", "thickness_mm": 200.0 },
            { "kind": "roof", "name": "Roof_300", "thickness_mm": 300.0 },
            { "kind": "ceiling", "name": "Ceil_25", "thickness_mm": 25.0 }
        ],
        "elements": [
            { "sync_key": "l1", "kind": "level", "name": "L1", "elevation": 0.0 },
            {
                "sync_key": "g1",
                "kind": "grid",
                "name": "A",
                "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [0.0, 5000.0, 0.0] }
            },
            {
                "sync_key": "w1",
                "kind": "wall",
                "level": "L1",
                "type_name": "Wall_220",
                "height": 3000.0,
                "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [4000.0, 0.0, 0.0] }
            },
            {
                "sync_key": "c1",
                "kind": "ceiling",
                "level": "L1",
                "type_name": "Ceil_25",
                "boundary": [
                    { "type": "line", "start": [0.0, 0.0, 2600.0], "end": [4000.0, 0.0, 2600.0] },
                    { "type": "line", "start": [4000.0, 0.0, 2600.0], "end": [4000.0, 3000.0, 2600.0] },
                    { "type": "line", "start": [4000.0, 3000.0, 2600.0], "end": [0.0, 3000.0, 2600.0] },
                    { "type": "line", "start": [0.0, 3000.0, 2600.0], "end": [0.0, 0.0, 2600.0] }
                ]
            }
        ]
    });

    let res = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    let p = &res.project;
    assert_eq!(p["uid"].as_u64(), Some(424242));
    for req in ["wall", "floor", "door", "window", "roof", "ceiling", "toposolid"] {
        assert!(p["types"][req].is_object(), "missing types.{}", req);
    }
    assert_eq!(p["types"]["wall"]["Wall_220"]["thickness"], 220.0);
    assert_eq!(p["types"]["wall"]["Wall_220"]["layers"][1]["function"], "finish");
    assert!(p["materials"]["Plaster"]["color"].is_array());
    assert_eq!(p["materials"]["Glass"]["color"], json!([180, 180, 180]));
    assert_eq!(p["materials"]["Glass"]["transparency"], 70);

    let elems = p["elements"].as_object().unwrap();
    let lvl = elems.values().find(|e| e["category"] == "level").unwrap();
    assert!(lvl.get("params").is_none(), "Level must not have params");
    let grid = elems.values().find(|e| e["category"] == "grid").unwrap();
    assert!(grid.get("params").is_none(), "Grid must not have params");
    assert!(grid["type"].as_str().is_some_and(|s| !s.is_empty()));
    let ceil = elems.values().find(|e| e["category"] == "ceiling").unwrap();
    assert!(ceil.get("offset").is_some_and(Value::is_f64));
}

#[test]
fn arc183_parameter_categories_filtered_against_bimcraft_enum_with_diagnostic() {
    let base = json!({
        "format": 22,
        "name": "Base",
        "uid": 9901,
        "next_id": 100010,
        "units": "mm",
        "types": { "wall": { "W200": { "thickness": 200.0 } }, "floor": {}, "door": {}, "window": {} },
        "materials": {},
        "families": {},
        "library": {
            "999999": { "kind": "type:wall", "name": "W200", "guid": "wt-200" },
            "999998": { "kind": "parameter", "name": "LegacyParam", "guid": "p-legacy" }
        },
        "parameters": {
            "LegacyParam": {
                "kind": "text",
                "scope": "instance",
                "categories": ["wall", "area", "bogus_cat"]
            }
        },
        "elements": {
            "100000": { "guid": "lvl-1", "category": "level", "name": "L1", "elevation": 0.0 }
        }
    });
    let ir = json!({
        "ir_version": "0.3",
        "units": "mm",
        "elements": [
            { "sync_key": "l1", "kind": "level", "name": "L1", "elevation": 0.0 },
            {
                "sync_key": "w1",
                "kind": "wall",
                "level": "L1",
                "type_name": "W200",
                "height": 3000.0,
                "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [4000.0, 0.0, 0.0] },
                "parameters": { "Mark": "W-1", "FireRating": "2h" }
            }
        ]
    });

    let res = convert_ir_to_bimc_project_with_diagnostics(&ir, Some(base), None).unwrap();
    let params = res.project["parameters"].as_object().unwrap();

    // bimmux_sync_key has valid BIMCraft categories including stair/toposolid/ramp/railing and never `area`.
    let sync_cats: Vec<&str> = params["bimmux_sync_key"]["categories"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(!sync_cats.contains(&"area"));
    for required in ["wall", "floor", "toposolid", "stair", "ramp", "railing"] {
        assert!(sync_cats.contains(&required), "missing {}", required);
    }

    // Invalid bindings on LegacyParam are dropped with a diagnostic.
    let leg_cats: Vec<&str> = params["LegacyParam"]["categories"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(leg_cats, vec!["wall"]);
    let drop_diag = res
        .diagnostics
        .iter()
        .find(|d| d["code"] == "BIMCRAFT_PARAM_CATEGORY_DROPPED" && d["metrics"]["parameter"] == "LegacyParam")
        .expect("expected BIMCRAFT_PARAM_CATEGORY_DROPPED diagnostic");
    let dropped = drop_diag["metrics"]["dropped_categories"].as_array().unwrap();
    assert!(dropped.contains(&json!("area")));
    assert!(dropped.contains(&json!("bogus_cat")));

    // Custom parameters on walls (including Mark) are registered as project parameters and not written as Wall.mark.
    assert!(params.contains_key("FireRating"));
    assert!(params.contains_key("Mark"));
    let wall_el = res.project["elements"]
        .as_object()
        .unwrap()
        .values()
        .find(|e| e["category"] == "wall")
        .unwrap();
    assert!(wall_el.get("mark").is_none());
    assert_eq!(wall_el["params"]["Mark"], "W-1");
    assert_eq!(wall_el["params"]["FireRating"], "2h");
}

#[test]
fn arc183_slanted_wall_window_round_column_sloped_roof_and_floor_opening_roundtrip() {
    let project = json!({
        "format": 22,
        "name": "MixedGeom",
        "uid": 18305,
        "next_id": 100020,
        "units": "mm",
        "types": {
            "wall": { "W200": { "thickness": 200.0 } },
            "floor": { "F200": { "thickness": 200.0 } },
            "door": {},
            "window": { "Win_1200x1500": { "width": 1200.0, "height": 1500.0, "sill": 900.0 } },
            "column": { "Round 300": { "width": 300.0, "depth": 300.0, "round": true } },
            "roof": { "R300": { "thickness": 300.0 } }
        },
        "library": {},
        "elements": {
            "100000": { "guid": "lvl-1", "category": "level", "name": "L1", "elevation": 0.0 },
            "100001": { "guid": "lvl-2", "category": "level", "name": "L2", "elevation": 3200.0 },
            "100002": {
                "guid": "w-slant",
                "category": "wall",
                "type": "W200",
                "level": "lvl-1",
                "start": [0.0, 0.0],
                "end": [6000.0, 0.0],
                "height": 3200.0,
                "base_offset": 250.0,
                "slant": 12.0
            },
            "100003": {
                "guid": "win-slant",
                "category": "window",
                "type": "Win_1200x1500",
                "host": "w-slant",
                "offset": 2500.0,
                "sill": 900.0,
                "slanted": true,
                "mark": "W1"
            },
            "100004": {
                "guid": "col-round",
                "category": "column",
                "type": "Round 300",
                "level": "lvl-1",
                "at": [1000.0, 4000.0],
                "height": 3200.0
            },
            "100005": {
                "guid": "roof-sloped",
                "category": "roof",
                "type": "R300",
                "level": "lvl-2",
                "boundary": [[0.0, 0.0], [8000.0, 0.0], [8000.0, 6000.0], [0.0, 6000.0]],
                "slope": 30.0,
                "overhang": 500.0,
                "gable": true
            },
            "100006": {
                "guid": "floor-open",
                "category": "floor",
                "type": "F200",
                "level": "lvl-1",
                "boundary": [[0.0, 0.0], [8000.0, 0.0], [8000.0, 6000.0], [0.0, 6000.0]],
                "openings": [[[2000.0, 2000.0], [4000.0, 2000.0], [4000.0, 4000.0], [2000.0, 4000.0]]]
            }
        }
    });

    let ir1 = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    let fresh = convert_ir_to_bimc_project_with_diagnostics(&ir1, None, None).unwrap();
    let elems = fresh.project["elements"].as_object().unwrap();

    let w = elems.values().find(|e| e["guid"] == "w-slant").unwrap();
    assert_eq!(w["slant"].as_f64(), Some(12.0));

    let win = elems.values().find(|e| e["guid"] == "win-slant").unwrap();
    assert_eq!(win["slanted"].as_bool(), Some(true));
    // Wall base_offset = 250 must not be added to Opening.sill (stays 900 above wall base).
    assert!((win["sill"].as_f64().unwrap() - 900.0).abs() < 1e-6);
    assert_eq!(win["mark"], "W1");

    assert_eq!(fresh.project["types"]["column"]["Round 300"]["round"], true);
    assert_eq!(fresh.project["types"]["column"]["Round 300"]["width"], 300.0);

    let roof = elems.values().find(|e| e["guid"] == "roof-sloped").unwrap();
    assert_eq!(roof["slope"].as_f64(), Some(30.0));
    assert_eq!(roof["overhang"].as_f64(), Some(500.0));
    assert_eq!(roof["gable"].as_bool(), Some(true));

    let fl = elems.values().find(|e| e["guid"] == "floor-open").unwrap();
    assert_eq!(fl["openings"].as_array().unwrap().len(), 1);
}

#[test]
fn arc183_write_safety_net_reports_dropped_and_empty_body_elements() {
    let ir = json!({
        "schema_version": "0.3",
        "units": "mm",
        "family_definitions": [{
            "key": "test/unbuilt",
            "name": "UnbuiltFam",
            "category": "OST_GenericModel",
            "parametric": {
                "forms": [{ "id": "f0", "kind": "unsupported_custom_form" }]
            }
        }],
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 0.0 },
            { "sync_key": "wid/1", "kind": "custom_widget", "location": [0.0, 0.0, 0.0] },
            { "sync_key": "wid/2", "kind": "custom_widget", "location": [500.0, 0.0, 0.0] },
            {
                "sync_key": "op/orphan",
                "kind": "opening",
                "host_sync_key": "wall/does_not_exist",
                "boundary": [
                    { "type": "line", "start": [0.0, 0.0, 0.0], "end": [1000.0, 0.0, 0.0] },
                    { "type": "line", "start": [1000.0, 0.0, 0.0], "end": [1000.0, 0.0, 2000.0] },
                    { "type": "line", "start": [1000.0, 0.0, 2000.0], "end": [0.0, 0.0, 2000.0] },
                    { "type": "line", "start": [0.0, 0.0, 2000.0], "end": [0.0, 0.0, 0.0] }
                ]
            },
            {
                "sync_key": "comp/empty",
                "kind": "family_instance",
                "family_ref": "test/unbuilt",
                "family_name": "UnbuiltFam",
                "type_name": "Default",
                "level": "L1",
                "location": [0.0, 0.0, 0.0]
            }
        ]
    });

    let res = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    assert_eq!(res.skipped, 3);
    assert_eq!(res.empty_body, 1);

    let dropped_widget = res
        .diagnostics
        .iter()
        .find(|d| {
            d["code"] == "BIMCRAFT_WRITE_ELEMENTS_DROPPED"
                && d["metrics"]["kind"] == "custom_widget"
        })
        .expect("must report dropped custom_widget elements");
    assert_eq!(dropped_widget["metrics"]["count"], 2);
    assert_eq!(
        dropped_widget["metrics"]["sample_sync_keys"],
        json!(["wid/1", "wid/2"])
    );

    let dropped_op = res
        .diagnostics
        .iter()
        .find(|d| {
            d["code"] == "BIMCRAFT_WRITE_ELEMENTS_DROPPED" && d["metrics"]["kind"] == "opening"
        })
        .expect("must report dropped orphan opening");
    assert_eq!(dropped_op["metrics"]["count"], 1);
    assert_eq!(
        dropped_op["metrics"]["sample_sync_keys"],
        json!(["op/orphan"])
    );

    let empty_comp = res
        .diagnostics
        .iter()
        .find(|d| {
            d["code"] == "BIMCRAFT_WRITE_ELEMENTS_EMPTY_BODY"
                && d["metrics"]["kind"] == "family_instance"
        })
        .expect("must report bodyless family_instance");
    assert_eq!(empty_comp["metrics"]["count"], 1);
    assert_eq!(
        empty_comp["metrics"]["sample_sync_keys"],
        json!(["comp/empty"])
    );
}

#[test]
fn issue24_native_elements_are_updated_in_base_after_a_revit_round_trip() {
    let base = native_project();
    let mut ir = pulled(&base);
    let count = base["elements"].as_object().unwrap().len();
    assert_eq!(ir["elements"].as_array().unwrap().len(), count);
    ir_element(&mut ir, "bimcraft/wall/b1000000")["height"] = json!(3300.0);

    // Through a file, as the command does it.
    let path = std::env::temp_dir().join(format!("bimmux_issue24_{}.bimc", std::process::id()));
    write_bimc_file(&path, &base, false).unwrap();
    let res = convert_ir_to_bimc_project_with_diagnostics(&ir, Some(read_bimc_json(&path).unwrap()), None).unwrap();
    write_bimc_file(&path, &res.project, false).unwrap();
    let first = read_bimc_json(&path).unwrap();
    fs::remove_file(&path).unwrap();

    assert_eq!((res.written, res.updated, res.skipped), (count, count, 0));
    assert_eq!(identities(&first), identities(&base));
    assert_eq!(first["elements"]["4"]["height"], 3300.0);
    assert_eq!(first["elements"]["9"]["host"], "b1000000-wall-s");
    assert_eq!(first["elements"]["16"]["host"], "f1000000-stair");

    // The next round finds the same records, now also by the stored keys.
    let second = convert_ir_to_bimc_project_with_diagnostics(&pulled(&first), Some(first), None).unwrap();
    assert_eq!((second.written, second.updated), (count, count));
    assert_eq!(identities(&second.project), identities(&base));
}

#[test]
fn issue24_levels_with_one_name_and_a_renamed_level_keep_their_records() {
    let mut base = native_project();
    base["elements"]["20"] = json!({ "guid": "a4000000-level-2b", "category": "level", "name": "Level 2", "elevation": 6000.0 });
    let mut ir = pulled(&base);
    ir_element(&mut ir, "bimcraft/level/Level_1")["name"] = json!("Ground");
    for el in ir["elements"].as_array_mut().unwrap() {
        if el["level"] == "Level 1" {
            el["level"] = json!("Ground");
        }
    }

    let res = convert_ir_to_bimc_project_with_diagnostics(&ir, Some(base.clone()), None).unwrap();
    assert_eq!(identities(&res.project), identities(&base));
    assert_eq!(res.project["elements"]["1"]["name"], "Ground");
    assert_eq!(res.project["elements"]["2"]["elevation"], 3000.0);
    assert_eq!(res.project["elements"]["20"]["elevation"], 6000.0);
}

#[test]
fn issue24_copies_with_one_bimcraft_guid_never_share_a_base_record() {
    let base = native_project();
    let read = convert_bimc_project(&base, None, None, "internal", None, false).unwrap();
    let mut original = read["elements"].as_array().unwrap().iter().find(|e| e["kind"] == "wall").unwrap().clone();
    let mut copy = original.clone();
    copy["sync_key"] = json!("revit/wall/copy");
    copy["height"] = json!(1000.0);
    let level = json!({ "sync_key": "l1", "kind": "level", "name": "Level 1", "elevation": 0.0 });
    let written = |walls: [&Value; 2]| {
        let ir = json!({ "schema_version": "0.3", "units": "mm", "elements": [level, walls[0], walls[1]] });
        convert_ir_to_bimc_project_with_diagnostics(&ir, Some(base.clone()), None).unwrap()
    };
    let check = |res: BimcWriteResult, kept_height: f64| {
        assert_eq!((res.written, res.updated), (3, 2));
        let guids: HashSet<String> = identities(&res.project).into_values().map(|(_, g)| g).collect();
        assert_eq!(guids.len(), base["elements"].as_object().unwrap().len() + 1);
        assert_eq!(res.project["elements"]["4"]["height"], kept_height);
    };
    // The element with the key of the record keeps it, also when the copy comes first.
    check(written([&original, &copy]), 3000.0);
    check(written([&copy, &original]), 3000.0);
    // Without such a key, the first one gets the record.
    original["sync_key"] = json!("revit/wall/other");
    check(written([&copy, &original]), 1000.0);
}

#[test]
fn issue24_door_without_its_wall_in_the_input_leaves_the_base_door_alone() {
    let base = native_project();
    let mut ir = pulled(&base);
    ir["elements"].as_array_mut().unwrap().retain(|e| e["kind"] == "level" || e["kind"] == "family_instance");
    let res = convert_ir_to_bimc_project_with_diagnostics(&ir, Some(base.clone()), None).unwrap();
    assert_eq!((res.updated, res.skipped), (2, 2));
    assert_eq!(res.project["elements"]["9"], base["elements"]["9"]);
    assert_eq!(res.project["elements"]["10"], base["elements"]["10"]);
}

#[test]
fn issue24_slab_split_by_a_shaft_is_updated_in_base_without_extensions() {
    let mut base = native_project();
    // The shaft crosses the whole floor and leaves two parts.
    base["elements"]["21"] = json!({
        "guid": "c2000000-shaft", "category": "shaft", "level": "a1000000-level-1", "base_offset": -1000.0, "height": 2000.0,
        "boundary": [[3000.0, -500.0], [5000.0, -500.0], [5000.0, 8500.0], [3000.0, 8500.0]]
    });
    let ir = pulled(&base);
    let floors = ir["elements"].as_array().unwrap().iter().filter(|e| e["kind"] == "floor").count();
    assert_eq!(floors, 2);
    let (project, _, _) = convert_ir_to_bimc_project(&ir, Some(base.clone()), None).unwrap();
    assert_eq!(identities(&project), identities(&base));
    assert_eq!(project["elements"]["8"]["boundary"], base["elements"]["8"]["boundary"]);
}

#[test]
fn base_section_of_a_wrong_type_is_an_error() {
    for (pointer, section) in [("/library", "library"), ("/types/wall", "types.wall"), ("/elements", "elements")] {
        let mut base = native_project();
        *base.pointer_mut(pointer).unwrap() = json!([1]);
        let err = convert_ir_to_bimc_project(&json!({ "elements": [] }), Some(base), None).unwrap_err();
        assert!(err.to_json_envelope().to_string().contains(&format!("'{section}'")));
    }
}

#[test]
fn arc213_room_separator_round_trip_and_base_update_preserves_guid() {
    let base = json!({
        "uid": 21301,
        "room_area": "centerline",
        "types": { "wall": { "Ext200": { "thickness": 200.0 } } },
        "library": {
            "1": { "kind": "type:wall", "name": "Ext200", "guid": "wt-ext200" }
        },
        "elements": {
            "1": { "guid": "lvl-guid-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "10": { "guid": "w1", "category": "wall", "type": "wt-ext200", "level": "lvl-guid-1", "start": [0.0, 0.0], "end": [6000.0, 0.0] },
            "11": { "guid": "w2", "category": "wall", "type": "wt-ext200", "level": "lvl-guid-1", "start": [6000.0, 0.0], "end": [6000.0, 4000.0] },
            "12": { "guid": "w3", "category": "wall", "type": "wt-ext200", "level": "lvl-guid-1", "start": [6000.0, 4000.0], "end": [0.0, 4000.0] },
            "13": { "guid": "w4", "category": "wall", "type": "wt-ext200", "level": "lvl-guid-1", "start": [0.0, 4000.0], "end": [0.0, 0.0] },
            "14": { "guid": "rs-guid-01", "category": "roomseparator", "level": "lvl-guid-1", "start": [3000.0, 0.0], "end": [3000.0, 4000.0] },
            "20": { "guid": "rm-1", "category": "room", "level": "lvl-guid-1", "point": [1500.0, 2000.0], "name": "Living", "number": "101" },
            "21": { "guid": "rm-2", "category": "room", "level": "lvl-guid-1", "point": [4500.0, 2000.0], "name": "Dining", "number": "102" }
        }
    });

    // 1. Read BIMCraft -> IR v0.3: room_separator is emitted AND still splits room polygons.
    let mut ir = convert_bimc_project(&base, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();

    let els = ir["elements"].as_array().unwrap();
    let rs_els: Vec<&Value> = els.iter().filter(|e| e["kind"] == "room_separator").collect();
    assert_eq!(rs_els.len(), 1);
    assert_eq!(rs_els[0]["level"], "Level 1");
    assert_eq!(rs_els[0]["curve"]["type"], "line");
    assert_eq!(rs_els[0]["curve"]["start"], json!([3000.0, 0.0, 0.0]));
    assert_eq!(rs_els[0]["curve"]["end"], json!([3000.0, 4000.0, 0.0]));
    assert_eq!(rs_els[0]["extensions"]["bimcraft_guid"], "rs-guid-01");

    let rm1 = els.iter().find(|e| e["kind"] == "room" && e["name"] == "Living").unwrap();
    let rm2 = els.iter().find(|e| e["kind"] == "room" && e["name"] == "Dining").unwrap();
    assert!((rm1["area_m2"].as_f64().unwrap() - 12.0).abs() < 0.05);
    assert!((rm2["area_m2"].as_f64().unwrap() - 12.0).abs() < 0.05);

    // 2. Write IR -> brand new .bimc (no --base): valid RoomSeparator with no `params` key.
    let fresh = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    assert_eq!(fresh.skipped, 0);
    let fresh_rs: Vec<(&String, &Value)> = fresh.project["elements"]
        .as_object()
        .unwrap()
        .iter()
        .filter(|(_, v)| v["category"] == "roomseparator")
        .collect();
    assert_eq!(fresh_rs.len(), 1);
    let fresh_rec = fresh_rs[0].1.as_object().unwrap();
    assert_eq!(fresh_rec["guid"], "rs-guid-01");
    assert_eq!(fresh_rec["start"], json!([3000.0, 0.0]));
    assert_eq!(fresh_rec["end"], json!([3000.0, 4000.0]));
    assert!(!fresh_rec.contains_key("params"), "RoomSeparator must not carry params (deny_unknown_fields)");

    // 3. Move room_separator in IR and write with --base: updates slot "14" in place with same GUID and zero duplicates.
    let mut moved_ir = ir.clone();
    for el in moved_ir["elements"].as_array_mut().unwrap() {
        if el["kind"] == "room_separator" {
            el["curve"]["start"] = json!([2500.0, 0.0, 0.0]);
            el["curve"]["end"] = json!([2500.0, 4000.0, 0.0]);
        }
    }
    let merged = convert_ir_to_bimc_project_with_diagnostics(&moved_ir, Some(base.clone()), None).unwrap();
    let merged_rs: Vec<(&String, &Value)> = merged.project["elements"]
        .as_object()
        .unwrap()
        .iter()
        .filter(|(_, v)| v["category"] == "roomseparator")
        .collect();
    assert_eq!(merged_rs.len(), 1, "must not duplicate roomseparator on --base update");
    assert_eq!(merged_rs[0].0, "14");
    assert_eq!(merged_rs[0].1["guid"], "rs-guid-01");
    assert_eq!(merged_rs[0].1["start"], json!([2500.0, 0.0]));
    assert_eq!(merged_rs[0].1["end"], json!([2500.0, 4000.0]));

    // 4. Revit-origin room_separator (no extensions.bimcraft_guid) written twice with --base updates in place via deterministic GUID.
    let revit_ir_1 = json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": [
            { "sync_key": "level/L1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            {
                "sync_key": "revit/room_separator/42",
                "kind": "room_separator",
                "level": "Level 1",
                "curve": { "type": "line", "start": [0.0, 1000.0, 0.0], "end": [4000.0, 1000.0, 0.0] }
            }
        ]
    });
    let pass1 = convert_ir_to_bimc_project_with_diagnostics(&revit_ir_1, None, None).unwrap();
    let mut revit_ir_2 = revit_ir_1.clone();
    revit_ir_2["elements"][1]["curve"]["end"] = json!([5000.0, 1000.0, 0.0]);
    let pass2 = convert_ir_to_bimc_project_with_diagnostics(&revit_ir_2, Some(pass1.project.clone()), None).unwrap();
    let p2_rs: Vec<(&String, &Value)> = pass2.project["elements"]
        .as_object()
        .unwrap()
        .iter()
        .filter(|(_, v)| v["category"] == "roomseparator")
        .collect();
    assert_eq!(p2_rs.len(), 1, "second --base write of Revit room_separator must update in place");
    assert_eq!(p2_rs[0].1["end"], json!([5000.0, 1000.0]));

    // 5. Tessellated arc room_separator updated on --base to a shorter arc and then to a line prunes stale tail chords.
    let arc_full_ir = json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": [
            { "sync_key": "level/L1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            {
                "sync_key": "revit/room_separator/arc_1",
                "kind": "room_separator",
                "level": "Level 1",
                "curve": {
                    "type": "arc",
                    "start": [0.0, 0.0, 0.0],
                    "mid": [1000.0, 1000.0, 0.0],
                    "end": [2000.0, 0.0, 0.0]
                }
            }
        ]
    });
    let arc_pass1 = convert_ir_to_bimc_project_with_diagnostics(&arc_full_ir, None, None).unwrap();
    let count_rs = |proj: &Value| -> usize {
        proj["elements"]
            .as_object()
            .unwrap()
            .values()
            .filter(|v| v["category"] == "roomseparator")
            .count()
    };
    assert_eq!(count_rs(&arc_pass1.project), 12, "180-deg semicircle tessellates to 12 chords");

    // Shorten arc to ~45 deg (3 chords) -> 9 stale tail chords must be pruned.
    let arc_short_ir = json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": [
            { "sync_key": "level/L1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            {
                "sync_key": "revit/room_separator/arc_1",
                "kind": "room_separator",
                "level": "Level 1",
                "curve": {
                    "type": "arc",
                    "start": [1000.0, 0.0, 0.0],
                    "mid": [923.88, 382.68, 0.0],
                    "end": [707.11, 707.11, 0.0]
                }
            }
        ]
    });
    let arc_pass2 = convert_ir_to_bimc_project_with_diagnostics(
        &arc_short_ir,
        Some(arc_pass1.project.clone()),
        None,
    )
    .unwrap();
    assert_eq!(count_rs(&arc_pass2.project), 3, "shortening arc must prune stale tail chords");

    // Convert arc to straight line (1 segment) -> remaining 2 tail chords must be pruned.
    let line_ir = json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": [
            { "sync_key": "level/L1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            {
                "sync_key": "revit/room_separator/arc_1",
                "kind": "room_separator",
                "level": "Level 1",
                "curve": {
                    "type": "line",
                    "start": [0.0, 0.0, 0.0],
                    "end": [2000.0, 0.0, 0.0]
                }
            }
        ]
    });
    let arc_pass3 = convert_ir_to_bimc_project_with_diagnostics(
        &line_ir,
        Some(arc_pass2.project.clone()),
        None,
    )
    .unwrap();
    assert_eq!(count_rs(&arc_pass3.project), 1, "converting arc to line must prune all tail chords");
}

#[test]
fn arc227_gable_roof_8000x6000_30deg_read_ir_and_geom_ridge_height() {
    let project = json!({
        "uid": 22701,
        "types": {
            "roof": { "Roof 250": { "thickness": 250.0 } }
        },
        "library": {
            "1": { "kind": "type:roof", "name": "Roof 250", "guid": "rtype-250" }
        },
        "elements": {
            "100001": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "100002": { "guid": "lvl-2", "category": "level", "name": "Level 2", "elevation": 3000.0 },
            "100003": {
                "guid": "roof-gable-1",
                "category": "roof",
                "type": "rtype-250",
                "level": "lvl-2",
                "boundary": [[0.0, 0.0], [8000.0, 0.0], [8000.0, 6000.0], [0.0, 6000.0]],
                "slope": 30.0,
                "gable": true,
                "offset": 0.0
            }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();

    let roof = ir["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["kind"] == "roof")
        .expect("roof element");
    assert_eq!(roof["slope_deg"].as_f64(), Some(30.0));

    let edge_slopes = roof["edge_slopes"]
        .as_array()
        .expect("gable roof must emit edge_slopes");
    assert_eq!(edge_slopes.len(), 4);
    assert_eq!(edge_slopes[0]["defines_slope"], json!(true));
    assert_eq!(edge_slopes[0]["slope_deg"].as_f64(), Some(30.0));
    assert_eq!(edge_slopes[1]["defines_slope"], json!(false));
    assert!(edge_slopes[1].get("slope_deg").is_none());
    assert_eq!(edge_slopes[2]["defines_slope"], json!(true));
    assert_eq!(edge_slopes[2]["slope_deg"].as_f64(), Some(30.0));
    assert_eq!(edge_slopes[3]["defines_slope"], json!(false));
    assert!(edge_slopes[3].get("slope_deg").is_none());

    // Build 3D pitched roof mesh via bimmux-geom and verify ridge underside height matches BIMCraft.
    let z_eave = 3000.0;
    let thick = 250.0;
    let mesh = bimmux_geom::build_roof_mesh_from_ir(roof, &[], 1.0, z_eave, thick)
        .expect("pitched roof mesh");
    assert!(bimmux_geom::mesh_is_closed(&mesh), "roof mesh must be closed");

    let expected_ridge_under = z_eave + 3000.0 * 30.0_f64.to_radians().tan();
    let expected_dz = thick / 30.0_f64.to_radians().cos();
    let max_top = mesh.0.iter().map(|v| v[2]).fold(f64::NEG_INFINITY, f64::max);
    let ridge_under = max_top - expected_dz;
    assert!(
        (ridge_under - expected_ridge_under).abs() < 0.1,
        "ridge_under={ridge_under} expected={expected_ridge_under}"
    );
}

#[test]
fn arc227_per_edge_slopes_and_gables_write_without_extensions_and_base_overwrite() {
    // 1. Hand-built IR with edge_slopes and NO extensions (mixed slopes + gables, CW boundary).
    let ir_no_ext = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "test:roof-no-ext" },
        "system_types": [
            { "kind": "roof", "name": "Roof 250", "thickness_mm": 250.0 }
        ],
        "elements": [
            { "sync_key": "lvl/L1", "kind": "level", "name": "Level 1", "elevation": 3000.0 },
            {
                "sync_key": "roof/mixed",
                "kind": "roof",
                "level": "Level 1",
                "type_name": "Roof 250",
                "offset": 0.0,
                "boundary": [
                    { "type": "line", "start": [0.0, 0.0, 3000.0], "end": [8000.0, 0.0, 3000.0] },
                    { "type": "line", "start": [8000.0, 0.0, 3000.0], "end": [8000.0, 6000.0, 3000.0] },
                    { "type": "line", "start": [8000.0, 6000.0, 3000.0], "end": [0.0, 6000.0, 3000.0] },
                    { "type": "line", "start": [0.0, 6000.0, 3000.0], "end": [0.0, 0.0, 3000.0] }
                ],
                "edge_slopes": [
                    { "defines_slope": true, "slope_deg": 25.0 },
                    { "defines_slope": false },
                    { "defines_slope": true, "slope_deg": 40.0 },
                    { "defines_slope": false }
                ]
            }
        ]
    });

    let written = convert_ir_to_bimc_project_with_diagnostics(&ir_no_ext, None, None).unwrap();
    let elems = written.project["elements"].as_object().unwrap();
    let roof = elems
        .values()
        .find(|e| e["category"] == "roof")
        .expect("written roof");
    assert_eq!(roof["slope"].as_f64(), Some(25.0));
    assert_eq!(roof["gables"], json!([1, 3]));
    assert_eq!(roof["slopes"], json!([0.0, 0.0, 40.0, 0.0]));

    // Round-trip back via read -> edge_slopes must match exactly!
    let ir_rt =
        convert_bimc_project(&written.project, None, None, "internal", None, false).unwrap();
    let roof_rt = ir_rt["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["kind"] == "roof")
        .expect("round-trip roof");
    assert_eq!(
        roof_rt["edge_slopes"],
        json!([
            { "defines_slope": true, "slope_deg": 25.0 },
            { "defines_slope": false },
            { "defines_slope": true, "slope_deg": 40.0 },
            { "defines_slope": false }
        ])
    );

    // 2. Writing with --base clears stale gable/gables/slopes when IR supplies uniform slope_deg.
    let base_proj = written.project.clone();
    let roof_sk = roof_rt["sync_key"].as_str().unwrap().to_string();
    let ir_uniform = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "test:roof-base-uniform" },
        "elements": [
            { "sync_key": "lvl/L1", "kind": "level", "name": "Level 1", "elevation": 3000.0 },
            {
                "sync_key": roof_sk,
                "kind": "roof",
                "level": "Level 1",
                "type_name": "Roof 250",
                "offset": 0.0,
                "slope_deg": 35.0,
                "boundary": [
                    { "type": "line", "start": [0.0, 0.0, 3000.0], "end": [8000.0, 0.0, 3000.0] },
                    { "type": "line", "start": [8000.0, 0.0, 3000.0], "end": [8000.0, 6000.0, 3000.0] },
                    { "type": "line", "start": [8000.0, 6000.0, 3000.0], "end": [0.0, 6000.0, 3000.0] },
                    { "type": "line", "start": [0.0, 6000.0, 3000.0], "end": [0.0, 0.0, 3000.0] }
                ],
                "extensions": {
                    "bimcraft_roof_overhang": 400.0
                }
            }
        ]
    });
    let updated =
        convert_ir_to_bimc_project_with_diagnostics(&ir_uniform, Some(base_proj), None).unwrap();
    let upd_roof = updated.project["elements"]
        .as_object()
        .unwrap()
        .values()
        .find(|e| e["category"] == "roof")
        .expect("updated roof");
    assert_eq!(upd_roof["slope"].as_f64(), Some(35.0));
    assert_eq!(upd_roof["overhang"].as_f64(), Some(400.0));
    assert!(upd_roof.get("gable").is_none());
    assert!(upd_roof.get("gables").is_none());
    assert!(upd_roof.get("slopes").is_none());
}

#[test]
fn arc227_roof_unsupported_features_emit_structured_warnings() {
    let project = json!({
        "uid": 22702,
        "types": {
            "roof": { "Roof 250": { "thickness": 250.0 } }
        },
        "library": {
            "1": { "kind": "type:roof", "name": "Roof 250", "guid": "rtype-250" }
        },
        "elements": {
            "100001": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 3000.0 },
            // 1. gable: true on a pentagon (non-rectangle) + plate_offsets
            "100002": {
                "guid": "roof-pentagon",
                "category": "roof",
                "type": "rtype-250",
                "level": "lvl-1",
                "boundary": [[0.0, 0.0], [6000.0, 0.0], [7000.0, 4000.0], [3000.0, 6000.0], [0.0, 4000.0]],
                "slope": 30.0,
                "gable": true,
                "plate_offsets": [0.0, 300.0, 0.0, 0.0, 0.0]
            },
            // 2. sloped courtyard roof
            "100003": {
                "guid": "roof-courtyard",
                "category": "roof",
                "type": "rtype-250",
                "level": "lvl-1",
                "boundary": [[0.0, 0.0], [10000.0, 0.0], [10000.0, 10000.0], [0.0, 10000.0]],
                "courtyards": [[[3000.0, 3000.0], [7000.0, 3000.0], [7000.0, 7000.0], [3000.0, 7000.0]]],
                "slope": 25.0
            },
            // 3. extrusion roof
            "100004": {
                "guid": "roof-extrusion",
                "category": "roof",
                "type": "rtype-250",
                "level": "lvl-1",
                "extrusion": { "line": [[0.0, 0.0], [6000.0, 0.0]], "profile": [[0.0, 0.0], [3000.0, 1500.0], [6000.0, 0.0]], "from": 0.0, "to": 8000.0 }
            }
        }
    });

    let ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    let warns: Vec<&Value> = ir["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["level"] == "warn" && d["code"] == "BIMCRAFT_ROOF_SLOPE_UNSUPPORTED")
        .collect();
    assert_eq!(warns.len(), 3, "expected 3 unsupported-slope roof warnings (extrusion roof is now supported): {warns:#?}");
    assert!(warns.iter().any(|d| d["reason"].as_str().is_some_and(|r| r.contains("non-rectangular"))));
    assert!(warns.iter().any(|d| d["reason"].as_str().is_some_and(|r| r.contains("plate_offsets"))));
    assert!(warns.iter().any(|d| d["reason"].as_str().is_some_and(|r| r.contains("courtyards"))));
    for w in &warns {
        assert!(w["sync_key"].as_str().is_some_and(|s| !s.is_empty()));
        assert_eq!(w["metrics"]["sync_key"], w["sync_key"]);
    }
    // Extrusion roof 100004 must be emitted into elements[] with an `extrusion` object (not dropped).
    let ext_roof = ir["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["extensions"]["bimcraft_guid"].as_str() == Some("roof-extrusion"))
        .expect("extrusion roof must be emitted in elements[]");
    assert!(ext_roof["extrusion"]["profile"].as_array().is_some_and(|a| a.len() == 2));
}

#[test]
fn arc227_write_base_flattens_roof_and_remaps_shaft_notched_edge_slopes() {
    // Case A: flattening a pitched gable roof (IR omits both slope_deg and edge_slopes,
    // matching Revit pull for a flat roof) must clear stale --base slope/gable/gables/slopes.
    let base_pitched = json!({
        "format": 22,
        "name": "Roof Base Flatten",
        "uid": 22703,
        "next_id": 100010,
        "units": "mm",
        "materials": {},
        "families": {},
        "types": { "roof": { "Roof 250": { "thickness": 250.0 } } },
        "library": {
            "1": { "kind": "type:roof", "name": "Roof 250", "guid": "rt-250" }
        },
        "elements": {
            "100001": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 3000.0 },
            "100002": {
                "guid": "roof-base-1",
                "category": "roof",
                "type": "rt-250",
                "level": "lvl-1",
                "boundary": [[0.0, 0.0], [8000.0, 0.0], [8000.0, 6000.0], [0.0, 6000.0]],
                "slope": 30.0,
                "gables": [1, 3],
                "slopes": [25.0, 0.0, 35.0, 0.0],
                "params": { "bimmux_sync_key": "roof/flatten_me" }
            }
        }
    });

    let ir_flat = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "revit:flatten-test" },
        "elements": [
            { "sync_key": "lvl/L1", "kind": "level", "name": "Level 1", "elevation": 3000.0 },
            {
                "sync_key": "roof/flatten_me",
                "kind": "roof",
                "level": "Level 1",
                "type_name": "Roof 250",
                "offset": 0.0,
                "boundary": [
                    { "type": "line", "start": [0.0, 0.0, 3000.0], "end": [8000.0, 0.0, 3000.0] },
                    { "type": "line", "start": [8000.0, 0.0, 3000.0], "end": [8000.0, 6000.0, 3000.0] },
                    { "type": "line", "start": [8000.0, 6000.0, 3000.0], "end": [0.0, 6000.0, 3000.0] },
                    { "type": "line", "start": [0.0, 6000.0, 3000.0], "end": [0.0, 0.0, 3000.0] }
                ]
            }
        ]
    });

    let flattened =
        convert_ir_to_bimc_project_with_diagnostics(&ir_flat, Some(base_pitched), None).unwrap();
    let flat_roof = flattened.project["elements"]
        .as_object()
        .unwrap()
        .values()
        .find(|e| e["guid"] == "roof-base-1")
        .expect("flattened roof");
    assert_eq!(flat_roof.get("slope").and_then(Value::as_f64).unwrap_or(0.0), 0.0);
    assert!(flat_roof.get("gable").is_none());
    assert!(flat_roof.get("gables").is_none());
    assert!(flat_roof.get("slopes").is_none());

    // Case B: shaft-notched 4-edge roof read -> 8-edge notched IR -> write --base must
    // preserve the 4-edge base boundary AND remap edge_slopes back onto indices 0..4!
    let base_notched = json!({
        "format": 22,
        "name": "Roof Shaft Notch",
        "uid": 22704,
        "next_id": 100020,
        "units": "mm",
        "materials": {},
        "families": {},
        "types": { "roof": { "Roof 250": { "thickness": 250.0 } } },
        "library": {
            "1": { "kind": "type:roof", "name": "Roof 250", "guid": "rt-250" }
        },
        "elements": {
            "100001": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "100002": { "guid": "lvl-2", "category": "level", "name": "Level 2", "elevation": 3000.0 },
            "100003": {
                "guid": "roof-notched-1",
                "category": "roof",
                "type": "rt-250",
                "level": "lvl-2",
                "boundary": [[0.0, 0.0], [8000.0, 0.0], [8000.0, 6000.0], [0.0, 6000.0]],
                "slope": 25.0,
                "gables": [1, 3],
                "slopes": [0.0, 0.0, 40.0, 0.0],
                "offset": 0.0
            },
            // Shaft notching edge 0 (y=0, x in [3000..5000]) into an 8-edge notched roof boundary
            "100004": {
                "guid": "shaft-notch-1",
                "category": "shaft",
                "level": "lvl-1",
                "base_offset": -500.0,
                "height": 6500.0,
                "boundary": [[3000.0, -500.0], [5000.0, -500.0], [5000.0, 1500.0], [3000.0, 1500.0]]
            }
        }
    });

    let ir_notched =
        convert_bimc_project(&base_notched, None, None, "internal", None, false).unwrap();
    let ir_roof = ir_notched["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["kind"] == "roof")
        .expect("notched roof in IR");
    let notched_edge_count = ir_roof["boundary"].as_array().unwrap().len();
    assert!(
        notched_edge_count > 4,
        "expected shaft-notched boundary with >4 edges, got {notched_edge_count}"
    );
    assert_eq!(
        ir_roof["edge_slopes"].as_array().unwrap().len(),
        notched_edge_count
    );

    let written_back =
        convert_ir_to_bimc_project_with_diagnostics(&ir_notched, Some(base_notched), None).unwrap();
    let wb_roof = written_back.project["elements"]
        .as_object()
        .unwrap()
        .values()
        .find(|e| e["guid"] == "roof-notched-1")
        .expect("written back notched roof");

    // Base 4-edge boundary preserved AND remapped gables/slopes stay strictly within 0..4!
    assert_eq!(wb_roof["boundary"].as_array().unwrap().len(), 4);
    assert_eq!(wb_roof["slope"].as_f64(), Some(25.0));
    assert_eq!(wb_roof["gables"], json!([1, 3]));
    assert_eq!(wb_roof["slopes"], json!([0.0, 0.0, 40.0, 0.0]));
}

#[test]
fn arc234_room_bounding_roundtrip_across_walls_slabs_columns_and_base_clear() {
    let base_project = json!({
        "format": 22,
        "name": "Room Bounding Synthetic",
        "uid": 23401,
        "next_id": 100020,
        "units": "mm",
        "materials": {},
        "families": {},
        "types": {
            "wall": { "Generic 200": { "thickness": 200.0 } },
            "floor": { "Slab 200": { "thickness": 200.0 } },
            "ceiling": { "Ceil 20": { "thickness": 20.0 } },
            "roof": { "Roof 250": { "thickness": 250.0 } },
            "column": { "Col 400": { "width": 400.0, "depth": 400.0, "round": false } }
        },
        "library": {
            "1": { "kind": "type:wall", "name": "Generic 200", "guid": "wt-200" },
            "2": { "kind": "type:floor", "name": "Slab 200", "guid": "ft-200" },
            "3": { "kind": "type:ceiling", "name": "Ceil 20", "guid": "ct-20" },
            "4": { "kind": "type:roof", "name": "Roof 250", "guid": "rt-250" },
            "5": { "kind": "type:column", "name": "Col 400", "guid": "colt-400" }
        },
        "elements": {
            "100001": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "100002": {
                "guid": "w-rb-false",
                "category": "wall",
                "type": "wt-200",
                "level": "lvl-1",
                "start": [0.0, 0.0],
                "end": [5000.0, 0.0],
                "height": 3000.0,
                "room_bounding": false
            },
            "100003": {
                "guid": "w-rb-default",
                "category": "wall",
                "type": "wt-200",
                "level": "lvl-1",
                "start": [0.0, 3000.0],
                "end": [5000.0, 3000.0],
                "height": 3000.0
            },
            "100004": {
                "guid": "fl-rb-false",
                "category": "floor",
                "type": "ft-200",
                "level": "lvl-1",
                "boundary": [[0.0, 0.0], [5000.0, 0.0], [5000.0, 3000.0], [0.0, 3000.0]],
                "room_bounding": false
            },
            "100005": {
                "guid": "cl-rb-false",
                "category": "ceiling",
                "type": "ct-20",
                "level": "lvl-1",
                "offset": 2700.0,
                "boundary": [[0.0, 0.0], [5000.0, 0.0], [5000.0, 3000.0], [0.0, 3000.0]],
                "room_bounding": false
            },
            "100006": {
                "guid": "rf-rb-false",
                "category": "roof",
                "type": "rt-250",
                "level": "lvl-1",
                "offset": 3000.0,
                "boundary": [[0.0, 0.0], [5000.0, 0.0], [5000.0, 3000.0], [0.0, 3000.0]],
                "room_bounding": false
            },
            "100007": {
                "guid": "col-rb-false",
                "category": "column",
                "type": "colt-400",
                "level": "lvl-1",
                "at": [2500.0, 1500.0],
                "height": 3000.0,
                "room_bounding": false
            }
        }
    });

    // 1. Read: BIMCraft room_bounding: false -> IR room_bounding: false; default omitted
    let ir = convert_bimc_project(&base_project, None, None, "internal", None, false).unwrap();
    let els = ir["elements"].as_array().unwrap();
    let find_ir = |guid: &str| {
        els.iter()
            .find(|e| e["extensions"]["bimcraft_guid"].as_str() == Some(guid))
            .unwrap_or_else(|| panic!("missing IR element for guid {guid}"))
    };
    assert_eq!(find_ir("w-rb-false").get("room_bounding"), Some(&json!(false)));
    assert_eq!(find_ir("w-rb-default").get("room_bounding"), None);
    assert_eq!(find_ir("fl-rb-false").get("room_bounding"), Some(&json!(false)));
    assert_eq!(find_ir("cl-rb-false").get("room_bounding"), Some(&json!(false)));
    assert_eq!(find_ir("rf-rb-false").get("room_bounding"), Some(&json!(false)));
    assert_eq!(find_ir("col-rb-false").get("room_bounding"), Some(&json!(false)));

    // 2. Write back (fresh): preserves room_bounding: false, omits when default true
    let fresh = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    fn find_bimc<'a>(proj: &'a Value, guid: &str) -> &'a Value {
        proj["elements"]
            .as_object()
            .unwrap()
            .values()
            .find(|e| e["guid"].as_str() == Some(guid))
            .unwrap_or_else(|| panic!("missing .bimc element for guid {guid}"))
    }
    assert_eq!(find_bimc(&fresh.project, "w-rb-false").get("room_bounding"), Some(&json!(false)));
    assert_eq!(find_bimc(&fresh.project, "w-rb-default").get("room_bounding"), None);
    assert_eq!(find_bimc(&fresh.project, "fl-rb-false").get("room_bounding"), Some(&json!(false)));
    assert_eq!(find_bimc(&fresh.project, "cl-rb-false").get("room_bounding"), Some(&json!(false)));
    assert_eq!(find_bimc(&fresh.project, "rf-rb-false").get("room_bounding"), Some(&json!(false)));
    assert_eq!(find_bimc(&fresh.project, "col-rb-false").get("room_bounding"), Some(&json!(false)));

    // 3. Flip room_bounding to true (explicit) on wall & omitted (default true) on floor/column with --base:
    //    stale "room_bounding": false in base must be cleared!
    let mut ir_flipped = ir.clone();
    for el in ir_flipped["elements"].as_array_mut().unwrap() {
        match el["extensions"]["bimcraft_guid"].as_str() {
            Some("w-rb-false") => {
                el.as_object_mut()
                    .unwrap()
                    .insert("room_bounding".to_string(), json!(true));
            }
            Some("fl-rb-false") | Some("col-rb-false") => {
                el.as_object_mut().unwrap().remove("room_bounding");
            }
            _ => {}
        }
    }
    let updated =
        convert_ir_to_bimc_project_with_diagnostics(&ir_flipped, Some(base_project), None).unwrap();
    assert_eq!(find_bimc(&updated.project, "w-rb-false").get("room_bounding"), None);
    assert_eq!(find_bimc(&updated.project, "fl-rb-false").get("room_bounding"), None);
    assert_eq!(find_bimc(&updated.project, "col-rb-false").get("room_bounding"), None);
    // Unchanged elements stay room_bounding: false
    assert_eq!(find_bimc(&updated.project, "cl-rb-false").get("room_bounding"), Some(&json!(false)));
    assert_eq!(find_bimc(&updated.project, "rf-rb-false").get("room_bounding"), Some(&json!(false)));
}
