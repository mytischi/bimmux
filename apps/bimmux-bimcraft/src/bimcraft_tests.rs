use super::*;

#[test]
fn room_boundary_order_is_stable_across_calls() {
    // ARC-124: HashSet iteration order used to shift the first vertex and change content_hash.
    let segs = [
        ([0.0, 0.0], [6000.0, 0.0], 200.0),
        ([6000.0, 0.0], [6000.0, 4000.0], 200.0),
        ([6000.0, 4000.0], [0.0, 4000.0], 200.0),
        ([0.0, 4000.0], [0.0, 0.0], 200.0),
        ([3000.0, 0.0], [3000.0, 4000.0], 100.0),
    ];
    let first = compute_room_boundary_polygon([1000.0, 1000.0], &segs, true).expect("enclosed room");
    for _ in 0..32 {
        let next = compute_room_boundary_polygon([1000.0, 1000.0], &segs, true).expect("enclosed room");
        assert_eq!(first.0, next.0);
    }
}

#[test]
fn converts_minimal_bimcraft_project_to_ir_v03() {
    let project = json!({
        "uid": 424242,
        "materials": {
            "Brick": { "color": [178, 92, 70], "density": 1800.0 }
        },
        "types": {
            "wall": {
                "Ext 300": {
                    "thickness": 300.0,
                    "layers": [
                        { "function": "finish", "material": "mat-guid-1", "thickness": 100.0 },
                        { "function": "structure", "material": "mat-guid-1", "thickness": 200.0 }
                    ]
                }
            }
        },
        "library": {
            "1": { "kind": "material", "name": "Brick", "guid": "mat-guid-1" },
            "2": { "kind": "type:wall", "name": "Ext 300", "guid": "wtype-1" },
            "3": { "kind": "family", "name": "Single Door", "guid": "fam-door-1" },
            "4": { "kind": "family-type", "name": "Single Door: 900 x 2100", "guid": "ftype-door-1" }
        },
        "families": {
            "Single Door": {
                "category": "door",
                "parameters": [
                    { "name": "Width", "kind": "length", "value": 900.0 },
                    { "name": "Height", "kind": "length", "value": 2100.0 },
                    { "name": "Frame Width", "kind": "length", "value": 50.0 }
                ],
                "types": {
                    "900 x 2100": { "Width": 900.0, "Height": 2100.0 }
                },
                "symbols": [
                    {
                        "line": [["-Width / 2 + Frame Width", "Wall Thickness / 2"], ["-Width / 2 + Frame Width", "Wall Thickness / 2 + Width - 2 * Frame Width"]],
                        "subcategory": "Opening"
                    },
                    {
                        "arc": { "centre": ["-Width / 2 + Frame Width", "Wall Thickness / 2"], "radius": "Width - 2 * Frame Width", "from": 0.0, "to": 90.0 },
                        "subcategory": "Opening"
                    }
                ]
            }
        },
        "elements": {
            "100000": { "guid": "lvl-guid-01", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "100001": { "guid": "wall-guid-01", "category": "wall", "type": "wtype-1", "level": "lvl-guid-01", "start": [0.0, 0.0], "end": [6000.0, 0.0], "height": 3000.0, "base_offset": 150.0 },
            "100002": { "guid": "door-guid-01", "category": "door", "family": "fam-door-1", "type": "ftype-door-1", "host": "wall-guid-01", "offset": 2000.0, "sill": 0.0, "mark": "D-01", "flip_facing": false, "flip_hand": false },
            "100003": { "guid": "nested-guid-01", "category": "nested", "host": "door-guid-01" }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();

    assert_eq!(ir["schema_version"], "0.3");
    assert_eq!(ir["source"]["tool"], "bimcraft");
    assert_eq!(ir["source"]["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(ir["materials"].as_array().unwrap().len(), 1);
    assert_eq!(ir["system_types"].as_array().unwrap().len(), 1);
    assert_eq!(ir["family_definitions"].as_array().unwrap().len(), 1);

    let fdef = &ir["family_definitions"][0];
    assert_eq!(fdef["category"], "OST_Doors");
    assert_eq!(fdef["hosting"], "wall_opening");
    let syms = fdef["symbols_2d"].as_array().unwrap();
    assert_eq!(syms.len(), 2);
    assert_eq!(syms[0]["type"], "line");
    assert!((syms[0]["start"][0].as_f64().unwrap() - (-400.0)).abs() < 1e-6);
    assert_eq!(syms[1]["type"], "arc");
    assert!((syms[1]["radius"].as_f64().unwrap() - 800.0).abs() < 1e-6);

    // Nested element must be excluded (only level + wall + door = 3 elements)
    let els = ir["elements"].as_array().unwrap();
    assert_eq!(els.len(), 3);
    let door = els.iter().find(|e| e["kind"] == "family_instance").unwrap();
    assert_eq!(door["sill_height"], 150.0);
    assert_eq!(door["location"][0], 2000.0);
    assert_eq!(door["location"][2], 150.0);
    assert_eq!(door["parameters"]["Mark"], "D-01");
}

#[test]
fn emits_parametric_forms_voids_xz_planes_and_min_exprs() {
    let project = json!({
        "uid": 777,
        "materials": {
            "Timber": { "color": [170, 125, 80] },
            "Glass": { "color": [166, 200, 228], "transparency": 70 }
        },
        "library": {
            "1": { "kind": "material", "name": "Timber", "guid": "m-timber" },
            "2": { "kind": "material", "name": "Glass", "guid": "m-glass" },
            "3": { "kind": "family", "name": "Casement Window", "guid": "f-win" },
            "4": { "kind": "family-type", "name": "Casement Window: 1200 x 1500", "guid": "ft-win" },
            "5": { "kind": "family", "name": "Bed", "guid": "f-bed" },
            "6": { "kind": "family-type", "name": "Bed: 1600 x 2000", "guid": "ft-bed" }
        },
        "families": {
            "Casement Window": {
                "category": "window",
                "parameters": [
                    { "name": "Width", "kind": "length", "value": 1200.0 },
                    { "name": "Height", "kind": "length", "value": 1500.0 },
                    { "name": "Frame Width", "kind": "length", "value": 50.0 },
                    { "name": "Frame Depth", "kind": "length", "value": 90.0 },
                    { "name": "Frame Material", "kind": "material", "value": "m-timber" }
                ],
                "types": { "1200 x 1500": { "Width": 1200.0, "Height": 1500.0 } },
                "planes": [
                    { "guid": "p-xy", "name": "Ref. Level", "reference": "bottom", "level": true }
                ],
                "forms": [
                    {
                        "host": { "plane": "p-xy" },
                        "sketch": [
                            { "start": ["-Width / 2", "-min(Frame Depth, Wall Thickness) / 2"], "end": ["-Width / 2 + Frame Width", "-min(Frame Depth, Wall Thickness) / 2"] },
                            { "start": ["-Width / 2 + Frame Width", "-min(Frame Depth, Wall Thickness) / 2"], "end": ["-Width / 2 + Frame Width", "min(Frame Depth, Wall Thickness) / 2"] },
                            { "start": ["-Width / 2 + Frame Width", "min(Frame Depth, Wall Thickness) / 2"], "end": ["-Width / 2", "min(Frame Depth, Wall Thickness) / 2"] },
                            { "start": ["-Width / 2", "min(Frame Depth, Wall Thickness) / 2"], "end": ["-Width / 2", "-min(Frame Depth, Wall Thickness) / 2"] }
                        ],
                        "from": "0",
                        "to": "Height",
                        "material": "Frame Material"
                    },
                    {
                        "host": { "plane": "p-xy" },
                        "sketch": [
                            { "start": ["-Width / 2 + Frame Width", "-20"], "end": ["-1", "-20"] },
                            { "start": ["-1", "-20"], "end": ["-1", "20"] },
                            { "start": ["-1", "20"], "end": ["-Width / 2 + Frame Width", "20"] },
                            { "start": ["-Width / 2 + Frame Width", "20"], "end": ["-Width / 2 + Frame Width", "-20"] }
                        ],
                        "from": "Frame Width",
                        "to": "Height - Frame Width",
                        "material": "Frame Material"
                    },
                    {
                        "host": { "plane": "p-xy" },
                        "void": true,
                        "sketch": [
                            { "start": ["-Width / 2 + Frame Width + 40", "-30"], "end": ["-21", "-30"] },
                            { "start": ["-21", "-30"], "end": ["-21", "30"] },
                            { "start": ["-21", "30"], "end": ["-Width / 2 + Frame Width + 40", "30"] },
                            { "start": ["-Width / 2 + Frame Width + 40", "30"], "end": ["-Width / 2 + Frame Width + 40", "-30"] }
                        ],
                        "from": "Frame Width + 40",
                        "to": "Height - Frame Width - 40"
                    },
                    {
                        "host": { "plane": "p-xy" },
                        "sketch": [
                            { "start": ["-Width / 2 + Frame Width + 40", "-3"], "end": ["-21", "-3"] },
                            { "start": ["-21", "-3"], "end": ["-21", "3"] },
                            { "start": ["-21", "3"], "end": ["-Width / 2 + Frame Width + 40", "3"] },
                            { "start": ["-Width / 2 + Frame Width + 40", "3"], "end": ["-Width / 2 + Frame Width + 40", "-3"] }
                        ],
                        "from": "Frame Width + 40",
                        "to": "Height - Frame Width - 40",
                        "material": "m-glass"
                    }
                ]
            },
            "Bed": {
                "category": "furniture",
                "parameters": [
                    { "name": "Width", "kind": "length", "value": 1600.0 },
                    { "name": "Height", "kind": "length", "value": 450.0 },
                    { "name": "Headboard Height", "kind": "length", "value": 900.0 },
                    { "name": "Material", "kind": "material", "value": "m-timber" }
                ],
                "types": { "1600 x 2000": {} },
                "planes": [
                    { "guid": "p-xy", "name": "Ref. Level", "reference": "bottom", "level": true },
                    { "guid": "p-xz", "name": "Center (Front/Back)", "reference": "center_front_back" }
                ],
                "forms": [
                    {
                        "host": { "plane": "p-xz" },
                        "sketch": [
                            { "start": ["-(Width / 2)", 0.0], "end": ["Width / 2", 0.0] },
                            { "start": ["Width / 2", 0.0], "end": ["Width / 2", "Headboard Height"] },
                            { "start": ["Width / 2", "Headboard Height"], "end": ["-(Width / 2)", "Headboard Height"] },
                            { "start": ["-(Width / 2)", "Headboard Height"], "end": ["-(Width / 2)", 0.0] }
                        ],
                        "from": 0.0,
                        "to": 60.0,
                        "material": "Material"
                    },
                    {
                        "host": { "plane": "p-xy" },
                        "visible": "Width > 1200",
                        "sketch": [
                            { "start": ["-(Width) / 2 + 80", -500.0], "end": ["-40", -500.0] },
                            { "start": ["-40", -500.0], "end": ["-40", -100.0] },
                            { "start": ["-40", -100.0], "end": ["-(Width) / 2 + 80", -100.0] },
                            { "start": ["-(Width) / 2 + 80", -100.0], "end": ["-(Width) / 2 + 80", -500.0] }
                        ],
                        "from": "Height",
                        "to": "Height + 120",
                        "material": "m-timber"
                    }
                ]
            }
        },
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "2": { "guid": "wall-1", "category": "wall", "level": "lvl-1", "start": [0.0, 0.0], "end": [5000.0, 0.0], "height": 3000.0 },
            "3": { "guid": "win-1", "category": "window", "family": "f-win", "type": "ft-win", "host": "wall-1", "offset": 2500.0, "sill": 900.0 },
            "4": { "guid": "bed-1", "category": "component", "family": "f-bed", "type": "ft-bed", "level": "lvl-1", "at": [2000.0, 2000.0] }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();

    let fdefs = ir["family_definitions"].as_array().unwrap();
    let win = fdefs.iter().find(|f| f["name"] == "Casement Window").unwrap();
    assert_eq!(win["resolve"]["policy"], json!(["library", "parametric", "baked"]));
    let wforms = win["parametric"]["forms"].as_array().unwrap();
    assert_eq!(wforms.len(), 4);
    assert_eq!(wforms[0]["kind"], "box_extrusion");
    assert_eq!(wforms[0]["material_param"], "Frame Material");
    assert_eq!(wforms[0]["subcategory"], "frame");
    assert_eq!(wforms[2]["is_void"], true);
    assert_eq!(wforms[2]["cuts_form_ids"], json!(["form_1"]));
    assert_eq!(wforms[3]["material"], "Glass");
    assert_eq!(wforms[3]["subcategory"], "glass");

    let bed = fdefs.iter().find(|f| f["name"] == "Bed").unwrap();
    let bforms = bed["parametric"]["forms"].as_array().unwrap();
    assert_eq!(bforms.len(), 2);
    // Xz plane has normal -Y, so from=0..to=60 maps to y0=-60, y1=0 and z0=0..z1=Headboard Height!
    assert_eq!(bforms[0]["y0"], "-60");
    assert_eq!(bforms[0]["y1"], "0");
    assert_eq!(bforms[0]["z1"], "Headboard Height");
    assert_eq!(bforms[1]["visible"], "Width > 1200");
}

#[test]
fn emits_nested_shared_dag_face_adaptive_mep_and_provenance() {
    let shared_handle_v1 = json!({
        "category": "generic",
        "shared": true,
        "parameters": [
            { "name": "Handle Length", "kind": "length", "instance": true, "value": 120.0 }
        ],
        "types": { "Standard": {} },
        "planes": [{ "guid": "p-xy", "name": "Ref. Level", "reference": "bottom", "level": true }],
        "forms": [{
            "host": { "plane": "p-xy" },
            "sketch": [
                { "start": [-10.0, -10.0], "end": ["Handle Length", -10.0] },
                { "start": ["Handle Length", -10.0], "end": ["Handle Length", 10.0] },
                { "start": ["Handle Length", 10.0], "end": [-10.0, 10.0] },
                { "start": [-10.0, 10.0], "end": [-10.0, -10.0] }
            ],
            "from": 0.0,
            "to": 20.0
        }]
    });

    let project = json!({
        "uid": 9901,
        "library": {
            "1": { "kind": "family", "name": "Cabinet Assembly", "guid": "f-cab" },
            "2": { "kind": "family-type", "name": "Cabinet Assembly: 900", "guid": "ft-cab" },
            "3": { "kind": "family", "name": "Wall Sconce", "guid": "f-sconce" },
            "4": { "kind": "family-type", "name": "Wall Sconce: LED", "guid": "ft-sconce" },
            "5": { "kind": "family", "name": "Adaptive Panel", "guid": "f-adp" },
            "6": { "kind": "family-type", "name": "Adaptive Panel: Quad", "guid": "ft-adp" },
            "7": { "kind": "family", "name": "Imported Pump", "guid": "f-pump" },
            "8": { "kind": "family-type", "name": "Imported Pump: Default", "guid": "ft-pump" }
        },
        "families": {
            "Cabinet Assembly": {
                "category": "casework",
                "parameters": [
                    { "name": "Width", "kind": "length", "value": 900.0 },
                    { "name": "Hardware Choice", "kind": "family_type", "of": "generic" }
                ],
                "types": { "900": { "Width": 900.0 } },
                "nested": [
                    { "name": "Door Pull", "family": shared_handle_v1 }
                ],
                "nested_instances": [
                    {
                        "guid": "ni-pull-1",
                        "family": "Door Pull",
                        "type": "Standard",
                        "at": ["Width / 2 - 50", 300.0],
                        "offset": 800.0,
                        "angle": 90.0,
                        "label": "Hardware Choice",
                        "params": { "Handle Length": "Width / 6" }
                    }
                ],
                "forms": []
            },
            "Wall Sconce": {
                "category": "lighting",
                "work_plane_based": true,
                "always_vertical": false,
                "types": { "LED": {} },
                "connectors": [
                    {
                        "name": "Power",
                        "kind": "power",
                        "system": "power-balanced",
                        "at": [0.0, 0.0, 100.0],
                        "direction": [0.0, -1.0, 0.0],
                        "poles": 1,
                        "voltage": 230.0,
                        "load_va": 18.0,
                        "power_factor": 0.95
                    },
                    {
                        "name": "Cold Water",
                        "kind": "pipe",
                        "domain": "cold",
                        "flow": "in",
                        "at": [0.0, 0.0, 50.0],
                        "direction": [0.0, 0.0, -1.0],
                        "size": 20.0
                    }
                ],
                "forms": []
            },
            "Adaptive Panel": {
                "category": "generic",
                "types": { "Quad": {} },
                "adaptive": {
                    "nodes": [
                        { "id": "p1", "operation": { "kind": "point", "host": { "type": "adaptive", "number": 1, "frame": { "origin": [0.0, 0.0, 0.0] } } } },
                        { "id": "p2", "operation": { "kind": "point", "host": { "type": "adaptive", "number": 2, "frame": { "origin": [1000.0, 0.0, 0.0] } } } },
                        { "id": "p3", "operation": { "kind": "point", "host": { "type": "adaptive", "number": 3, "frame": { "origin": [1000.0, 1000.0, 0.0] } } } },
                        { "id": "p4", "operation": { "kind": "point", "host": { "type": "adaptive", "number": 4, "frame": { "origin": [0.0, 1000.0, 0.0] } } } },
                        { "id": "loop", "operation": { "kind": "polyline", "points": ["p1", "p2", "p3", "p4"], "closed": true } },
                        { "id": "surf", "operation": { "kind": "patch", "chain": "loop" } }
                    ]
                },
                "forms": []
            },
            "Imported Pump": {
                "category": "equipment",
                "source": { "path": "C:\\vendor\\pump.rvt" },
                "types": { "Default": {} },
                "forms": [{
                    "mesh": [[[0.0,0.0,0.0],[200.0,0.0,0.0],[0.0,200.0,0.0]], [[0.0,0.0,0.0],[0.0,200.0,0.0],[0.0,0.0,200.0]]]
                }]
            }
        },
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "2": { "guid": "wall-1", "category": "wall", "level": "lvl-1", "start": [0.0, 0.0], "end": [5000.0, 0.0], "height": 3000.0 },
            "3": { "guid": "cab-1", "category": "component", "family": "f-cab", "type": "ft-cab", "level": "lvl-1", "at": [1000.0, 1000.0] },
            "4": { "guid": "nested-1", "category": "nested", "host": "cab-1" },
            "5": {
                "guid": "sconce-1",
                "category": "component",
                "family": "f-sconce",
                "type": "ft-sconce",
                "level": "lvl-1",
                "at": [2000.0, 0.0],
                "offset": 1800.0,
                "host": { "host": { "face": { "element": "wall-1", "face": "exterior" } }, "uv": [2000.0, 1800.0], "offset": 0.0 }
            },
            "6": {
                "guid": "adp-1",
                "category": "component",
                "family": "f-adp",
                "type": "ft-adp",
                "level": "lvl-1",
                "adaptive": {
                    "frames": {
                        "1": { "origin": [0.0, 0.0, 0.0] },
                        "2": { "origin": [1200.0, 0.0, 0.0] },
                        "3": { "origin": [1200.0, 1200.0, 300.0] },
                        "4": { "origin": [0.0, 1200.0, 300.0] }
                    }
                }
            },
            "7": { "guid": "pump-1", "category": "component", "family": "f-pump", "type": "ft-pump", "level": "lvl-1", "at": [3500.0, 1000.0] }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();

    let fdefs = ir["family_definitions"].as_array().unwrap();
    // Post-order DAG: shared leaf `Door Pull` MUST appear BEFORE parent `Cabinet Assembly`!
    let pull_idx = fdefs.iter().position(|f| f["name"] == "Door Pull").unwrap();
    let cab_idx = fdefs.iter().position(|f| f["name"] == "Cabinet Assembly").unwrap();
    assert!(pull_idx < cab_idx);
    assert_eq!(fdefs[pull_idx]["shared"], true);
    let cab = &fdefs[cab_idx];
    assert_eq!(cab["depends_on"][0], fdefs[pull_idx]["key"]);
    assert_eq!(cab["nested_instances"][0]["label_param"], "Hardware Choice");
    assert_eq!(cab["nested_instances"][0]["params"]["Handle Length"], "Width / 6");

    // Face-hosted work-plane-based sconce + Pipe & Power connectors
    let sconce = fdefs.iter().find(|f| f["name"] == "Wall Sconce").unwrap();
    assert_eq!(sconce["work_plane_based"], true);
    assert_eq!(sconce["always_vertical"], false);
    assert_eq!(sconce["connectors"].as_array().unwrap().len(), 2);
    assert_eq!(sconce["connectors"][0]["kind"], "power");
    assert_eq!(sconce["connectors"][1]["kind"], "pipe");

    // Adaptive family + 4-point placement
    let adp = fdefs.iter().find(|f| f["name"] == "Adaptive Panel").unwrap();
    assert_eq!(adp["hosting"], "adaptive");
    assert_eq!(adp["adaptive"]["placement_points"].as_array().unwrap().len(), 4);

    // Provenance guard metadata on .rvt mesh-only import
    let pump = fdefs.iter().find(|f| f["name"] == "Imported Pump").unwrap();
    assert_eq!(pump["provenance"]["source_format"], "rvt_import");
    assert_eq!(pump["provenance"]["has_mesh_only"], true);

    // Element::Nested suppressed, face host + adaptive points preserved
    let els = ir["elements"].as_array().unwrap();
    assert_eq!(els.len(), 6); // level + wall + cab + sconce + adp + pump (no nested-1!)
    let sconce_el = els.iter().find(|e| e["family_name"] == "Wall Sconce").unwrap();
    assert_eq!(sconce_el["host_face"]["face"], "exterior");
    let adp_el = els.iter().find(|e| e["family_name"] == "Adaptive Panel").unwrap();
    assert_eq!(adp_el["adaptive_points"].as_array().unwrap().len(), 4);
}

#[test]
fn lossless_roundtrip_write_zip_and_read_back_preserves_sync_key_and_unique_id() {
    let pulled_ir = json!({
        "schema_version": "0.3",
        "units": "mm",
        "source": { "id": "revit:tower", "tool": "revit" },
        "elements": [
            {
                "sync_key": "revit/level/1001",
                "kind": "level",
                "name": "Level 1",
                "elevation": 0.0,
                "revit": { "unique_id": "uid-lvl-001" }
            },
            {
                "sync_key": "studio/wall/core_north",
                "kind": "wall",
                "level": "Level 1",
                "type_name": "Exterior 300mm",
                "height": 3200.0,
                "base_offset": 0.0,
                "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [6000.0, 0.0, 0.0] },
                "parameters": { "Mark": "W-01" },
                "revit": { "unique_id": "7a8b9c0d-1111-2222-3333-444455556666-0001002a" }
            },
            {
                "sync_key": "studio/door/main_entry",
                "kind": "family_instance",
                "family_name": "Single Door",
                "type_name": "900 x 2100",
                "level": "Level 1",
                "host_sync_key": "studio/wall/core_north",
                "location": [2500.0, 0.0, 0.0],
                "sill_height": 0.0,
                "revit": { "unique_id": "7a8b9c0d-1111-2222-3333-444455556666-0001009b", "category": "Doors" }
            }
        ]
    });

    let (project, written, updated) =
        convert_ir_to_bimc_project(&pulled_ir, None, Some("Tower RT")).unwrap();
    assert_eq!(written, 3);
    assert_eq!(updated, 0);
    assert_eq!(project["parameters"]["bimmux_sync_key"]["read_only"], true);
    assert_eq!(project["parameters"]["revit_unique_id"]["read_only"], true);

    // Write as real BIMCraft ZIP container and read back!
    let tmp = std::env::temp_dir().join("bimmux_stage3_roundtrip_test.bimc");
    write_bimc_file(&tmp, &project, false).unwrap();
    let reloaded = read_bimc_json(&tmp).unwrap();
    let _ = fs::remove_file(&tmp);

    let mut rt_ir = convert_bimc_project(&reloaded, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut rt_ir).unwrap();

    let els = rt_ir["elements"].as_array().unwrap();
    let wall = els.iter().find(|e| e["kind"] == "wall").unwrap();
    assert_eq!(wall["sync_key"], "studio/wall/core_north");
    assert_eq!(wall["revit"]["unique_id"], "7a8b9c0d-1111-2222-3333-444455556666-0001002a");
    assert_eq!(wall["parameters"]["Mark"], "W-01");
    assert!(wall["parameters"].get("bimmux_sync_key").is_none());

    let door = els.iter().find(|e| e["kind"] == "family_instance").unwrap();
    assert_eq!(door["sync_key"], "studio/door/main_entry");
    assert_eq!(door["revit"]["unique_id"], "7a8b9c0d-1111-2222-3333-444455556666-0001009b");
    assert_eq!(door["host_sync_key"], "studio/wall/core_north");

    // Verify --base merge updates existing wall in-place without duplicating elements
    let (merged, m_written, m_updated) =
        convert_ir_to_bimc_project(&pulled_ir, Some(reloaded), None).unwrap();
    assert_eq!(m_written, 3);
    assert_eq!(m_updated, 3);
    assert_eq!(merged["elements"].as_object().unwrap().len(), 3);
}

#[test]
fn reads_room_areas_custom_params_mass_and_property_line() {
    let project = json!({
        "format": 22,
        "room_area": "centerline",
        "types": {
            "wall": {
                "Ext200": { "thickness": 200.0 }
            }
        },
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "2": { "guid": "lvl-2", "category": "level", "name": "Level 2", "elevation": 3000.0 },
            "3": { "guid": "lvl-3", "category": "level", "name": "Level 3", "elevation": 6000.0 },
            // 6m x 4m room split into two 3m x 4m rooms by a roomseparator at x=3000
            "10": { "guid": "w1", "category": "wall", "type": "Ext200", "level": "lvl-1", "start": [0.0, 0.0], "end": [6000.0, 0.0] },
            "11": { "guid": "w2", "category": "wall", "type": "Ext200", "level": "lvl-1", "start": [6000.0, 0.0], "end": [6000.0, 4000.0] },
            "12": { "guid": "w3", "category": "wall", "type": "Ext200", "level": "lvl-1", "start": [6000.0, 4000.0], "end": [0.0, 4000.0] },
            "13": { "guid": "w4", "category": "wall", "type": "Ext200", "level": "lvl-1", "start": [0.0, 4000.0], "end": [0.0, 0.0] },
            "14": { "guid": "rs1", "category": "roomseparator", "level": "lvl-1", "start": [3000.0, 0.0], "end": [3000.0, 4000.0] },
            "20": {
                "guid": "rm1",
                "category": "room",
                "level": "lvl-1",
                "top_level": "lvl-2",
                "limit_offset": 0.0,
                "point": [1500.0, 2000.0],
                "name": "Living",
                "number": "101",
                "params": { "Apt_No": "A-01", "Apt_Type": "1К", "Area_Coeff": 1.0 }
            },
            "21": {
                "guid": "rm2",
                "category": "room",
                "level": "lvl-1",
                "top_level": "lvl-2",
                "limit_offset": 0.0,
                "point": [4500.0, 2000.0],
                "name": "Loggia",
                "number": "102",
                "params": { "Apt_No": "A-01", "Apt_Type": "1К", "Area_Coeff": 0.5 }
            },
            "30": {
                "guid": "ms1",
                "category": "mass",
                "name": "Tower A",
                "level": "lvl-1",
                "top_level": "lvl-3",
                "boundary": [[0.0, 0.0], [10000.0, 0.0], [10000.0, 10000.0], [0.0, 10000.0]],
                "params": { "Zone_Purpose": "Residential" }
            },
            "40": {
                "guid": "pl1",
                "category": "propertyline",
                "name": "Site Lot 1",
                "level": "lvl-1",
                "points": [[0.0, 0.0], [20000.0, 0.0], [20000.0, 15000.0], [0.0, 15000.0]]
            }
        }
    });

    let ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    let els = ir["elements"].as_array().unwrap();

    let rm1 = els.iter().find(|e| e["kind"] == "room" && e["name"] == "Living").unwrap();
    assert!((rm1["area_m2"].as_f64().unwrap() - 12.0).abs() < 0.05, "rm1={:?}", rm1);
    assert!((rm1["volume_m3"].as_f64().unwrap() - 36.0).abs() < 0.1);
    assert_eq!(rm1["parameters"]["Apt_No"], "A-01");
    assert_eq!(rm1["parameters"]["Apt_Type"], "1К");
    assert_eq!(rm1["parameters"]["Area_Coeff"], 1.0);

    let rm2 = els.iter().find(|e| e["kind"] == "room" && e["name"] == "Loggia").unwrap();
    assert!((rm2["area_m2"].as_f64().unwrap() - 12.0).abs() < 0.05);
    assert_eq!(rm2["parameters"]["Area_Coeff"], 0.5);

    let mass = els.iter().find(|e| e["kind"] == "mass").unwrap();
    // 10m x 10m across 2 levels (0m, 3m) = 200 m2 total slices, 600 m3 volume
    assert!((mass["area_m2"].as_f64().unwrap() - 200.0).abs() < 0.1);
    assert!((mass["volume_m3"].as_f64().unwrap() - 600.0).abs() < 0.1);
    assert_eq!(mass["mass_slices"].as_array().unwrap().len(), 2);
    assert_eq!(mass["parameters"]["Zone_Purpose"], "Residential");

    let plot = els.iter().find(|e| e["kind"] == "property_line").unwrap();
    assert!((plot["area_m2"].as_f64().unwrap() - 300.0).abs() < 0.1);
}

fn signed_mesh_volume(mesh: &Value) -> f64 {
    let verts = mesh["vertices"].as_array().unwrap();
    let faces = mesh["faces"].as_array().unwrap();
    let mut vol6 = 0.0f64;
    for f in faces {
        let i0 = f[0].as_u64().unwrap() as usize;
        let i1 = f[1].as_u64().unwrap() as usize;
        let i2 = f[2].as_u64().unwrap() as usize;
        let p = |i: usize| -> [f64; 3] {
            let a = verts[i].as_array().unwrap();
            [a[0].as_f64().unwrap(), a[1].as_f64().unwrap(), a[2].as_f64().unwrap()]
        };
        let v0 = p(i0);
        let v1 = p(i1);
        let v2 = p(i2);
        let cx = v1[1] * v2[2] - v1[2] * v2[1];
        let cy = v1[2] * v2[0] - v1[0] * v2[2];
        let cz = v1[0] * v2[1] - v1[1] * v2[0];
        vol6 += v0[0] * cx + v0[1] * cy + v0[2] * cz;
    }
    vol6 / 6.0
}

fn mesh_bounds(mesh: &Value) -> ([f64; 3], [f64; 3]) {
    let verts = mesh["vertices"].as_array().unwrap();
    let mut mn = [f64::INFINITY; 3];
    let mut mx = [f64::NEG_INFINITY; 3];
    for v in verts {
        let a = v.as_array().unwrap();
        for k in 0..3 {
            let c = a[k].as_f64().unwrap();
            mn[k] = mn[k].min(c);
            mx[k] = mx[k].max(c);
        }
    }
    (mn, mx)
}

#[test]
fn arc107_polygon_extrusion_preserves_contour_planes_and_triangulation() {
    let std_planes = json!([
        { "guid": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1", "name": "Ref. Level", "reference": "bottom", "level": true },
        { "guid": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a2", "name": "Center (Front/Back)", "reference": "center_front_back" },
        { "guid": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a3", "name": "Center (Left/Right)", "reference": "center_left_right" }
    ]);
    let project = json!({
        "uid": 10701,
        "library": {
            "1": { "kind": "family", "name": "T_YZ", "guid": "f-yz" },
            "2": { "kind": "family-type", "name": "T_YZ: A", "guid": "ft-yz" },
            "3": { "kind": "family", "name": "T_XZ", "guid": "f-xz" },
            "4": { "kind": "family-type", "name": "T_XZ: A", "guid": "ft-xz" },
            "5": { "kind": "family", "name": "T_XY", "guid": "f-xy" },
            "6": { "kind": "family-type", "name": "T_XY: A", "guid": "ft-xy" }
        },
        "families": {
            "T_YZ": {
                "category": "generic",
                "types": { "A": {} },
                "planes": std_planes,
                "forms": [{
                    "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a3" },
                    "sketch": [
                        { "start": [0.0, 0.0], "end": [100.0, 0.0] },
                        { "start": [100.0, 0.0], "end": [100.0, 1000.0] },
                        { "start": [100.0, 1000.0], "end": [0.0, 0.0] }
                    ],
                    "from": 0.0,
                    "to": 300.0
                }]
            },
            "T_XZ": {
                "category": "generic",
                "types": { "A": {} },
                "planes": std_planes,
                "forms": [{
                    "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a2" },
                    "sketch": [
                        { "start": [0.0, 0.0], "end": [200.0, 0.0] },
                        { "start": [200.0, 0.0], "end": [200.0, 500.0] },
                        { "start": [200.0, 500.0], "end": [0.0, 0.0] }
                    ],
                    "from": 0.0,
                    "to": 331.0
                }]
            },
            "T_XY": {
                "category": "generic",
                "types": { "A": {} },
                "planes": std_planes,
                "forms": [{
                    "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                    "sketch": [
                        { "start": [0.0, 0.0], "end": [400.0, 0.0] },
                        { "start": [400.0, 0.0], "end": [400.0, 100.0] },
                        { "start": [400.0, 100.0], "end": [100.0, 100.0] },
                        { "start": [100.0, 100.0], "end": [100.0, 400.0] },
                        { "start": [100.0, 400.0], "end": [0.0, 400.0] },
                        { "start": [0.0, 400.0], "end": [0.0, 0.0] }
                    ],
                    "from": 0.0,
                    "to": 250.0
                }]
            }
        },
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "2": { "guid": "c-yz", "category": "component", "family": "f-yz", "type": "ft-yz", "level": "lvl-1", "at": [0.0, 0.0] },
            "3": { "guid": "c-xz", "category": "component", "family": "f-xz", "type": "ft-xz", "level": "lvl-1", "at": [1000.0, 0.0] },
            "4": { "guid": "c-xy", "category": "component", "family": "f-xy", "type": "ft-xy", "level": "lvl-1", "at": [2000.0, 0.0] }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();
    let fdefs = ir["family_definitions"].as_array().unwrap();

    // YZ triangular prism: 6 verts, 8 faces, vol = +15_000_000 mm^3
    let yz = fdefs.iter().find(|f| f["name"] == "T_YZ").unwrap();
    let yz_form = &yz["parametric"]["forms"][0];
    assert_eq!(yz_form["kind"], "polygon_extrusion");
    assert_eq!(yz_form["plane"], "yz");
    assert_eq!(yz_form["profile"].as_array().unwrap().len(), 3);
    assert_eq!(yz_form["from"], "0");
    assert_eq!(yz_form["to"], "300");
    for m in [&yz_form["fallback_mesh"], &yz["baked"]["A"]["mesh"]] {
        assert_eq!(m["vertices"].as_array().unwrap().len(), 6);
        assert_eq!(m["faces"].as_array().unwrap().len(), 8);
        let (mn, mx) = mesh_bounds(m);
        assert!((mn[0] - 0.0).abs() < 1e-3 && (mx[0] - 300.0).abs() < 1e-3);
        assert!((mn[1] - 0.0).abs() < 1e-3 && (mx[1] - 100.0).abs() < 1e-3);
        assert!((mn[2] - 0.0).abs() < 1e-3 && (mx[2] - 1000.0).abs() < 1e-3);
        assert!((signed_mesh_volume(m) - 15_000_000.0).abs() < 1.0, "vol={}", signed_mesh_volume(m));
    }

    // XZ triangular prism (normal -Y: from=0..to=331 -> Y in [-331, 0]): vol = +16_550_000 mm^3
    let xz = fdefs.iter().find(|f| f["name"] == "T_XZ").unwrap();
    let xz_form = &xz["parametric"]["forms"][0];
    assert_eq!(xz_form["kind"], "polygon_extrusion");
    assert_eq!(xz_form["plane"], "xz");
    assert_eq!(xz_form["profile"].as_array().unwrap().len(), 3);
    for m in [&xz_form["fallback_mesh"], &xz["baked"]["A"]["mesh"]] {
        assert_eq!(m["vertices"].as_array().unwrap().len(), 6);
        assert_eq!(m["faces"].as_array().unwrap().len(), 8);
        let (mn, mx) = mesh_bounds(m);
        assert!((mn[0] - 0.0).abs() < 1e-3 && (mx[0] - 200.0).abs() < 1e-3);
        assert!((mn[1] - (-331.0)).abs() < 1e-3 && (mx[1] - 0.0).abs() < 1e-3);
        assert!((mn[2] - 0.0).abs() < 1e-3 && (mx[2] - 500.0).abs() < 1e-3);
        assert!((signed_mesh_volume(m) - 16_550_000.0).abs() < 1.0, "vol={}", signed_mesh_volume(m));
    }

    // XY non-convex L-shape prism: 12 verts, 20 faces, vol = +17_500_000 mm^3 (not 40M box!)
    let xy = fdefs.iter().find(|f| f["name"] == "T_XY").unwrap();
    let xy_form = &xy["parametric"]["forms"][0];
    assert_eq!(xy_form["kind"], "polygon_extrusion");
    assert_eq!(xy_form["plane"], "xy");
    assert_eq!(xy_form["profile"].as_array().unwrap().len(), 6);
    for m in [&xy_form["fallback_mesh"], &xy["baked"]["A"]["mesh"]] {
        assert_eq!(m["vertices"].as_array().unwrap().len(), 12);
        assert_eq!(m["faces"].as_array().unwrap().len(), 20);
        assert!((signed_mesh_volume(m) - 17_500_000.0).abs() < 1.0, "vol={}", signed_mesh_volume(m));
    }
}

#[test]
fn arc107_warns_on_blend_sweep_revolve_and_tessellates_circle_arc_with_warn() {
    let project = json!({
        "uid": 10702,
        "library": {
            "1": { "kind": "family", "name": "F_Blend", "guid": "f-b" },
            "2": { "kind": "family-type", "name": "F_Blend: A", "guid": "ft-b" },
            "3": { "kind": "family", "name": "F_Sweep", "guid": "f-s" },
            "4": { "kind": "family-type", "name": "F_Sweep: A", "guid": "ft-s" },
            "5": { "kind": "family", "name": "F_Circ", "guid": "f-c" },
            "6": { "kind": "family-type", "name": "F_Circ: A", "guid": "ft-c" },
            "7": { "kind": "family", "name": "F_Arc", "guid": "f-a" },
            "8": { "kind": "family-type", "name": "F_Arc: A", "guid": "ft-a" }
        },
        "families": {
            "F_Blend": {
                "category": "generic",
                "types": { "A": {} },
                "forms": [{
                    "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                    "sketch": [
                        { "start": [0.0, 0.0], "end": [200.0, 0.0] },
                        { "start": [200.0, 0.0], "end": [200.0, 200.0] },
                        { "start": [200.0, 200.0], "end": [0.0, 200.0] },
                        { "start": [0.0, 200.0], "end": [0.0, 0.0] }
                    ],
                    "top": [
                        { "start": [50.0, 50.0], "end": [150.0, 50.0] },
                        { "start": [150.0, 50.0], "end": [150.0, 150.0] },
                        { "start": [150.0, 150.0], "end": [50.0, 150.0] },
                        { "start": [50.0, 150.0], "end": [50.0, 50.0] }
                    ],
                    "from": 0.0,
                    "to": 400.0
                }]
            },
            "F_Sweep": {
                "category": "generic",
                "types": { "A": {} },
                "forms": [{
                    "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                    "sketch": [{ "start": [0.0, 0.0], "end": [500.0, 0.0] }],
                    "sweep": {
                        "profile": [
                            { "start": [-50.0, -50.0], "end": [50.0, -50.0] },
                            { "start": [50.0, -50.0], "end": [50.0, 50.0] },
                            { "start": [50.0, 50.0], "end": [-50.0, 50.0] },
                            { "start": [-50.0, 50.0], "end": [-50.0, -50.0] }
                        ]
                    },
                    "from": 0.0,
                    "to": 0.0
                }]
            },
            "F_Circ": {
                "category": "generic",
                "types": { "A": {} },
                "forms": [{
                    "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                    "sketch": [{ "centre": [0.0, 0.0], "radius": 200.0 }],
                    "from": 0.0,
                    "to": 500.0
                }]
            },
            "F_Arc": {
                "category": "generic",
                "types": { "A": {} },
                "forms": [{
                    "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                    "sketch": [
                        { "start": [0.0, 0.0], "end": [200.0, 0.0] },
                        { "start": [200.0, 0.0], "end": [0.0, 0.0], "turn": 180.0 }
                    ],
                    "from": 0.0,
                    "to": 300.0
                }]
            }
        },
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "2": { "guid": "c1", "category": "component", "family": "f-b", "type": "ft-b", "level": "lvl-1", "at": [0.0, 0.0] },
            "3": { "guid": "c2", "category": "component", "family": "f-s", "type": "ft-s", "level": "lvl-1", "at": [1000.0, 0.0] },
            "4": { "guid": "c3", "category": "component", "family": "f-c", "type": "ft-c", "level": "lvl-1", "at": [2000.0, 0.0] },
            "5": { "guid": "c4", "category": "component", "family": "f-a", "type": "ft-a", "level": "lvl-1", "at": [3000.0, 0.0] }
        }
    });

    let ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    let diags = ir["diagnostics"].as_array().unwrap();
    let warns: Vec<&Value> = diags.iter().filter(|d| d["level"] == "warn").collect();
    // ARC-123: F_Blend is natively supported as kind="blend" (no unsupported warning, exact frustum volume).
    // ARC-237: F_Circ and F_Arc are preserved losslessly as true `arc` segments in `curves` (no BIMCRAFT_FORM_CURVE_TESSELLATED).
    assert!(warns.iter().any(|w| w["message"].as_str().unwrap().contains("F_Sweep")), "diags={:?}", diags);
    assert!(
        !warns.iter().any(|w| w["code"] == "BIMCRAFT_FORM_CURVE_TESSELLATED"),
        "standard 2D arcs and full circles must not emit BIMCRAFT_FORM_CURVE_TESSELLATED: {:?}",
        diags
    );

    let fdefs = ir["family_definitions"].as_array().unwrap();
    let f_circ_def = fdefs.iter().find(|f| f["name"] == "F_Circ").unwrap();
    let circ_curves = f_circ_def["parametric"]["forms"][0]["curves"].as_array().unwrap();
    assert_eq!(circ_curves.len(), 2, "full circle must split into two 180-deg arcs");
    assert!(circ_curves.iter().all(|c| c["type"] == "arc" && c.get("mid").is_some()));

    let f_arc_def = fdefs.iter().find(|f| f["name"] == "F_Arc").unwrap();
    let arc_curves = f_arc_def["parametric"]["forms"][0]["curves"].as_array().unwrap();
    assert_eq!(arc_curves.len(), 2, "line + 180-deg arc must both be preserved in curves");
    assert_eq!(arc_curves.iter().filter(|c| c["type"] == "arc").count(), 1);
    assert!(arc_curves.iter().any(|c| c["type"] == "arc" && c.get("mid").is_some()));
    let f_blend = fdefs.iter().find(|f| f["name"] == "F_Blend").unwrap();
    let fb_forms = f_blend["parametric"]["forms"].as_array().unwrap();
    assert_eq!(fb_forms.len(), 1);
    assert_eq!(fb_forms[0]["kind"], "blend");
    // Frustum 200x200 -> 100x100, h=400 => 400/3 * (40000 + 10000 + 20000) = 9_333_333.33 mm^3
    let exp_b = 400.0 / 3.0 * (40_000.0 + 10_000.0 + 20_000.0);
    assert!(
        (signed_mesh_volume(&fb_forms[0]["fallback_mesh"]) - exp_b).abs() < 10.0,
        "F_Blend fallback_mesh vol={}",
        signed_mesh_volume(&fb_forms[0]["fallback_mesh"])
    );
    assert!(
        (signed_mesh_volume(&f_blend["baked"]["A"]["mesh"]) - exp_b).abs() < 10.0,
        "F_Blend baked vol={}",
        signed_mesh_volume(&f_blend["baked"]["A"]["mesh"])
    );

    // F_Circ cylinder r=200, h=500 -> vol ~ pi*200^2*500 = 62.83M mm^3 (within 2%)
    let f_circ = fdefs.iter().find(|f| f["name"] == "F_Circ").unwrap();
    let c_vol = signed_mesh_volume(&f_circ["baked"]["A"]["mesh"]);
    let expected_c = std::f64::consts::PI * 200.0 * 200.0 * 500.0;
    assert!((c_vol - expected_c).abs() / expected_c < 0.02, "c_vol={c_vol} expected={expected_c}");

    // F_Arc semicircle r=100, h=300 -> vol ~ 0.5*pi*100^2*300 = 4.712M mm^3 (within 2%)
    let f_arc = fdefs.iter().find(|f| f["name"] == "F_Arc").unwrap();
    let a_vol = signed_mesh_volume(&f_arc["baked"]["A"]["mesh"]);
    let expected_a = 0.5 * std::f64::consts::PI * 100.0 * 100.0 * 300.0;
    assert!((a_vol - expected_a).abs() / expected_a < 0.02, "a_vol={a_vol} expected={expected_a}");
}

#[test]
fn arc105_unsupported_3d_categories_emit_warn_with_ids() {
    let project = json!({
        "uid": 10501,
        "elements": {
            "100000": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "100001": { "guid": "lvl-2", "category": "level", "name": "Level 2", "elevation": 3000.0 },
            "100002": { "guid": "cs-1", "category": "curtain_system", "level": "lvl-1" },
            "100003": { "guid": "st-1", "category": "sculpted_terrain", "level": "lvl-1" },
            "100004": { "guid": "st-2", "category": "sculpted_terrain", "level": "lvl-1" },
            "100006": { "guid": "dim-1", "category": "dimension" }
        }
    });

    let ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    let diags = ir["diagnostics"].as_array().unwrap();

    let find_warn = |cat: &str| {
        diags.iter().find(|d| {
            d["level"] == "warn"
                && d["code"] == "BIMCRAFT_UNSUPPORTED_3D_CATEGORY"
                && d["metrics"]["category"] == cat
        })
    };

    let w_cs = find_warn("curtain_system").expect("expected warn for curtain_system");
    assert_eq!(w_cs["metrics"]["bimcraft_ids"], json!(["100002"]));
    assert!(w_cs["message"].as_str().unwrap().contains("100002"));

    let w_terrain = find_warn("sculpted_terrain").expect("expected warn for sculpted_terrain");
    assert_eq!(w_terrain["metrics"]["bimcraft_ids"], json!(["100003", "100004"]));

    // Only the 2D dimension should be counted as non-3D skipped
    let info_skip = diags
        .iter()
        .find(|d| d["code"] == "BIMCRAFT_SKIPPED_NON_MODEL")
        .expect("expected info for 2D dimension");
    assert_eq!(info_skip["level"], "info");
    assert_eq!(info_skip["metrics"]["skipped"], 1);
}

#[test]
fn stair_ramp_railing_roundtrip_bimc_ir_bimc() {
    let project = json!({
        "uid": 10599,
        "elements": {
            "100000": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "100001": { "guid": "lvl-2", "category": "level", "name": "Level 2", "elevation": 3000.0 },
            "100002": {
                "guid": "st-1",
                "category": "stair",
                "level": "lvl-1",
                "top_level": "lvl-2",
                "start": [1000.0, 2000.0],
                "angle": 0.0,
                "width": 1200.0
            },
            "100003": {
                "guid": "rl-1",
                "category": "railing",
                "host": "st-1",
                "side": "left",
                "height": 1100.0
            },
            "100004": {
                "guid": "rl-2",
                "category": "railing",
                "host": "st-1",
                "side": "right",
                "height": 1100.0
            },
            "100005": {
                "guid": "rmp-1",
                "category": "ramp",
                "level": "lvl-1",
                "start": [5000.0, 2000.0],
                "height": 600.0,
                "width": 1500.0
            },
            "100006": {
                "guid": "rl-3",
                "category": "railing",
                "level": "lvl-2",
                "path": [[0.0, 0.0], [4000.0, 0.0]],
                "height": 1100.0
            }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).expect("converted stair/ramp/railing IR must validate");

    let els = ir["elements"].as_array().unwrap();
    let stair = els.iter().find(|e| e["kind"] == "stair").expect("stair element");
    let ramp = els.iter().find(|e| e["kind"] == "ramp").expect("ramp element");
    let railings: Vec<&Value> = els.iter().filter(|e| e["kind"] == "railing").collect();
    assert_eq!(railings.len(), 3);

    assert_eq!(stair["extensions"]["ifc"]["class"], "IfcStair");
    assert_eq!(ramp["extensions"]["ifc"]["class"], "IfcRamp");
    assert_eq!(stair["width"], 1200.0);
    assert_eq!(stair["height"], 3000.0);
    assert_eq!(ramp["width"], 1500.0);
    assert_eq!(ramp["height"], 600.0);

    let left_rail = railings
        .iter()
        .find(|r| r["side"] == "left")
        .expect("left hosted railing");
    assert_eq!(left_rail["extensions"]["ifc"]["class"], "IfcRailing");
    assert_eq!(left_rail["host_sync_key"], stair["sync_key"]);
    let left_path = left_rail["path"].as_array().expect("derived left railing path");
    assert_eq!(left_path.len(), 1);
    // Stair runs +X along Y=2000, width=1200 -> left edge inset 50 mm is Y = 2000 + (600 - 50) = 2550
    let ly = left_path[0]["start"][1].as_f64().unwrap();
    assert!((ly - 2550.0).abs() < 1.0, "expected left rail Y~2550, got {}", ly);

    let right_rail = railings
        .iter()
        .find(|r| r["side"] == "right")
        .expect("right hosted railing");
    let ry = right_rail["path"][0]["start"][1].as_f64().unwrap();
    assert!((ry - 1450.0).abs() < 1.0, "expected right rail Y~1450, got {}", ry);

    // Reverse IR -> .bimc -> IR roundtrip
    let (bimc2, written, _) = convert_ir_to_bimc_project(&ir, None, Some("Roundtrip")).unwrap();
    assert!(written >= 7, "expected >= 7 elements written, got {}", written);

    let mut ir2 = convert_bimc_project(&bimc2, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir2).expect("roundtripped IR must validate");
    let els2 = ir2["elements"].as_array().unwrap();
    let stair2 = els2.iter().find(|e| e["kind"] == "stair").expect("roundtrip stair");
    let ramp2 = els2.iter().find(|e| e["kind"] == "ramp").expect("roundtrip ramp");
    let railings2: Vec<&Value> = els2.iter().filter(|e| e["kind"] == "railing").collect();
    assert_eq!(stair2["sync_key"], stair["sync_key"]);
    assert_eq!(ramp2["sync_key"], ramp["sync_key"]);
    assert_eq!(railings2.len(), 3);
    let left_rail2 = railings2
        .iter()
        .find(|r| r["side"] == "left")
        .expect("roundtrip left railing");
    assert_eq!(left_rail2["host_sync_key"], stair["sync_key"]);
}

#[test]
fn arc103_cyrillic_families_get_distinct_stable_keys_and_collision_errors() {
    // 1. Pure ASCII preserves exact legacy keys
    assert_eq!(sanitize_key_token("Single Door"), "Single_Door");
    assert_eq!(sanitize_key_token("Ext-300.v1"), "Ext-300.v1");

    // 2. Cyrillic and mixed Cyrillic+ASCII names get distinct deterministic keys
    let k_blok = sanitize_key_token("Блок");
    let k_balka = sanitize_key_token("Балка");
    assert_ne!(k_blok, k_balka, "Блок and Балка must not collide");
    assert_ne!(k_blok, "item");
    assert_eq!(k_blok, sanitize_key_token("Блок"), "hash must be deterministic");

    let k_mix1 = sanitize_key_token("Окно 100");
    let k_mix2 = sanitize_key_token("Двер 100");
    assert_ne!(k_mix1, k_mix2, "Same-length Cyrillic prefixes with same ASCII suffix must not collide");

    let box_form = json!([{
        "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
        "sketch": [
            { "start": [0.0, 0.0], "end": [200.0, 0.0] },
            { "start": [200.0, 0.0], "end": [200.0, 200.0] },
            { "start": [200.0, 200.0], "end": [0.0, 200.0] },
            { "start": [0.0, 200.0], "end": [0.0, 0.0] }
        ],
        "from": 0.0,
        "to": 200.0
    }]);
    let project = json!({
        "uid": 10301,
        "library": {
            "1": { "kind": "family", "name": "Блок", "guid": "f-1" },
            "2": { "kind": "family-type", "name": "Блок: А", "guid": "ft-1" },
            "3": { "kind": "family", "name": "Балка", "guid": "f-2" },
            "4": { "kind": "family-type", "name": "Балка: А", "guid": "ft-2" }
        },
        "families": {
            "Блок": { "category": "generic", "types": { "А": {} }, "forms": box_form },
            "Балка": { "category": "generic", "types": { "А": {} }, "forms": box_form }
        },
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "2": { "guid": "c-1", "category": "component", "family": "f-1", "type": "ft-1", "level": "lvl-1", "at": [0.0, 0.0] },
            "3": { "guid": "c-2", "category": "component", "family": "f-2", "type": "ft-2", "level": "lvl-1", "at": [1000.0, 0.0] }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();
    let fdefs = ir["family_definitions"].as_array().unwrap();
    assert_eq!(fdefs.len(), 2, "Both Блок and Балка family definitions must be emitted");
    assert_ne!(fdefs[0]["key"], fdefs[1]["key"]);

    let comps: Vec<&Value> = ir["elements"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "family_instance")
        .collect();
    assert_eq!(comps.len(), 2);
    assert_ne!(comps[0]["family_ref"], comps[1]["family_ref"]);

    // 3. Two distinct ASCII names collapsing to the same sanitized key must return an error
    let colliding = json!({
        "uid": 10302,
        "library": {
            "1": { "kind": "family", "name": "Door/A", "guid": "f-a" },
            "2": { "kind": "family-type", "name": "Door/A: 1", "guid": "ft-a" },
            "3": { "kind": "family", "name": "Door:A", "guid": "f-b" },
            "4": { "kind": "family-type", "name": "Door:A: 1", "guid": "ft-b" }
        },
        "families": {
            "Door/A": { "category": "generic", "types": { "1": {} }, "forms": box_form },
            "Door:A": { "category": "generic", "types": { "1": {} }, "forms": box_form }
        },
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "2": { "guid": "c-a", "category": "component", "family": "f-a", "type": "ft-a", "level": "lvl-1", "at": [0.0, 0.0] },
            "3": { "guid": "c-b", "category": "component", "family": "f-b", "type": "ft-b", "level": "lvl-1", "at": [1000.0, 0.0] }
        }
    });
    let err = convert_bimc_project(&colliding, None, None, "internal", None, false).unwrap_err();
    assert_eq!(err.code, "FAMILY_KEY_COLLISION");
}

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
fn arc111_column_top_offset_roundtrips_bimc_ir_bimc_and_defaults_old_ir_to_zero() {
    let project = json!({
        "uid": 11101,
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "2": { "guid": "lvl-2", "category": "level", "name": "Level 2", "elevation": 3800.0 },
            "3": {
                "guid": "col-1",
                "category": "structuralcolumn",
                "level": "lvl-1",
                "top_level": "lvl-2",
                "at": [1500.0, 2500.0],
                "height": 3000.0,
                "base_offset": -150.0,
                "top_offset": -250.0
            }
        }
    });

    // 1. BIMCraft -> IR preserves top_offset
    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();
    let col = ir["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["kind"] == "column")
        .unwrap();
    assert_eq!(col["top_level"].as_str(), Some("Level 2"));
    assert!(
        (col.get("top_offset").and_then(Value::as_f64).unwrap_or(f64::NAN) - (-250.0)).abs() < 1e-3,
        "expected column top_offset=-250 in IR, got {:?}",
        col.get("top_offset")
    );

    // 2. IR -> BIMCraft preserves top_level and top_offset
    let (bimc_out, _, _) = convert_ir_to_bimc_project(&ir, None, Some("roundtrip")).unwrap();
    let bimc_col = bimc_out["elements"]
        .as_object()
        .unwrap()
        .values()
        .find(|e| e["category"] == "structuralcolumn" || e["category"] == "column")
        .unwrap();
    assert!(
        bimc_col.get("top_level").and_then(Value::as_str).is_some(),
        "expected top_level GUID in written BIMCraft column: {:?}",
        bimc_col
    );
    assert!(
        (bimc_col.get("top_offset").and_then(Value::as_f64).unwrap_or(f64::NAN) - (-250.0)).abs() < 1e-3,
        "expected top_offset=-250 in written BIMCraft column: {:?}",
        bimc_col
    );

    // 3. Re-reading written BIMCraft preserves top_level, top_offset, and height
    let mut ir2 = convert_bimc_project(&bimc_out, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir2).unwrap();
    let col2 = ir2["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["kind"] == "column")
        .unwrap();
    assert_eq!(col2["top_level"].as_str(), Some("Level 2"));
    assert!((col2["top_offset"].as_f64().unwrap() - (-250.0)).abs() < 1e-3);
    assert!((col2["height"].as_f64().unwrap() - 3700.0).abs() < 1e-3);

    // 4. Legacy IR without top_offset defaults cleanly to 0
    let legacy_ir = json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            { "sync_key": "lvl/2", "kind": "level", "name": "Level 2", "elevation": 3800.0 },
            {
                "sync_key": "col/legacy",
                "kind": "column",
                "level": "Level 1",
                "top_level": "Level 2",
                "base_point": [0.0, 0.0, 0.0],
                "structural": true
            }
        ]
    });
    let (legacy_bimc, _, _) = convert_ir_to_bimc_project(&legacy_ir, None, None).unwrap();
    let legacy_col = legacy_bimc["elements"]
        .as_object()
        .unwrap()
        .values()
        .find(|e| e["category"] == "structuralcolumn" || e["category"] == "column")
        .unwrap();
    assert!((legacy_col.get("top_offset").and_then(Value::as_f64).unwrap_or(0.0)).abs() < 1e-6);
}

#[test]
fn arc116_column_emits_width_and_depth_mm_from_bimcraft_type() {
    let project = json!({
        "uid": 11601,
        "library": {
            "100": { "kind": "type:column", "name": "K1_Rect", "guid": "col-type-1" }
        },
        "types": {
            "column": {
                "K1_Rect": { "width": 600.0, "depth": 300.0, "round": false }
            }
        },
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "2": { "guid": "lvl-2", "category": "level", "name": "Level 2", "elevation": 3600.0 },
            "3": {
                "guid": "col-1",
                "category": "structuralcolumn",
                "type": "col-type-1",
                "level": "lvl-1",
                "top_level": "lvl-2",
                "at": [5000.0, 2000.0],
                "angle": 90.0,
                "base_offset": -300.0,
                "top_offset": -200.0
            }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();
    let col = ir["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["kind"] == "column")
        .unwrap();
    assert_eq!(col.get("width_mm").and_then(Value::as_f64), Some(600.0));
    assert_eq!(col.get("depth_mm").and_then(Value::as_f64), Some(300.0));
    assert_eq!(col.get("rotation_deg").and_then(Value::as_f64), Some(90.0));
}

#[test]
fn arc118_baked_family_payload_preserves_material_from_forms() {
    let project = json!({
        "uid": 11801,
        "library": {
            "1": { "kind": "material", "name": "Oak Wood", "guid": "mat-oak" },
            "2": { "kind": "family", "name": "TriPanel", "guid": "fam-tri" }
        },
        "families": {
            "TriPanel": {
                "category": "generic",
                "parameters": {
                    "Panel Mat": { "type": "material", "default": "mat-oak" }
                },
                "types": {
                    "A": { "Panel Mat": "mat-oak" }
                },
                "forms": [
                    {
                        "plane": "00000000-0000-0000-0000-0000000000a3",
                        "from": 0.0,
                        "to": 200.0,
                        "material": "Panel Mat",
                        "profile": [
                            { "line": [[0.0, 0.0], [100.0, 0.0]] },
                            { "line": [[100.0, 0.0], [100.0, 500.0]] },
                            { "line": [[100.0, 500.0], [0.0, 0.0]] }
                        ]
                    }
                ]
            }
        },
        "elements": {
            "10": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "11": { "guid": "inst-1", "category": "component", "family": "TriPanel", "type": "A", "level": "lvl-1", "at": [0.0, 0.0] }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();
    let fdef = ir["family_definitions"].as_array().unwrap().first().unwrap();
    assert_eq!(
        fdef["baked"]["A"].get("material").and_then(Value::as_str),
        Some("Oak Wood"),
        "baked payload must preserve resolved form material: {:?}",
        fdef["baked"]["A"]
    );
}

#[test]
fn arc123_blend_family_preserves_forms_volume_unequal_segments_and_void() {
    // Synthetic family: body + belt + 3 Blend forms (rounded pilaster, unequal 4->3 segments, XZ frustum) + 1 void Blend
    let project = json!({
        "uid": 12301,
        "library": {
            "1": { "kind": "family", "name": "PilasterBlend", "guid": "fam-pb" },
            "2": { "kind": "family-type", "name": "PilasterBlend: A", "guid": "ft-pb" }
        },
        "families": {
            "PilasterBlend": {
                "category": "generic",
                "types": { "A": {} },
                "forms": [
                    // form_0: solid body box 600x400x1000 = 240_000_000 mm^3 (0.240 m^3)
                    {
                        "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                        "sketch": [
                            { "start": [0.0, 0.0], "end": [600.0, 0.0] },
                            { "start": [600.0, 0.0], "end": [600.0, 400.0] },
                            { "start": [600.0, 400.0], "end": [0.0, 400.0] },
                            { "start": [0.0, 400.0], "end": [0.0, 0.0] }
                        ],
                        "from": 0.0,
                        "to": 1000.0
                    },
                    // form_1: solid belt box 640x440x200 = 56_320_000 mm^3 (0.05632 m^3)
                    {
                        "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                        "sketch": [
                            { "start": [-20.0, -20.0], "end": [620.0, -20.0] },
                            { "start": [620.0, -20.0], "end": [620.0, 420.0] },
                            { "start": [620.0, 420.0], "end": [-20.0, 420.0] },
                            { "start": [-20.0, 420.0], "end": [-20.0, -20.0] }
                        ],
                        "from": 1000.0,
                        "to": 1200.0
                    },
                    // form_2: Blend 1 (lines + 180° circular arc on XY, h=1000):
                    //   bottom rect 400x200 + semicircle r=100; top rect 300x160 + semicircle r=80
                    //   analytical volume = 76_109_288.6 mm^3 (0.076109 m^3)
                    {
                        "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                        "sketch": [
                            { "start": [0.0, 0.0], "end": [400.0, 0.0] },
                            { "start": [400.0, 0.0], "end": [400.0, 200.0], "turn": 180.0 },
                            { "start": [400.0, 200.0], "end": [0.0, 200.0] },
                            { "start": [0.0, 200.0], "end": [0.0, 0.0] }
                        ],
                        "top": [
                            { "start": [50.0, 20.0], "end": [350.0, 20.0] },
                            { "start": [350.0, 20.0], "end": [350.0, 180.0], "turn": 180.0 },
                            { "start": [350.0, 180.0], "end": [50.0, 180.0] },
                            { "start": [50.0, 180.0], "end": [50.0, 20.0] }
                        ],
                        "from": 1200.0,
                        "to": 2200.0
                    },
                    // form_3: Blend 2 (unequal segment count: 4-edge square 300x300 -> 3-edge triangle, h=600)
                    {
                        "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                        "sketch": [
                            { "start": [0.0, 0.0], "end": [300.0, 0.0] },
                            { "start": [300.0, 0.0], "end": [300.0, 300.0] },
                            { "start": [300.0, 300.0], "end": [0.0, 300.0] },
                            { "start": [0.0, 300.0], "end": [0.0, 0.0] }
                        ],
                        "top": [
                            { "start": [50.0, 50.0], "end": [250.0, 50.0] },
                            { "start": [250.0, 50.0], "end": [150.0, 250.0] },
                            { "start": [150.0, 250.0], "end": [50.0, 50.0] }
                        ],
                        "from": 2200.0,
                        "to": 2800.0
                    },
                    // form_4: Blend 3 on XZ plane: 400x300 at from=0 to 200x150 at to=400
                    //   exact frustum vol = 400/3 * (120000 + 30000 + 60000) = 28_000_000 mm^3 (0.028 m^3)
                    {
                        "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a2" },
                        "sketch": [
                            { "start": [0.0, 0.0], "end": [400.0, 0.0] },
                            { "start": [400.0, 0.0], "end": [400.0, 300.0] },
                            { "start": [400.0, 300.0], "end": [0.0, 300.0] },
                            { "start": [0.0, 300.0], "end": [0.0, 0.0] }
                        ],
                        "top": [
                            { "start": [100.0, 75.0], "end": [300.0, 75.0] },
                            { "start": [300.0, 75.0], "end": [300.0, 225.0] },
                            { "start": [300.0, 225.0], "end": [100.0, 225.0] },
                            { "start": [100.0, 225.0], "end": [100.0, 75.0] }
                        ],
                        "from": 0.0,
                        "to": 400.0
                    },
                    // form_5: Void Blend cutting form_0 (body)
                    {
                        "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                        "void": true,
                        "sketch": [
                            { "start": [100.0, 100.0], "end": [500.0, 100.0] },
                            { "start": [500.0, 100.0], "end": [500.0, 300.0] },
                            { "start": [500.0, 300.0], "end": [100.0, 300.0] },
                            { "start": [100.0, 300.0], "end": [100.0, 100.0] }
                        ],
                        "top": [
                            { "start": [200.0, 150.0], "end": [400.0, 150.0] },
                            { "start": [400.0, 150.0], "end": [400.0, 250.0] },
                            { "start": [400.0, 250.0], "end": [200.0, 250.0] },
                            { "start": [200.0, 250.0], "end": [200.0, 150.0] }
                        ],
                        "from": 100.0,
                        "to": 900.0
                    }
                ]
            }
        },
        "elements": {
            "10": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "11": { "guid": "c-pb", "category": "component", "family": "fam-pb", "type": "ft-pb", "level": "lvl-1", "at": [0.0, 0.0] }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();

    let fdef = ir["family_definitions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == "PilasterBlend")
        .unwrap();
    let forms = fdef["parametric"]["forms"].as_array().unwrap();
    assert_eq!(forms.len(), 6, "expected 2 boxes + 3 solid blends + 1 void blend: {:?}", forms);

    let blend_forms: Vec<&Value> = forms.iter().filter(|f| f["kind"] == "blend").collect();
    assert_eq!(blend_forms.len(), 4, "expected 4 blend forms (3 solid + 1 void)");

    // Blend 1 (rounded pilaster) preserves curves (including arc) and exact volume
    let b1 = blend_forms[0];
    assert_eq!(b1["plane"], "xy");
    assert!(b1["bottom_curves"].as_array().unwrap().iter().any(|c| c["type"] == "arc"));
    assert!(b1["top_curves"].as_array().unwrap().iter().any(|c| c["type"] == "arc"));
    let v_b1 = signed_mesh_volume(&b1["fallback_mesh"]);
    let exp_b1 = 76_109_288.6;
    assert!(
        (v_b1 - exp_b1).abs() / exp_b1 < 0.01,
        "Blend 1 fallback_mesh vol={v_b1} expected={exp_b1}"
    );

    // Blend 2 (unequal 4 -> 3 segment count) has valid positive volume between min and max prism bounds
    let b2 = blend_forms[1];
    assert_eq!(b2["bottom_curves"].as_array().unwrap().len(), 4);
    assert_eq!(b2["top_curves"].as_array().unwrap().len(), 3);
    let v_b2 = signed_mesh_volume(&b2["fallback_mesh"]);
    assert!(
        v_b2 > 20_000_000.0 && v_b2 < 45_000_000.0,
        "unequal-segment Blend 2 vol={v_b2} should lie cleanly between 20M and 45M mm^3"
    );

    // Blend 3 (XZ plane frustum) has exact 28_000_000 mm^3 volume and Y in [-400, 0]
    let b3 = blend_forms[2];
    assert_eq!(b3["plane"], "xz");
    let v_b3 = signed_mesh_volume(&b3["fallback_mesh"]);
    assert!((v_b3 - 28_000_000.0).abs() < 100.0, "Blend 3 XZ vol={v_b3}");
    let b3_verts = b3["fallback_mesh"]["vertices"].as_array().unwrap();
    let min_y = b3_verts.iter().map(|v| v[1].as_f64().unwrap()).fold(f64::INFINITY, f64::min);
    let max_y = b3_verts.iter().map(|v| v[1].as_f64().unwrap()).fold(f64::NEG_INFINITY, f64::max);
    assert!((min_y - (-400.0)).abs() < 1e-3 && max_y.abs() < 1e-3, "XZ Y bounds=[{min_y}, {max_y}]");

    // Void Blend has is_void=true and cuts form_0
    let bv = blend_forms[3];
    assert_eq!(bv["is_void"], true);
    let cuts = bv["cuts_form_ids"].as_array().unwrap();
    assert!(cuts.iter().any(|c| c == "form_0"), "void blend must cut form_0: {:?}", cuts);

    // Total net volume (solids minus void blend strictly inside form_0) == baked["A"]["mesh"] volume
    let sum_solid_vol: f64 = forms
        .iter()
        .filter(|f| f.get("is_void").and_then(Value::as_bool) != Some(true))
        .map(|f| signed_mesh_volume(&f["fallback_mesh"]))
        .sum();
    let void_vol = signed_mesh_volume(&bv["fallback_mesh"]);
    let expected_net_vol = sum_solid_vol - void_vol;
    let baked_vol = signed_mesh_volume(&fdef["baked"]["A"]["mesh"]);
    assert!(
        (expected_net_vol - baked_vol).abs() / expected_net_vol < 1e-4,
        "expected_net_vol={expected_net_vol} vs baked_vol={baked_vol}"
    );

    // And bimmux-geom (viewer/clash/audit) sees the exact same net volume (with void cut)!
    let mut lvl_z = HashMap::new();
    lvl_z.insert("level 1".to_string(), 0.0);
    let ctx = bimmux_geom::IrV03Context::from_doc(&ir, 1.0, &lvl_z);
    let inst = ir["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["kind"] == "family_instance")
        .unwrap();
    let mut geom_cache = bimmux_geom::FamilyLocalMeshCache::new();
    let geom_mesh =
        bimmux_geom::build_family_instance_v03_solid_mesh(inst, &ctx, 1.0, 0.0, &mut geom_cache)
            .expect("bimmux-geom must compile blend family");
    let geom_vol = signed_mesh_volume(&raw_mesh_to_json(&geom_mesh));
    assert!(
        (geom_vol - expected_net_vol).abs() / expected_net_vol < 1e-3,
        "bimmux-geom vol={geom_vol} vs expected_net_vol={expected_net_vol}"
    );
    assert!(bimmux_geom::mesh_is_closed(&geom_mesh), "bimmux-geom cut mesh must be closed");
}

#[test]
fn arc133_void_cuts_only_prior_solids_preserves_materials_and_closed_baked() {
    // form_0: L-shaped polygon_extrusion (840_000 mm^2 * 1000 mm = 840_000_000 mm^3), material Stone
    // form_1: blend void strictly inside form_0 (vol = 37_333_333.33 mm^3)
    // form_2: solid box overlapping form_1's space AFTER form_1 (vol = 100*100*200 = 2_000_000 mm^3), material Brass
    //         In BIMCraft, form_1 must NOT cut form_2 because form_2 stands after form_1.
    let project = json!({
        "uid": 13301,
        "library": {
            "1": { "kind": "material", "name": "Stone", "guid": "mat-stone" },
            "2": { "kind": "material", "name": "Brass", "guid": "mat-brass" },
            "3": { "kind": "family", "name": "CarvedPlinth", "guid": "fam-cp" },
            "4": { "kind": "family-type", "name": "CarvedPlinth: A", "guid": "ft-cp" }
        },
        "families": {
            "CarvedPlinth": {
                "category": "generic",
                "types": { "A": {} },
                "forms": [
                    {
                        "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                        "material": "mat-stone",
                        "sketch": [
                            { "start": [0.0, 0.0], "end": [1000.0, 0.0] },
                            { "start": [1000.0, 0.0], "end": [1000.0, 600.0] },
                            { "start": [1000.0, 600.0], "end": [600.0, 600.0] },
                            { "start": [600.0, 600.0], "end": [600.0, 1000.0] },
                            { "start": [600.0, 1000.0], "end": [0.0, 1000.0] },
                            { "start": [0.0, 1000.0], "end": [0.0, 0.0] }
                        ],
                        "from": 0.0,
                        "to": 1000.0
                    },
                    {
                        "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                        "void": true,
                        "sketch": [
                            { "start": [100.0, 100.0], "end": [500.0, 100.0] },
                            { "start": [500.0, 100.0], "end": [500.0, 300.0] },
                            { "start": [500.0, 300.0], "end": [100.0, 300.0] },
                            { "start": [100.0, 300.0], "end": [100.0, 100.0] }
                        ],
                        "top": [
                            { "start": [200.0, 150.0], "end": [400.0, 150.0] },
                            { "start": [400.0, 150.0], "end": [400.0, 250.0] },
                            { "start": [400.0, 250.0], "end": [200.0, 250.0] },
                            { "start": [200.0, 250.0], "end": [200.0, 150.0] }
                        ],
                        "from": 100.0,
                        "to": 900.0
                    },
                    {
                        "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                        "material": "mat-brass",
                        "sketch": [
                            { "start": [250.0, 175.0], "end": [350.0, 175.0] },
                            { "start": [350.0, 175.0], "end": [350.0, 275.0] },
                            { "start": [350.0, 275.0], "end": [250.0, 275.0] },
                            { "start": [250.0, 275.0], "end": [250.0, 175.0] }
                        ],
                        "from": 400.0,
                        "to": 600.0
                    }
                ]
            }
        },
        "elements": {
            "10": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "11": { "guid": "c-cp", "category": "component", "family": "fam-cp", "type": "ft-cp", "level": "lvl-1", "at": [0.0, 0.0] }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();

    let fdef = ir["family_definitions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == "CarvedPlinth")
        .unwrap();

    // Baked must keep the two materials separate
    let baked_arr = fdef["baked"]["A"]
        .as_array()
        .expect("multi-material baked payload must be an array of per-material entries");
    assert_eq!(baked_arr.len(), 2);
    assert_eq!(baked_arr[0]["material"], "Stone");
    assert_eq!(baked_arr[1]["material"], "Brass");

    let stone_vol = signed_mesh_volume(&baked_arr[0]["mesh"]);
    let brass_vol = signed_mesh_volume(&baked_arr[1]["mesh"]);
    let exp_stone = 840_000_000.0 - (800.0 / 3.0) * 140_000.0;
    let exp_brass = 100.0 * 100.0 * 200.0;
    assert!(
        (stone_vol - exp_stone).abs() / exp_stone < 1e-4,
        "stone_vol={stone_vol} exp={exp_stone}"
    );
    assert!(
        (brass_vol - exp_brass).abs() / exp_brass < 1e-4,
        "brass_vol={brass_vol} exp={exp_brass} (later solid must not be cut by earlier void)"
    );

    // Both baked meshes are closed
    let stone_raw = bimmux_geom::parse_inline_mesh(&baked_arr[0]["mesh"], 1.0).unwrap();
    let brass_raw = bimmux_geom::parse_inline_mesh(&baked_arr[1]["mesh"], 1.0).unwrap();
    assert!(bimmux_geom::mesh_is_closed(&stone_raw));
    assert!(bimmux_geom::mesh_is_closed(&brass_raw));

    // bimmux-geom parametric compilation produces the same two bodies with matching volumes and closed meshes
    let mut lvl_z = HashMap::new();
    lvl_z.insert("level 1".to_string(), 0.0);
    let ctx = bimmux_geom::IrV03Context::from_doc(&ir, 1.0, &lvl_z);
    let inst = ir["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["kind"] == "family_instance")
        .unwrap();
    let parts = bimmux_geom::build_family_instance_v03_parts(inst, &ctx, 1.0, 0.0, [0.7, 0.7, 0.7, 1.0]);
    assert_eq!(parts.len(), 2);
    assert!(bimmux_geom::mesh_is_closed(&parts[0].0));
    assert!(bimmux_geom::mesh_is_closed(&parts[1].0));
    let v0 = bimmux_geom::mesh_signed_volume(&parts[0].0);
    let v1 = bimmux_geom::mesh_signed_volume(&parts[1].0);
    assert!((v0 - exp_stone).abs() / exp_stone < 1e-4, "v0={v0} exp={exp_stone}");
    assert!((v1 - exp_brass).abs() / exp_brass < 1e-4, "v1={v1} exp={exp_brass}");
}

#[test]
fn arc123_unsupported_forms_and_plan_symbols_polyline_style_warnings() {
    let project = json!({
        "uid": 12302,
        "library": {
            "1": { "kind": "family", "name": "FamUnsupported", "guid": "fam-u" },
            "2": { "kind": "family-type", "name": "FamUnsupported: A", "guid": "ft-u" },
            "3": { "kind": "family", "name": "FamSymbols", "guid": "fam-s" },
            "4": { "kind": "family-type", "name": "FamSymbols: A", "guid": "ft-s" }
        },
        "families": {
            "FamUnsupported": {
                "category": "generic",
                "types": { "A": {} },
                "forms": [
                    // 0: sweep
                    {
                        "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                        "sketch": [{ "start": [0.0, 0.0], "end": [500.0, 0.0] }],
                        "sweep": { "profile": [{ "start": [0.0, 0.0], "end": [50.0, 0.0] }, { "start": [50.0, 0.0], "end": [50.0, 50.0] }, { "start": [50.0, 50.0], "end": [0.0, 0.0] }] }
                    },
                    // 1: swept_blend (sweep with end)
                    {
                        "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                        "sketch": [{ "start": [0.0, 0.0], "end": [500.0, 0.0] }],
                        "sweep": {
                            "profile": [{ "start": [0.0, 0.0], "end": [50.0, 0.0] }, { "start": [50.0, 0.0], "end": [50.0, 50.0] }, { "start": [50.0, 50.0], "end": [0.0, 0.0] }],
                            "end": [{ "start": [0.0, 0.0], "end": [25.0, 0.0] }, { "start": [25.0, 0.0], "end": [25.0, 25.0] }, { "start": [25.0, 25.0], "end": [0.0, 0.0] }]
                        }
                    },
                    // 2: blend with non-zero twist
                    {
                        "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                        "sketch": [
                            { "start": [0.0, 0.0], "end": [200.0, 0.0] },
                            { "start": [200.0, 0.0], "end": [200.0, 200.0] },
                            { "start": [200.0, 200.0], "end": [0.0, 200.0] },
                            { "start": [0.0, 200.0], "end": [0.0, 0.0] }
                        ],
                        "top": [
                            { "start": [20.0, 20.0], "end": [180.0, 20.0] },
                            { "start": [180.0, 20.0], "end": [180.0, 180.0] },
                            { "start": [180.0, 180.0], "end": [20.0, 180.0] },
                            { "start": [20.0, 180.0], "end": [20.0, 20.0] }
                        ],
                        "from": 0.0,
                        "to": 500.0,
                        "twist": 1
                    },
                    // 3: revolve
                    {
                        "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                        "sketch": [
                            { "start": [100.0, 0.0], "end": [200.0, 0.0] },
                            { "start": [200.0, 0.0], "end": [200.0, 100.0] },
                            { "start": [200.0, 100.0], "end": [100.0, 100.0] },
                            { "start": [100.0, 100.0], "end": [100.0, 0.0] },
                            { "start": [0.0, 0.0], "end": [0.0, 200.0], "axis": true }
                        ],
                        "from": 0.0,
                        "to": 360.0
                    }
                ]
            },
            "FamSymbols": {
                "category": "door",
                "types": { "A": {} },
                "forms": [{
                    "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                    "sketch": [
                        { "start": [0.0, 0.0], "end": [900.0, 0.0] },
                        { "start": [900.0, 0.0], "end": [900.0, 50.0] },
                        { "start": [900.0, 50.0], "end": [0.0, 50.0] },
                        { "start": [0.0, 50.0], "end": [0.0, 0.0] }
                    ],
                    "from": 0.0,
                    "to": 2100.0
                }],
                "symbols": [
                    // 5-point closed polyline rectangle -> 4 line segments with style -> subcategory
                    { "line": [[0.0, 0.0], [900.0, 0.0], [900.0, 50.0], [0.0, 50.0], [0.0, 0.0]], "style": "Leaf Outline" },
                    // Legacy subcategory field still works
                    { "line": [[0.0, 0.0], [0.0, 900.0]], "subcategory": "Plan Swing" },
                    // Arc using style
                    { "arc": { "centre": [0.0, 0.0], "radius": 900.0, "from": 0.0, "to": 90.0 }, "style": "Swing Arc" },
                    // Unsupported symbols -> warnings
                    { "text": { "at": [100.0, 100.0], "height": 50.0, "value": "D1" } },
                    { "dot": { "centre": [50.0, 50.0], "radius": 10.0 } },
                    { "fill": { "rings": [[[0.0, 0.0], [50.0, 0.0], [50.0, 50.0], [0.0, 50.0]]] } }
                ]
            }
        },
        "elements": {
            "10": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "11": { "guid": "c1", "category": "component", "family": "fam-u", "type": "ft-u", "level": "lvl-1", "at": [0.0, 0.0] },
            "12": { "guid": "c2", "category": "component", "family": "fam-s", "type": "ft-s", "level": "lvl-1", "at": [2000.0, 0.0] }
        }
    });

    let ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    let warns: Vec<&Value> = ir["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["level"] == "warn")
        .collect();

    for kind in ["sweep", "swept_blend", "twist", "revolve"] {
        assert!(
            warns.iter().any(|w| {
                let msg = w["message"].as_str().unwrap_or("");
                let uk = w["metrics"]["unsupported_kind"].as_str().unwrap_or("");
                msg.contains("FamUnsupported") && (uk == kind || msg.contains(kind))
            }),
            "missing warn for unsupported form kind '{}': {:?}",
            kind,
            warns
        );
    }

    // Unsupported plan symbols emit warnings naming family and symbol type (`dot` is now supported)
    for sym_kind in ["text", "fill"] {
        assert!(
            warns.iter().any(|w| {
                let msg = w["message"].as_str().unwrap_or("");
                let sk = w["metrics"]["symbol_kind"].as_str().unwrap_or("");
                msg.contains("FamSymbols") && (sk == sym_kind || msg.contains(sym_kind))
            }),
            "missing warn for unsupported plan symbol '{}': {:?}",
            sym_kind,
            warns
        );
    }

    // Plan symbols: 4 segments from 5-pt polyline + 1 legacy 2-pt line + 1 arc + 1 dot = 7 total in BOTH parametric and evaluated symbols_2d
    let f_sym = ir["family_definitions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == "FamSymbols")
        .unwrap();
    let top_syms = f_sym["symbols_2d"].as_array().unwrap();
    let param_syms = f_sym["parametric"]["symbols_2d"].as_array().unwrap();
    assert_eq!(top_syms.len(), 7, "top symbols_2d={:?}", top_syms);
    assert_eq!(param_syms.len(), 7, "param symbols_2d={:?}", param_syms);

    assert_eq!(
        top_syms.iter().filter(|s| s["subcategory"] == "Leaf Outline").count(),
        4
    );
    assert_eq!(
        param_syms.iter().filter(|s| s["subcategory"] == "Leaf Outline").count(),
        4
    );
    assert!(top_syms.iter().any(|s| s["type"] == "line" && s["subcategory"] == "Plan Swing"));
    assert!(top_syms.iter().any(|s| s["type"] == "arc" && s["subcategory"] == "Swing Arc"));
    assert!(param_syms.iter().any(|s| s["type"] == "arc" && s["subcategory"] == "Swing Arc"));
    assert!(top_syms.iter().any(|s| s["type"] == "dot" && s["radius"] == 10.0));
    assert!(param_syms.iter().any(|s| s["type"] == "dot" && s["radius"] == "10"));
}

#[test]
fn arc138_level_and_grid_default_keys_are_stable_across_rebuilds_and_never_collide() {
    let build = |prefix: &str| {
        json!({
            "uid": 13801,
            "elements": {
                "1": { "guid": format!("{prefix}-l1"), "category": "level", "name": "Этаж 1", "elevation": 0.0 },
                "2": { "guid": format!("{prefix}-l2"), "category": "level", "name": "Этаж 2", "elevation": 3300.0 },
                "3": { "guid": format!("{prefix}-l3"), "category": "level", "name": "Level 1", "elevation": 6600.0 },
                "4": { "guid": format!("{prefix}-l4"), "category": "level", "name": "Level_1", "elevation": 9900.0 },
                "5": { "guid": format!("{prefix}-l5"), "category": "level", "name": "Level 1", "elevation": 13200.0 },
                "6": { "guid": format!("{prefix}-l6"), "category": "level", "name": "Кровля", "elevation": 16500.0, "params": { "bimmux_sync_key": "custom/level/roof" } },
                "10": { "guid": format!("{prefix}-g1"), "category": "grid", "name": "1", "start": [0.0, 0.0], "end": [0.0, 10000.0] },
                "11": { "guid": format!("{prefix}-g2"), "category": "grid", "name": "1.1", "start": [3000.0, 0.0], "end": [3000.0, 10000.0] },
                "12": { "guid": format!("{prefix}-g3"), "category": "grid", "name": "A", "start": [0.0, 0.0], "end": [10000.0, 0.0] },
                "13": { "guid": format!("{prefix}-g4"), "category": "grid", "name": "А", "start": [0.0, 6000.0], "end": [10000.0, 6000.0] },
                "14": { "guid": format!("{prefix}-g5"), "category": "grid", "name": "Б1-1", "start": [0.0, 9000.0], "end": [10000.0, 9000.0] },
                "15": { "guid": format!("{prefix}-g6"), "category": "grid", "name": "Grid/1", "start": [6000.0, 0.0], "end": [6000.0, 10000.0] },
                "16": { "guid": format!("{prefix}-g7"), "category": "grid", "name": "Grid:1", "start": [9000.0, 0.0], "end": [9000.0, 10000.0] },
                "17": { "guid": format!("{prefix}-g8"), "category": "grid", "name": "1", "start": [12000.0, 0.0], "end": [12000.0, 10000.0] }
            }
        })
    };

    let mut ir_a = convert_bimc_project(&build("build-a-guid"), None, None, "internal", None, false).unwrap();
    let mut ir_b = convert_bimc_project(&build("build-b-guid"), None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir_a).unwrap();
    validate_and_enrich_ir(&mut ir_b).unwrap();

    let keys_of = |doc: &Value| -> Vec<(String, String, String)> {
        doc["elements"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| {
                (
                    e["extensions"]["bimcraft_id"].as_str().unwrap().to_string(),
                    e["kind"].as_str().unwrap().to_string(),
                    e["sync_key"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    };

    let ka = keys_of(&ir_a);
    let kb = keys_of(&ir_b);
    assert_eq!(ka.len(), 14);
    assert_eq!(ka, kb, "all 14 level/grid keys must match across rebuilds with new GUIDs");

    // All keys must be strictly unique (no collisions across Cyrillic/Latin, space/underscore, slash/colon, or duplicate names).
    let unique: HashSet<&str> = ka.iter().map(|(_, _, k)| k.as_str()).collect();
    assert_eq!(unique.len(), ka.len(), "duplicate keys found: {:?}", ka);

    // Explicit bimmux_sync_key still wins.
    let roof = ka.iter().find(|(id, _, _)| id == "6").unwrap();
    assert_eq!(roof.2, "custom/level/roof");

    // Pure ASCII safe names stay clean and readable; Cyrillic gets transliterated + hash.
    let g_lat_a = ka.iter().find(|(id, _, _)| id == "12").unwrap();
    let g_cyr_a = ka.iter().find(|(id, _, _)| id == "13").unwrap();
    assert_eq!(g_lat_a.2, "bimcraft/grid/A");
    assert!(g_cyr_a.2.starts_with("bimcraft/grid/A_"), "cyrillic grid key={}", g_cyr_a.2);
    assert_ne!(g_lat_a.2, g_cyr_a.2);

    let l_cyr = ka.iter().find(|(id, _, _)| id == "1").unwrap();
    assert!(l_cyr.2.starts_with("bimcraft/level/Etazh_1_"), "cyrillic level key={}", l_cyr.2);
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
fn arc135_empty_form_window_and_door_families_emit_opening_without_family_definition() {
    let project = json!({
        "uid": 13501,
        "library": {
            "1": { "kind": "type:wall", "name": "Wall200", "guid": "wt-200" },
            "2": { "kind": "family", "name": "PlainHoleWin", "guid": "f-hole-w" },
            "3": { "kind": "family-type", "name": "PlainHoleWin: 1400x2400", "guid": "ft-hole-w" },
            "4": { "kind": "family", "name": "PlainHoleDoor", "guid": "f-hole-d" },
            "5": { "kind": "family-type", "name": "PlainHoleDoor: 1000x2100", "guid": "ft-hole-d" },
            "6": { "kind": "family", "name": "SolidWindow", "guid": "f-solid-w" },
            "7": { "kind": "family-type", "name": "SolidWindow: 1200x1500", "guid": "ft-solid-w" }
        },
        "types": {
            "wall": {
                "Wall200": { "thickness": 200.0 }
            }
        },
        "families": {
            "PlainHoleWin": {
                "category": "window",
                "parameters": [
                    { "name": "Width", "kind": "length", "value": null },
                    { "name": "Height", "kind": "length", "value": null }
                ],
                "types": {
                    "1400x2400": { "Width": 1400.0, "Height": 2400.0 }
                },
                "forms": []
            },
            "PlainHoleDoor": {
                "category": "door",
                "parameters": [
                    { "name": "Width", "kind": "length", "value": 1000.0 },
                    { "name": "Height", "kind": "length", "value": 2100.0 }
                ],
                "types": {
                    "1000x2100": {}
                },
                "forms": []
            },
            "SolidWindow": {
                "category": "window",
                "parameters": [
                    { "name": "Width", "kind": "length", "value": 1200.0 },
                    { "name": "Height", "kind": "length", "value": 1500.0 }
                ],
                "types": { "1200x1500": { "Width": 1200.0, "Height": 1500.0 } },
                "forms": [{
                    "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                    "sketch": [
                        { "start": [-600.0, -30.0], "end": [600.0, -30.0] },
                        { "start": [600.0, -30.0], "end": [600.0, 30.0] },
                        { "start": [600.0, 30.0], "end": [-600.0, 30.0] },
                        { "start": [-600.0, 30.0], "end": [-600.0, -30.0] }
                    ],
                    "from": 0.0,
                    "to": 1500.0
                }]
            }
        },
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 500.0 },
            // Wall drawn along exterior-finish at Y=0 -> middle plane at Y=-100
            "10": {
                "guid": "w-ext",
                "category": "wall",
                "type": "wt-200",
                "level": "lvl-1",
                "start": [0.0, 0.0],
                "end": [6000.0, 0.0],
                "height": 3500.0,
                "base_offset": 100.0,
                "location": "exterior-finish",
                "params": { "bimmux_sync_key": "wall/front" }
            },
            // Wall drawn along interior-finish at Y=4000 -> middle plane at Y=4100
            "11": {
                "guid": "w-int",
                "category": "wall",
                "type": "wt-200",
                "level": "lvl-1",
                "start": [0.0, 4000.0],
                "end": [6000.0, 4000.0],
                "height": 3500.0,
                "location": "interior-finish",
                "params": { "bimmux_sync_key": "wall/back" }
            },
            // Empty-form window -> opening with explicit sync_key in exterior-finish wall
            "20": {
                "guid": "op-win",
                "category": "window",
                "family": "f-hole-w",
                "type": "ft-hole-w",
                "host": "w-ext",
                "offset": 2000.0,
                "sill": 300.0,
                "params": { "bimmux_sync_key": "opening/front_01" }
            },
            // Empty-form door -> opening in interior-finish wall
            "21": {
                "guid": "op-door",
                "category": "door",
                "family": "f-hole-d",
                "type": "ft-hole-d",
                "host": "w-int",
                "offset": 3000.0,
                "sill": 0.0
            },
            // Normal window with forms -> stays family_instance and emits family_definition
            "22": {
                "guid": "win-solid",
                "category": "window",
                "family": "f-solid-w",
                "type": "ft-solid-w",
                "host": "w-ext",
                "offset": 4500.0,
                "sill": 900.0
            }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();

    // Empty opening families must NOT be emitted in family_definitions[]
    let fdefs = ir["family_definitions"].as_array().unwrap();
    assert_eq!(fdefs.len(), 1, "only SolidWindow should be emitted: {:?}", fdefs);
    assert_eq!(fdefs[0]["name"], "SolidWindow");

    let els = ir["elements"].as_array().unwrap();
    let op1 = els.iter().find(|e| e["sync_key"] == "opening/front_01").expect("explicit sync_key preserved");
    assert_eq!(op1["kind"], "opening");
    assert_eq!(op1["host_sync_key"], "wall/front");
    let bnd1 = op1["boundary"].as_array().unwrap();
    assert_eq!(bnd1.len(), 4);
    // Wall middle is at Y = -100, offset = 2000, width = 1400 -> X in [1300, 2700]
    // Z = lvl_elev(500) + base_offset(100) + sill(300) = 900 .. 900 + 2400 = 3300
    assert_eq!(bnd1[0], json!({ "type": "line", "start": [1300.0, -100.0, 900.0], "end": [2700.0, -100.0, 900.0] }));
    assert_eq!(bnd1[1], json!({ "type": "line", "start": [2700.0, -100.0, 900.0], "end": [2700.0, -100.0, 3300.0] }));
    assert_eq!(bnd1[2], json!({ "type": "line", "start": [2700.0, -100.0, 3300.0], "end": [1300.0, -100.0, 3300.0] }));
    assert_eq!(bnd1[3], json!({ "type": "line", "start": [1300.0, -100.0, 3300.0], "end": [1300.0, -100.0, 900.0] }));

    // Door opening in interior-finish wall: middle Y = 4100, X in [2500, 3500], Z in [500, 2600]
    let op2 = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "21").unwrap();
    assert_eq!(op2["kind"], "opening");
    assert_eq!(op2["host_sync_key"], "wall/back");
    let bnd2 = op2["boundary"].as_array().unwrap();
    assert_eq!(bnd2.len(), 4);
    assert_eq!(bnd2[0]["start"], json!([2500.0, 4100.0, 500.0]));
    assert_eq!(bnd2[1]["end"], json!([3500.0, 4100.0, 2600.0]));

    // Solid window stays family_instance
    let solid = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "22").unwrap();
    assert_eq!(solid["kind"], "family_instance");
}

#[test]
fn arc136_room_boundary_is_curve_loop_with_lines_and_arcs() {
    let project = json!({
        "uid": 13601,
        "room_area": "centerline",
        "types": {
            "wall": { "W200": { "thickness": 200.0 } }
        },
        "library": {
            "1": { "kind": "type:wall", "name": "W200", "guid": "wt-200" }
        },
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            // Straight 4m x 3m room
            "10": { "guid": "w1", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [0.0, 0.0], "end": [4000.0, 0.0] },
            "11": { "guid": "w2", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [4000.0, 0.0], "end": [4000.0, 3000.0] },
            "12": { "guid": "w3", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [4000.0, 3000.0], "end": [0.0, 3000.0] },
            "13": { "guid": "w4", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [0.0, 3000.0], "end": [0.0, 0.0] },
            "14": { "guid": "rm-rect", "category": "room", "level": "lvl-1", "point": [2000.0, 1500.0], "name": "RectRoom", "number": "101" },
            // Bay room with one -90 deg curved wall on top
            "20": { "guid": "bw1", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [10000.0, 0.0], "end": [14000.0, 0.0] },
            "21": { "guid": "bw2", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [14000.0, 0.0], "end": [14000.0, 4000.0] },
            "22": { "guid": "bw3", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [10000.0, 4000.0], "end": [14000.0, 4000.0], "arc": -90.0 },
            "23": { "guid": "bw4", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [10000.0, 4000.0], "end": [10000.0, 0.0] },
            "24": { "guid": "rm-bay", "category": "room", "level": "lvl-1", "point": [12000.0, 2000.0], "name": "BayRoom", "number": "102" }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();
    let els = ir["elements"].as_array().unwrap();

    let assert_closed_curve_loop = |bnd: &[Value]| {
        assert!(!bnd.is_empty());
        for (i, seg) in bnd.iter().enumerate() {
            let kind = seg["type"].as_str().expect("curve segment must have type");
            assert!(kind == "line" || kind == "arc", "unexpected curve type: {kind}");
            assert_eq!(seg["start"].as_array().unwrap().len(), 3);
            assert_eq!(seg["end"].as_array().unwrap().len(), 3);
            if kind == "arc" {
                assert_eq!(seg["mid"].as_array().unwrap().len(), 3);
            }
            let next = &bnd[(i + 1) % bnd.len()];
            let e = seg["end"].as_array().unwrap();
            let s = next["start"].as_array().unwrap();
            let gap = (0..3)
                .map(|k| (e[k].as_f64().unwrap() - s[k].as_f64().unwrap()).powi(2))
                .sum::<f64>()
                .sqrt();
            assert!(gap < 1e-3, "open gap {gap} between segments {i} and {}", (i + 1) % bnd.len());
        }
    };

    let rect = els.iter().find(|e| e["kind"] == "room" && e["name"] == "RectRoom").unwrap();
    let rect_bnd = rect["boundary"].as_array().unwrap();
    assert_eq!(rect_bnd.len(), 4, "rect_bnd={:?}", rect_bnd);
    assert!(rect_bnd.iter().all(|s| s["type"] == "line"));
    assert_closed_curve_loop(rect_bnd);

    let bay = els.iter().find(|e| e["kind"] == "room" && e["name"] == "BayRoom").unwrap();
    let bay_bnd = bay["boundary"].as_array().unwrap();
    assert_closed_curve_loop(bay_bnd);
    let arc_count = bay_bnd.iter().filter(|s| s["type"] == "arc").count();
    let line_count = bay_bnd.iter().filter(|s| s["type"] == "line").count();
    assert_eq!(arc_count, 1, "expected 1 arc segment in bay room boundary: {:?}", bay_bnd);
    assert_eq!(line_count, 3, "expected 3 line segments in bay room boundary: {:?}", bay_bnd);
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
fn arc152_unenclosed_room_diagnostic_and_area_scheme_roundtrip() {
    let project = json!({
        "uid": 15201,
        "library": {
            "1": { "kind": "type:wall", "name": "W200", "guid": "wt-200" }
        },
        "types": {
            "wall": { "W200": { "thickness": 200.0 } }
        },
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            // Three walls + one non-room-bounding storefront leaves Room 101 unenclosed
            "2": { "guid": "w-1", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [0.0, 0.0], "end": [5000.0, 0.0], "height": 3000.0 },
            "3": { "guid": "w-2", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [5000.0, 0.0], "end": [5000.0, 4000.0], "height": 3000.0 },
            "4": { "guid": "w-3", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [5000.0, 4000.0], "end": [0.0, 4000.0], "height": 3000.0 },
            "5": { "guid": "w-4", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [0.0, 4000.0], "end": [0.0, 0.0], "height": 3000.0, "room_bounding": false },
            "6": { "guid": "rm-open", "category": "room", "level": "lvl-1", "point": [2500.0, 2000.0], "name": "Open Hall", "number": "101" },
            // Explicit area polygon with scheme and hole
            "7": {
                "guid": "ar-1",
                "category": "area",
                "level": "lvl-1",
                "name": "Gross Zone",
                "number": "A1",
                "area_scheme": "Gross Building",
                "boundary": [[0.0, 0.0], [10000.0, 0.0], [10000.0, 5000.0], [0.0, 5000.0]],
                "openings": [[[1000.0, 1000.0], [2000.0, 1000.0], [2000.0, 2000.0], [1000.0, 2000.0]]]
            }
        }
    });

    let ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    let diags = ir["diagnostics"].as_array().expect("diagnostics array");
    let unenclosed = diags
        .iter()
        .find(|d| d["code"] == "BIMCRAFT_ROOMS_UNENCLOSED")
        .expect("BIMCRAFT_ROOMS_UNENCLOSED warning");
    assert_eq!(unenclosed["metrics"]["unenclosed_rooms"], 1);

    let els = ir["elements"].as_array().unwrap();
    let area = els
        .iter()
        .find(|e| e["kind"] == "area" && e["name"] == "Gross Zone")
        .expect("area element");
    assert_eq!(area["area_scheme"], "Gross Building");
    assert_eq!(area["parameters"]["AreaScheme"], "Gross Building");
    // 50 m2 outer - 1 m2 opening = 49 m2
    assert!((area["area_m2"].as_f64().unwrap() - 49.0).abs() < 0.01);
    assert_eq!(area["boundary"].as_array().unwrap().len(), 4);
    assert_eq!(area["openings"].as_array().unwrap().len(), 1);

    // BIMCraft has no area element: neither the IR area nor one left in the base project is written.
    let res = convert_ir_to_bimc_project_with_diagnostics(&ir, Some(project), None).unwrap();
    assert!(res.written >= 2);
    assert_eq!(res.skipped, 1);
    let elems = res.project["elements"].as_object().unwrap();
    assert!(elems.values().all(|e| e["category"] != "area"));
    let dropped = res
        .diagnostics
        .iter()
        .find(|d| d["code"] == "BIMCRAFT_WRITE_ELEMENTS_DROPPED")
        .expect("area reported");
    assert!(dropped["message"].as_str().unwrap().contains("BIMCraft has no area element"));
    assert!(res.diagnostics.iter().any(|d| d["code"] == "BIMCRAFT_BASE_AREAS_REMOVED"));
}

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
fn arc212_non_model_tags_of_bimcraft_are_not_reported_as_unsupported_3d() {
    let tags = [
        "line", "region", "planview", "detail", "image", "table", "detailgroup", "repeatingdetail",
        "northarrow", "dimension3d", "rebardetail", "panelschedule", "text", "detail_line",
    ];
    let mut elements = Map::new();
    for (i, tag) in tags.iter().enumerate() {
        elements.insert(i.to_string(), json!({ "guid": format!("g-{i}"), "category": tag }));
    }
    let project = json!({ "uid": 21202, "elements": elements });
    let ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    let diags = ir["diagnostics"].as_array().unwrap();
    assert!(!diags.iter().any(|d| d["message"].as_str().unwrap_or("").contains("unsupported 3D")));
    let skipped = diags.iter().find(|d| d["code"] == "BIMCRAFT_SKIPPED_NON_MODEL").unwrap();
    assert_eq!(skipped["metrics"]["skipped"], tags.len());
}

#[test]
fn arc153_floor_structural_flag_propagates_and_prevents_gfa_double_count() {
    let project = json!({
        "uid": 15301,
        "library": {
            "1": { "kind": "type:floor", "name": "Concrete Slab 200", "guid": "ft-slab" },
            "2": { "kind": "type:floor", "name": "Floor Layer 50", "guid": "ft-finish" }
        },
        "types": {
            "floor": {
                "Concrete Slab 200": { "thickness": 200.0 },
                "Floor Layer 50": { "thickness": 50.0 }
            }
        },
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "2": {
                "guid": "fl-struct",
                "category": "floor",
                "type": "ft-slab",
                "level": "lvl-1",
                "offset": -50.0,
                "structural": true,
                "boundary": [[0.0, 0.0], [10000.0, 0.0], [10000.0, 8000.0], [0.0, 8000.0]]
            },
            "3": {
                "guid": "fl-finish",
                "category": "floor",
                "type": "ft-finish",
                "level": "lvl-1",
                "offset": 0.0,
                "boundary": [[0.0, 0.0], [10000.0, 0.0], [10000.0, 8000.0], [0.0, 8000.0]]
            }
        }
    });

    let ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    let els = ir["elements"].as_array().unwrap();
    let fl_struct = els
        .iter()
        .find(|e| e["extensions"]["bimcraft_id"] == "2")
        .unwrap();
    let fl_finish = els
        .iter()
        .find(|e| e["extensions"]["bimcraft_id"] == "3")
        .unwrap();
    assert_eq!(fl_struct["structural"], json!(true));
    assert_eq!(fl_finish["structural"], json!(false));

    // Verify metrics engine GFA anti-double-count uses the propagated structural flags -> 80 m2, not 160 m2
    let rules = bimmux_workspace::config::default_international_classify_rules();
    let dash = bimmux_workspace::config::DashboardConfig::default();
    let report = bimmux_workspace::metrics::compute_metrics_report(
        &ir,
        "iso-9836",
        &rules,
        &dash,
        3000.0,
        &std::collections::HashSet::new(),
        None,
        false,
        true,
        None,
    )
    .unwrap();
    let gfa = report.metrics.iter().find(|m| m.id == "gfa").unwrap();
    assert!(
        (gfa.value.unwrap() - 80.0).abs() < 0.05,
        "expected GFA=80 m2 without finish double-count, got {:?}",
        gfa.value
    );

    // Roundtrip IR -> BIMCraft preserves structural: true and omits false
    let (rt_bimc, _, _) = convert_ir_to_bimc_project(&ir, None, None).unwrap();
    let rt_floors: Vec<&Value> = rt_bimc["elements"]
        .as_object()
        .unwrap()
        .values()
        .filter(|e| e["category"] == "floor")
        .collect();
    assert_eq!(rt_floors.len(), 2);
    assert_eq!(
        rt_floors
            .iter()
            .filter(|f| f.get("structural").and_then(Value::as_bool) == Some(true))
            .count(),
        1
    );
}

#[test]
fn arc161_stair_offset_sign_waist_risers_hosted_railing_and_roundtrip() {
    let project = json!({
        "uid": 16101,
        "library": {
            "1": { "kind": "type:stair", "name": "Flight", "guid": "st-type-1" }
        },
        "types": {
            "stair": {
                "Flight": { "waist": 180.0 }
            }
        },
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "L1", "elevation": 0.0 },
            "2": { "guid": "lvl-2", "category": "level", "name": "L2", "elevation": 3600.0 },
            // BIMCraft base_offset = -1650 -> 1650 mm ABOVE L1 (IR base_offset = +1650, z_base = 1650)
            "3": {
                "guid": "st-up",
                "category": "stair",
                "type": "st-type-1",
                "level": "lvl-1",
                "height": 1650.0,
                "base_offset": -1650.0,
                "riser": 150.0,
                "tread": 300.0,
                "width": 1150.0,
                "start": [0.0, 2000.0],
                "angle": 0.0
            },
            // BIMCraft base_offset = 600 -> 600 mm BELOW L2 (IR base_offset = -600, z_base = 3000)
            "4": {
                "guid": "st-down",
                "category": "stair",
                "type": "st-type-1",
                "level": "lvl-2",
                "height": 1800.0,
                "base_offset": 600.0,
                "riser": 150.0,
                "tread": 300.0,
                "width": 1150.0,
                "start": [0.0, 4000.0],
                "angle": 0.0
            },
            // Stair spanning L1..L2 with BIMCraft base_offset=300 (down 300 -> -300) and top_offset=300 (down 300 -> 3300) => rise = 3600
            "5": {
                "guid": "st-top",
                "category": "stair",
                "type": "st-type-1",
                "level": "lvl-1",
                "top_level": "lvl-2",
                "base_offset": 300.0,
                "top_offset": 300.0,
                "riser": 150.0,
                "tread": 300.0,
                "width": 1150.0,
                "start": [0.0, 6000.0],
                "angle": 0.0
            },
            // Railing hosted on st-up (must start at Z=1650 and climb to Z=3300)
            "6": {
                "guid": "rl-hosted",
                "category": "railing",
                "level": "lvl-1",
                "host": "st-up",
                "side": "left",
                "height": 1000.0
            },
            // Freestanding railing with BIMCraft base_offset=+500 (positive = UP, must NOT be inverted or double-added)
            "7": {
                "guid": "rl-free",
                "category": "railing",
                "level": "lvl-1",
                "path": [[0.0, 8000.0], [3000.0, 8000.0]],
                "base_offset": 500.0,
                "height": 1000.0
            },
            // Ramp with positive base_offset (keeps positive = UP convention)
            "8": {
                "guid": "rmp-1",
                "category": "ramp",
                "level": "lvl-1",
                "base_offset": 250.0,
                "height": 600.0,
                "width": 1200.0,
                "start": [0.0, 10000.0],
                "angle": 0.0
            }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();
    let els = ir["elements"].as_array().unwrap();

    let st_up = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "3").unwrap();
    assert!((st_up["base_offset"].as_f64().unwrap() - 1650.0).abs() < 1e-6);
    assert!((st_up["runs"][0]["base_elevation"].as_f64().unwrap() - 1650.0).abs() < 1e-6);
    assert!((st_up["height"].as_f64().unwrap() - 1650.0).abs() < 1e-6);
    assert_eq!(st_up["riser_count"].as_u64(), Some(11));
    assert!((st_up["waist_thickness"].as_f64().unwrap() - 180.0).abs() < 1e-6);
    assert!((st_up["length"].as_f64().unwrap() - 3000.0).abs() < 1e-6);

    let st_down = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "4").unwrap();
    assert!((st_down["base_offset"].as_f64().unwrap() - (-600.0)).abs() < 1e-6);
    assert!((st_down["runs"][0]["base_elevation"].as_f64().unwrap() - 3000.0).abs() < 1e-6);
    assert_eq!(st_down["riser_count"].as_u64(), Some(12));
    assert!((st_down["length"].as_f64().unwrap() - 3300.0).abs() < 1e-6);

    let st_top = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "5").unwrap();
    assert!((st_top["base_offset"].as_f64().unwrap() - (-300.0)).abs() < 1e-6);
    assert!((st_top["top_offset"].as_f64().unwrap() - (-300.0)).abs() < 1e-6);
    assert!((st_top["height"].as_f64().unwrap() - 3600.0).abs() < 1e-6);

    let rl_hosted = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "6").unwrap();
    // Hosted stair railing follows the nosing line: starts at base_z + riser = 1650 + 150 = 1800, climbs to 3300
    assert!((rl_hosted["path"][0]["start"][2].as_f64().unwrap() - 1800.0).abs() < 1e-6);
    assert!((rl_hosted["path"][0]["end"][2].as_f64().unwrap() - 3300.0).abs() < 1e-6);

    let rl_free = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "7").unwrap();
    assert!((rl_free["base_offset"].as_f64().unwrap() - 500.0).abs() < 1e-6);
    // Path stays on level datum (0.0) so base_offset (+500) is not double-applied in geom/Revit
    assert!((rl_free["path"][0]["start"][2].as_f64().unwrap() - 0.0).abs() < 1e-6);

    let rmp = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "8").unwrap();
    assert!((rmp["base_offset"].as_f64().unwrap() - 250.0).abs() < 1e-6);
    assert!((rmp["start"][2].as_f64().unwrap() - 250.0).abs() < 1e-6);

    // Round-trip IR -> .bimc -> IR must restore BIMCraft downward stair offsets and preserve railing/ramp sign
    let (bimc_rt, _, _) = convert_ir_to_bimc_project(&ir, None, Some("arc161")).unwrap();
    let rt_els = bimc_rt["elements"].as_object().unwrap();
    let find_rt = |sk: &str| {
        rt_els
            .values()
            .find(|v| v["params"]["bimmux_sync_key"].as_str() == Some(sk))
            .expect("roundtrip element")
    };
    let rt_st_up = find_rt(st_up["sync_key"].as_str().unwrap());
    assert!((rt_st_up["base_offset"].as_f64().unwrap() - (-1650.0)).abs() < 1e-6);
    let rt_st_down = find_rt(st_down["sync_key"].as_str().unwrap());
    assert!((rt_st_down["base_offset"].as_f64().unwrap() - 600.0).abs() < 1e-6);
    let rt_st_top = find_rt(st_top["sync_key"].as_str().unwrap());
    assert!((rt_st_top["base_offset"].as_f64().unwrap() - 300.0).abs() < 1e-6);
    assert!((rt_st_top["top_offset"].as_f64().unwrap() - 300.0).abs() < 1e-6);
    let rt_rl_free = find_rt(rl_free["sync_key"].as_str().unwrap());
    assert!((rt_rl_free["base_offset"].as_f64().unwrap() - 500.0).abs() < 1e-6);
    let rt_rmp = find_rt(rmp["sync_key"].as_str().unwrap());
    assert!((rt_rmp["base_offset"].as_f64().unwrap() - 250.0).abs() < 1e-6);

    let mut ir2 = convert_bimc_project(&bimc_rt, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir2).unwrap();
    let els2 = ir2["elements"].as_array().unwrap();
    let st_up2 = els2.iter().find(|e| e["sync_key"] == st_up["sync_key"]).unwrap();
    assert!((st_up2["base_offset"].as_f64().unwrap() - 1650.0).abs() < 1e-6);
    assert!((st_up2["runs"][0]["base_elevation"].as_f64().unwrap() - 1650.0).abs() < 1e-6);
    let st_down2 = els2.iter().find(|e| e["sync_key"] == st_down["sync_key"]).unwrap();
    assert!((st_down2["base_offset"].as_f64().unwrap() - (-600.0)).abs() < 1e-6);
    let st_top2 = els2.iter().find(|e| e["sync_key"] == st_top["sync_key"]).unwrap();
    assert!((st_top2["base_offset"].as_f64().unwrap() - (-300.0)).abs() < 1e-6);
    assert!((st_top2["top_offset"].as_f64().unwrap() - (-300.0)).abs() < 1e-6);
}

#[test]
fn arc162_low_positive_heights_pass_unchanged_and_non_positive_warns() {
    let project = json!({
        "uid": 16201,
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "L1", "elevation": 0.0 },
            "2": { "guid": "lvl-2", "category": "level", "name": "L2", "elevation": 3000.0 },
            // Positive heights < 100 mm (including < 10 mm) must pass through unchanged
            "3": { "guid": "w-5", "category": "wall", "level": "lvl-1", "start": [0.0, 0.0], "end": [3000.0, 0.0], "height": 5.0 },
            "4": { "guid": "w-14", "category": "wall", "level": "lvl-1", "start": [0.0, 1000.0], "end": [3000.0, 1000.0], "height": 14.2, "base_offset": 3000.0 },
            "5": { "guid": "w-99", "category": "wall", "level": "lvl-1", "start": [0.0, 2000.0], "end": [3000.0, 2000.0], "height": 99.0 },
            "6": { "guid": "c-40", "category": "column", "level": "lvl-1", "at": [1000.0, 3000.0], "height": 40.0 },
            "7": { "guid": "m-35", "category": "mass", "level": "lvl-1", "boundary": [[0.0, 4000.0], [1000.0, 4000.0], [1000.0, 5000.0], [0.0, 5000.0]], "height": 35.0 },
            // Zero and negative heights must emit warnings naming each element
            "8": { "guid": "w-zero", "category": "wall", "level": "lvl-1", "start": [0.0, 6000.0], "end": [3000.0, 6000.0], "height": 0.0 },
            "9": { "guid": "w-neg", "category": "wall", "level": "lvl-1", "start": [0.0, 7000.0], "end": [3000.0, 7000.0], "height": -25.0 },
            "10": { "guid": "c-inv", "category": "column", "level": "lvl-2", "top_level": "lvl-1", "at": [2000.0, 3000.0], "height": 3000.0 },
            "11": { "guid": "m-zero", "category": "mass", "level": "lvl-1", "boundary": [[0.0, 8000.0], [1000.0, 8000.0], [1000.0, 9000.0], [0.0, 9000.0]], "height": 0.0 }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();
    let els = ir["elements"].as_array().unwrap();

    let by_id = |id: &str| els.iter().find(|e| e["extensions"]["bimcraft_id"] == id);
    assert!((by_id("3").unwrap()["height"].as_f64().unwrap() - 5.0).abs() < 1e-6);
    assert!((by_id("4").unwrap()["height"].as_f64().unwrap() - 14.2).abs() < 1e-6);
    assert!((by_id("5").unwrap()["height"].as_f64().unwrap() - 99.0).abs() < 1e-6);
    assert!((by_id("6").unwrap()["height"].as_f64().unwrap() - 40.0).abs() < 1e-6);
    assert!((by_id("7").unwrap()["height"].as_f64().unwrap() - 35.0).abs() < 1e-6);

    // Zero/negative elements must not be silently clamped into positive elements
    assert!(by_id("8").is_none());
    assert!(by_id("9").is_none());
    assert!(by_id("10").is_none());
    assert!(by_id("11").is_none());

    // Each zero/negative element produces a warn diagnostic naming its bimcraft_id and sync_key
    let warns: Vec<&Value> = ir["diagnostics"]
        .as_array()
        .expect("diagnostics")
        .iter()
        .filter(|d| d["code"] == "BIMCRAFT_NON_POSITIVE_HEIGHT" && d["level"] == "warn")
        .collect();
    assert_eq!(warns.len(), 4, "expected 4 non-positive height warnings, got {:?}", warns);
    for id in ["8", "9", "10", "11"] {
        assert!(
            warns.iter().any(|w| {
                w["metrics"]["bimcraft_id"] == id
                    && w["message"].as_str().is_some_and(|m| m.contains(id))
            }),
            "missing warning naming element id {}",
            id
        );
    }
}

#[test]
fn arc163_curtain_cell_leaves_stand_on_grid_plane_across_directions_flips_and_mullions() {
    // Vertical mullion depth=220 offset_y=+90 (front=200, back=20),
    // horizontal mullion depth=100 offset_y=-30 (front=20, back=80),
    // panel thickness=24 offset=+15 (front=27, back=-3).
    // Envelope: front=200, back=80, thickness=280.
    // Grid plane from wall location line:
    //   exterior-finish -> -200, interior-finish -> +80, centre -> -60.
    // Leaf family has asymmetric Y profile [-22.5, +47.5] so flip_facing shifts the bbox.
    let leaf_forms = json!([
        {
            "from": 0.0, "to": 2400.0, "material": "Metal",
            "sketch": [
                { "start": [-500.0, -22.5], "end": [-440.0, -22.5] },
                { "start": [-440.0, -22.5], "end": [-440.0, 47.5] },
                { "start": [-440.0, 47.5], "end": [-500.0, 47.5] },
                { "start": [-500.0, 47.5], "end": [-500.0, -22.5] }
            ]
        },
        {
            "from": 0.0, "to": 2400.0, "material": "Metal",
            "sketch": [
                { "start": [440.0, -22.5], "end": [500.0, -22.5] },
                { "start": [500.0, -22.5], "end": [500.0, 47.5] },
                { "start": [500.0, 47.5], "end": [440.0, 47.5] },
                { "start": [440.0, 47.5], "end": [440.0, -22.5] }
            ]
        }
    ]);
    let cos30 = 30.0_f64.to_radians().cos();
    let sin30 = 30.0_f64.to_radians().sin();
    let project = json!({
        "uid": 16301,
        "library": {
            "1": { "kind": "type:wall", "name": "CW_Two", "guid": "wt-cw" },
            "2": { "kind": "type:wall", "name": "Solid_200", "guid": "wt-solid" },
            "3": { "kind": "type:mullion", "name": "V_Deep", "guid": "m-v" },
            "4": { "kind": "type:mullion", "name": "H_Shallow", "guid": "m-h" },
            "5": { "kind": "type:curtainpanel", "name": "Glazed_Off", "guid": "p-g" },
            "6": { "kind": "family", "name": "CW door", "guid": "fam-door" },
            "7": { "kind": "family", "name": "CW window", "guid": "fam-win" }
        },
        "types": {
            "mullion": {
                "V_Deep": { "profile": { "kind": "rectangular", "width": 60.0, "depth": 220.0 }, "offset_y": 90.0 },
                "H_Shallow": { "profile": { "kind": "rectangular", "width": 40.0, "depth": 100.0 }, "offset_y": -30.0 }
            },
            "curtain_panel": {
                "Glazed_Off": { "thickness": 24.0, "offset": 15.0 }
            },
            "wall": {
                "Solid_200": { "thickness": 200.0 },
                "CW_Two": {
                    "thickness": 280.0,
                    "curtain": {
                        "columns": { "segments": [1000.0, 1000.0, 1000.0], "fit": "flexible", "justify": "start" },
                        "rows": { "segments": [2400.0], "fit": "flexible", "justify": "start" },
                        "panels": [["p-g", "p-g", "p-g"]],
                        "vertical": [[{"type": "m-v"}, {"type": "m-v"}, {"type": "m-v"}]],
                        "horizontal": [[{"type": "m-h"}, {"type": "m-h"}, {"type": "m-h"}]],
                        "borders": {
                            "left": {"type": "m-v"}, "right": {"type": "m-v"},
                            "bottom": {"type": "m-h"}, "top": {"type": "m-h"}
                        }
                    }
                }
            }
        },
        "families": {
            "CW door": {
                "category": "door",
                "parameters": [{ "name": "Width", "kind": "length" }, { "name": "Height", "kind": "length" }],
                "types": { "T": { "Width": 1000.0, "Height": 2400.0 } },
                "forms": leaf_forms
            },
            "CW window": {
                "category": "window",
                "parameters": [{ "name": "Width", "kind": "length" }, { "name": "Height", "kind": "length" }],
                "types": { "T": { "Width": 1000.0, "Height": 2400.0 } },
                "forms": leaf_forms
            }
        },
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            // Curtain wall along +X, exterior-finish -> grid plane at y = -200
            "2": {
                "guid": "cw-x", "category": "wall", "type": "wt-cw", "level": "lvl-1",
                "start": [0.0, 0.0], "end": [3000.0, 0.0], "height": 2400.0, "location": "exterior-finish",
                "curtain": { "openings": [[0, 0], [2, 0]] }
            },
            "3": {
                "guid": "win-x", "category": "window", "family": "fam-win", "type": "T",
                "host": "cw-x", "cell": { "column": 0, "row": 0 }, "flip_facing": false, "flip_hand": false
            },
            "4": {
                "guid": "door-x-flip", "category": "door", "family": "fam-door", "type": "T",
                "host": "cw-x", "cell": { "column": 2, "row": 0 }, "flip_facing": true, "flip_hand": false
            },
            // Curtain wall at 30 deg, interior-finish -> grid plane shifted +80 along left normal (-sin30, cos30)
            "5": {
                "guid": "cw-30", "category": "wall", "type": "wt-cw", "level": "lvl-1",
                "start": [0.0, 4000.0], "end": [3000.0 * cos30, 4000.0 + 3000.0 * sin30], "height": 2400.0,
                "location": "interior-finish",
                "curtain": { "openings": [[1, 0]] }
            },
            "6": {
                "guid": "door-30-flip", "category": "door", "family": "fam-door", "type": "T",
                "host": "cw-30", "cell": { "column": 1, "row": 0 }, "flip_facing": true, "flip_hand": false
            },
            // Ordinary solid wall, exterior-finish -> wall middle at y = 8000 - 100 = 7900
            "7": {
                "guid": "w-solid", "category": "wall", "type": "wt-solid", "level": "lvl-1",
                "start": [0.0, 8000.0], "end": [3000.0, 8000.0], "height": 3000.0, "location": "exterior-finish"
            },
            "8": {
                "guid": "door-solid", "category": "door", "family": "fam-door", "type": "T",
                "host": "w-solid", "offset": 1500.0, "sill": 0.0, "flip_facing": false, "flip_hand": false
            }
        }
    });

    let ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    let level_z = HashMap::from([("level 1".to_string(), 0.0)]);
    let ctx = bimmux_geom::v03::IrV03Context::from_doc(&ir, 1.0, &level_z);
    let els = ir["elements"].as_array().unwrap();
    let by_id = |id: &str| els.iter().find(|e| e["extensions"]["bimcraft_id"] == id).unwrap();

    let mesh_bbox = |el: &Value| -> ([f64; 3], [f64; 3]) {
        let parts = bimmux_geom::v03::build_family_instance_v03_parts(el, &ctx, 1.0, 0.0, [1.0; 4]);
        assert!(!parts.is_empty());
        let mut mn = [f64::INFINITY; 3];
        let mut mx = [f64::NEG_INFINITY; 3];
        for ((verts, _), _, _) in parts {
            for v in verts {
                for k in 0..3 {
                    mn[k] = mn[k].min(v[k]);
                    mx[k] = mx[k].max(v[k]);
                }
            }
        }
        (mn, mx)
    };

    // 1. Curtain wall along +X (exterior-finish): IR curve at y=-200; mullions & panels keep exact world Y.
    assert!((by_id("2")["curve"]["start"][1].as_f64().unwrap() - (-200.0)).abs() < 1e-3);
    let cw_parts = bimmux_geom::curtain::curtain_parts(by_id("2"), &ctx.curtain, 1.0).unwrap();
    let (mut cw_y_min, mut cw_y_max) = (f64::INFINITY, f64::NEG_INFINITY);
    let hw = ctx.host_walls.get(&by_id("2")["sync_key"].as_str().unwrap().to_lowercase()).unwrap();
    for p in cw_parts {
        let (verts, _) = p.mesh(hw.p0, hw.dir_xy);
        for v in verts {
            cw_y_min = cw_y_min.min(v[1]);
            cw_y_max = cw_y_max.max(v[1]);
        }
    }
    // Envelope spans [-280, 0] in world Y (exterior face at 0, interior face at -280).
    assert!((cw_y_min - (-280.0)).abs() < 1e-3 && (cw_y_max - 0.0).abs() < 1e-3, "got [{cw_y_min}, {cw_y_max}]");

    // 2. Unflipped curtain window on cw-x: y in [-200 - 22.5, -200 + 47.5] = [-222.5, -152.5].
    let (mn, mx) = mesh_bbox(by_id("3"));
    assert!((mn[1] - (-222.5)).abs() < 1e-3 && (mx[1] - (-152.5)).abs() < 1e-3, "got [{}, {}]", mn[1], mx[1]);

    // 3. Flipped curtain door on cw-x: flips around grid plane y=-200 -> [-200 - 47.5, -200 + 22.5] = [-247.5, -177.5].
    let (mn, mx) = mesh_bbox(by_id("4"));
    assert!((mn[1] - (-247.5)).abs() < 1e-3 && (mx[1] - (-177.5)).abs() < 1e-3, "got [{}, {}]", mn[1], mx[1]);

    // 4. 30-degree curtain wall (interior-finish, grid_plane = +80) with flip_facing=true:
    // Across-wall projection (p - start_loc) . left_n must span [80 - 47.5, 80 + 22.5] = [32.5, 102.5].
    let left_30 = [-sin30, cos30];
    let parts30 = bimmux_geom::v03::build_family_instance_v03_parts(by_id("6"), &ctx, 1.0, 0.0, [1.0; 4]);
    let (mut n_min, mut n_max) = (f64::INFINITY, f64::NEG_INFINITY);
    for ((verts, _), _, _) in parts30 {
        for v in verts {
            let proj = (v[0] - 0.0) * left_30[0] + (v[1] - 4000.0) * left_30[1];
            n_min = n_min.min(proj);
            n_max = n_max.max(proj);
        }
    }
    assert!((n_min - 32.5).abs() < 1e-3 && (n_max - 102.5).abs() < 1e-3, "30deg flipped got [{n_min}, {n_max}]");

    // 5. Ordinary door in solid wall (exterior-finish, thickness 200) is unchanged: middle at y=7900.
    let (mn, mx) = mesh_bbox(by_id("8"));
    assert!((mn[1] - (7900.0 - 22.5)).abs() < 1e-3 && (mx[1] - (7900.0 + 47.5)).abs() < 1e-3, "solid got [{}, {}]", mn[1], mx[1]);
}

#[test]
fn arc159_structural_column_reads_types_structural_column_and_roundtrips() {
    let project = json!({
        "uid": 15901,
        "library": {
            "100": { "kind": "type:structuralcolumn", "name": "Pylon_Long", "guid": "sc-type-1" },
            "101": { "kind": "type:structuralcolumn", "name": "Pylon_400x400", "guid": "sc-type-2" }
        },
        "types": {
            "column": {
                "Rectangular 400 x 400": { "width": 400.0, "depth": 400.0, "round": false }
            },
            "structural_column": {
                "Pylon_Long": { "width": 300.0, "depth": 5000.0, "round": false },
                "Pylon_400x400": { "width": 250.0, "depth": 3600.0, "round": false }
            }
        },
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "L1", "elevation": 0.0 },
            "2": {
                "guid": "col-long",
                "category": "structuralcolumn",
                "type": "sc-type-1",
                "level": "lvl-1",
                "at": [0.0, 0.0],
                "angle": 0.0,
                "height": 3400.0,
                "base_offset": 0.0
            },
            "3": {
                "guid": "col-named",
                "category": "structuralcolumn",
                "type": "sc-type-2",
                "level": "lvl-1",
                "at": [5000.0, 0.0],
                "angle": 90.0,
                "height": 3400.0,
                "base_offset": -150.0
            }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();

    let warn_count = ir
        .get("diagnostics")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter(|d| d["level"] == "warn").count())
        .unwrap_or(0);
    assert_eq!(warn_count, 0, "known structural column types must not emit warnings");

    let els = ir["elements"].as_array().unwrap();
    let c1 = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "2").unwrap();
    let c2 = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "3").unwrap();
    assert_eq!(c1["width_mm"].as_f64(), Some(300.0));
    assert_eq!(c1["depth_mm"].as_f64(), Some(5000.0));
    assert_eq!(c2["width_mm"].as_f64(), Some(250.0));
    assert_eq!(c2["depth_mm"].as_f64(), Some(3600.0));

    // Geometry crate must honor explicit dims > 2500mm and ignore misleading type name
    assert_eq!(bimmux_geom::resolve_column_dims_mm(c1, 1.0, None), (300.0, 5000.0));
    assert_eq!(bimmux_geom::resolve_column_dims_mm(c2, 1.0, None), (250.0, 3600.0));

    // Reverse direction (bimcraft write -> bimcraft read) round-trips width_mm and depth_mm
    let (bimc_rt, _, _) = convert_ir_to_bimc_project(&ir, None, None).unwrap();
    let mut ir2 = convert_bimc_project(&bimc_rt, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir2).unwrap();
    let els2 = ir2["elements"].as_array().unwrap();
    let c1_rt = els2.iter().find(|e| e["type_name"] == "Pylon_Long").unwrap();
    let c2_rt = els2.iter().find(|e| e["type_name"] == "Pylon_400x400").unwrap();
    assert_eq!(c1_rt["width_mm"].as_f64(), Some(300.0));
    assert_eq!(c1_rt["depth_mm"].as_f64(), Some(5000.0));
    assert_eq!(c2_rt["width_mm"].as_f64(), Some(250.0));
    assert_eq!(c2_rt["depth_mm"].as_f64(), Some(3600.0));
}

#[test]
fn arc159_column_unknown_size_emits_warning_naming_element() {
    let project = json!({
        "uid": 15902,
        "library": {
            "100": { "kind": "type:structuralcolumn", "name": "MysteryPylon", "guid": "sc-missing" }
        },
        "types": {
            "structural_column": {}
        },
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "L1", "elevation": 0.0 },
            "42": {
                "guid": "col-unknown-guid",
                "category": "structuralcolumn",
                "type": "sc-missing",
                "level": "lvl-1",
                "at": [1000.0, 2000.0],
                "height": 3400.0
            }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();

    let col = ir["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["kind"] == "column")
        .unwrap();
    let sk = col["sync_key"].as_str().unwrap();
    assert!(col.get("width_mm").is_none());
    assert!(col.get("depth_mm").is_none());

    let diags = ir["diagnostics"].as_array().expect("expected diagnostics");
    let warn = diags
        .iter()
        .find(|d| d["level"] == "warn" && d["code"] == "BIMCRAFT_COLUMN_SIZE_UNKNOWN")
        .expect("expected BIMCRAFT_COLUMN_SIZE_UNKNOWN warning");
    let msg = warn["message"].as_str().unwrap();
    assert!(msg.contains(sk), "warning must name sync_key '{}', got: {}", sk, msg);
    assert!(msg.contains("42"), "warning must name bimcraft_id '42', got: {}", msg);
    assert!(
        msg.contains("MysteryPylon"),
        "warning must name type 'MysteryPylon', got: {}",
        msg
    );
}

#[test]
fn arc160_project_door_and_window_types_preserve_sizes_openings_and_builtin_single_door() {
    let project = json!({
        "uid": 16001,
        "library": {
            "1": { "kind": "type:wall", "name": "Wall_200", "guid": "wt-200" },
            "2": { "kind": "type:door", "name": "Door_700x2100", "guid": "dt-700" },
            "3": { "kind": "type:door", "name": "Door_1000x1400", "guid": "dt-1000" },
            "4": { "kind": "type:window", "name": "Win_1500x1200", "guid": "wnt-1500" },
            "5": { "kind": "family", "name": "Single Door", "guid": "fam-single" },
            "6": { "kind": "family-type", "name": "Single Door: 800 x 2100", "guid": "ft-single-800" }
        },
        "types": {
            "wall": {
                "Wall_200": { "thickness": 200.0 }
            },
            "door": {
                "Door_700x2100": { "width": 700.0, "height": 2100.0, "sill": 0.0, "operation": "swing" },
                "Door_1000x1400": { "width": 1000.0, "height": 1400.0, "sill": 0.0, "operation": "swing" }
            },
            "window": {
                "Win_1500x1200": { "width": 1500.0, "height": 1200.0, "sill": 800.0 }
            }
        },
        "families": {
            "Single Door": {
                "category": "door",
                "parameters": [
                    { "name": "Width", "kind": "length", "value": 900.0 },
                    { "name": "Height", "kind": "length", "value": 2100.0 }
                ],
                "types": {
                    "800 x 2100": { "Width": 800.0, "Height": 2100.0 },
                    "1000 x 2100": { "Width": 1000.0, "Height": 2100.0 }
                },
                "forms": [
                    {
                        "sketch": [
                            { "start": ["-Width / 2", -100.0], "end": ["Width / 2", -100.0] },
                            { "start": ["Width / 2", -100.0], "end": ["Width / 2", 100.0] },
                            { "start": ["Width / 2", 100.0], "end": ["-Width / 2", 100.0] },
                            { "start": ["-Width / 2", 100.0], "end": ["-Width / 2", -100.0] }
                        ],
                        "from": "0",
                        "to": "Height"
                    }
                ]
            }
        },
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "L1", "elevation": 0.0 },
            "2": {
                "guid": "wall-1",
                "category": "wall",
                "type": "wt-200",
                "level": "lvl-1",
                "start": [0.0, 0.0],
                "end": [12000.0, 0.0],
                "height": 3400.0,
                "base_offset": 0.0
            },
            "3": {
                "guid": "door-700",
                "category": "door",
                "type": "dt-700",
                "host": "wall-1",
                "offset": 1500.0,
                "sill": 0.0
            },
            "4": {
                "guid": "door-1000",
                "category": "door",
                "type": "dt-1000",
                "host": "wall-1",
                "offset": 4000.0,
                "sill": 0.0
            },
            "5": {
                "guid": "win-1500",
                "category": "window",
                "type": "wnt-1500",
                "host": "wall-1",
                "offset": 7000.0
            },
            "6": {
                "guid": "door-builtin",
                "category": "door",
                "family": "fam-single",
                "type": "ft-single-800",
                "host": "wall-1",
                "offset": 10000.0,
                "sill": 0.0
            }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();

    let els = ir["elements"].as_array().unwrap();
    let d700 = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "3").unwrap();
    let d1000 = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "4").unwrap();
    let w1500 = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "5").unwrap();
    let d_bi = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "6").unwrap();

    // Separate type names preserved; project types do NOT fall back to "Single Door"
    assert_eq!(d700["type_name"].as_str(), Some("Door_700x2100"));
    assert_eq!(d1000["type_name"].as_str(), Some("Door_1000x1400"));
    assert_eq!(w1500["type_name"].as_str(), Some("Win_1500x1200"));
    assert_eq!(w1500["sill_height"].as_f64(), Some(800.0));
    assert_ne!(d700["family_name"].as_str(), Some("Single Door"));
    assert_ne!(w1500["family_name"].as_str(), Some("Fixed Window"));

    // Built-in "Single Door" behaves as before
    assert_eq!(d_bi["family_name"].as_str(), Some("Single Door"));
    assert_eq!(d_bi["type_name"].as_str(), Some("800 x 2100"));

    // Evaluate 3D geometry & host wall cutouts via bimmux-geom
    let mut lvl_z = HashMap::new();
    lvl_z.insert("l1".to_string(), 0.0);
    let ctx = bimmux_geom::IrV03Context::from_doc(&ir, 1.0, &lvl_z);

    let bbox_of = |el: &Value| -> [f64; 6] {
        let parts = bimmux_geom::build_family_instance_v03_parts(el, &ctx, 1.0, 0.0, [1.0; 4]);
        assert!(!parts.is_empty(), "expected geometry for {}", el["sync_key"]);
        let (mut mn, mut mx) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
        for (m, _, _) in &parts {
            for v in &m.0 {
                for k in 0..3 {
                    mn[k] = mn[k].min(v[k]);
                    mx[k] = mx[k].max(v[k]);
                }
            }
        }
        [mn[0], mn[1], mn[2], mx[0], mx[1], mx[2]]
    };

    let bb_d700 = bbox_of(d700);
    assert!((bb_d700[3] - bb_d700[0] - 700.0).abs() < 1e-3);
    assert!((bb_d700[4] - bb_d700[1] - 50.0).abs() < 1e-3);
    assert!((bb_d700[5] - bb_d700[2] - 2100.0).abs() < 1e-3);

    let bb_d1000 = bbox_of(d1000);
    assert!((bb_d1000[3] - bb_d1000[0] - 1000.0).abs() < 1e-3);
    assert!((bb_d1000[4] - bb_d1000[1] - 50.0).abs() < 1e-3);
    assert!((bb_d1000[5] - bb_d1000[2] - 1400.0).abs() < 1e-3);

    let bb_w1500 = bbox_of(w1500);
    assert!((bb_w1500[3] - bb_w1500[0] - 1500.0).abs() < 1e-3);
    assert!((bb_w1500[4] - bb_w1500[1] - 50.0).abs() < 1e-3);
    assert!((bb_w1500[2] - 800.0).abs() < 1e-3);
    assert!((bb_w1500[5] - 2000.0).abs() < 1e-3);

    let bb_bi = bbox_of(d_bi);
    assert!((bb_bi[3] - bb_bi[0] - 800.0).abs() < 1e-3);
    assert!((bb_bi[4] - bb_bi[1] - 200.0).abs() < 1e-3);
    assert!((bb_bi[5] - bb_bi[2] - 2100.0).abs() < 1e-3);

    // Host wall openings must equal exact sizes of all 4 inserts
    let wall_el = els.iter().find(|e| e["kind"] == "wall").unwrap();
    let wall_sk = wall_el["sync_key"].as_str().unwrap().to_lowercase();
    let hw = ctx.host_walls.get(&wall_sk).unwrap();
    let ops = ctx.wall_openings.get(&wall_sk).unwrap();
    assert_eq!(ops.len(), 4);
    let wall_meshes = bimmux_geom::build_wall_with_openings_meshes(hw, ops);
    let wall_vol: f64 = wall_meshes.iter().map(bimmux_geom::mesh_signed_volume).sum();
    let expected_vol = (12000.0 * 3400.0
        - 700.0 * 2100.0
        - 1000.0 * 1400.0
        - 1500.0 * 1200.0
        - 800.0 * 2100.0)
        * 200.0;
    assert!(
        (wall_vol - expected_vol).abs() / expected_vol < 1e-4,
        "wall volume {} != expected {}",
        wall_vol,
        expected_vol
    );
}

#[test]
fn arc184_ramp_percent_slope_rotation_top_level_types_and_flipped() {
    let project = json!({
        "uid": 18401,
        "library": {
            "1": { "kind": "type:ramp", "name": "Ramp - 200mm", "guid": "rt-slab" },
            "2": { "kind": "type:ramp", "name": "Ramp - Solid", "guid": "rt-solid" },
            "3": { "kind": "type:ramp", "name": "Slab_260", "guid": "rt-layers" }
        },
        "types": {
            "ramp": {
                "Ramp - 200mm": { "thickness": 200.0 },
                "Ramp - Solid": { "thickness": 200.0, "solid": true },
                "Slab_260": { "layers": [{ "thickness": 200.0 }, { "thickness": 60.0 }] }
            }
        },
        "elements": {
            "1": { "guid": "l1", "category": "level", "name": "L1", "elevation": 0.0 },
            "2": { "guid": "l2", "category": "level", "name": "L2", "elevation": 1200.0 },
            // 8.33% slope, 300 mm rise -> length = 300 / 0.0833 = 3601.44 mm (NOT 500 mm)
            "3": {
                "guid": "r-simple", "category": "ramp", "type": "rt-slab", "level": "l1",
                "height": 300.0, "start": [0.0, 0.0], "angle": 0.0, "width": 1200.0, "slope": 8.33
            },
            // Rotated by 30 deg, 8% slope, 400 mm rise -> length 5000 mm
            "4": {
                "guid": "r-rot", "category": "ramp", "type": "rt-layers", "level": "l1",
                "height": 400.0, "start": [0.0, 2000.0], "angle": 30.0, "width": 1200.0, "slope": 8.0
            },
            // top_level overrides height (L2=1200 vs height=3000), 10% -> length 12000 mm
            "5": {
                "guid": "r-top", "category": "ramp", "type": "rt-solid", "level": "l1",
                "top_level": "l2", "height": 3000.0, "start": [0.0, 6000.0], "angle": 0.0, "width": 1200.0, "slope": 10.0
            },
            // Flipped: climbs from x=5000 (z=0) back to x=0 (z=400)
            "6": {
                "guid": "r-flip", "category": "ramp", "type": "rt-slab", "level": "l1",
                "height": 400.0, "start": [0.0, 10000.0], "angle": 0.0, "width": 1200.0, "slope": 8.0, "flipped": true
            },
            // Untyped ramp in project with types.ramp -> solid to base level
            "7": {
                "guid": "r-untyped", "category": "ramp", "level": "l1",
                "height": 500.0, "start": [0.0, 14000.0], "angle": 0.0, "width": 1200.0, "slope": 10.0
            }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();
    let els = ir["elements"].as_array().unwrap();
    let by_id = |id: &str| els.iter().find(|e| e["extensions"]["bimcraft_id"] == id).unwrap();

    let r_simple = by_id("3");
    assert!((r_simple["slope"].as_f64().unwrap() - 0.0833).abs() < 1e-6);
    assert!((r_simple["length"].as_f64().unwrap() - 300.0 / 0.0833).abs() < 1e-3);
    assert!((r_simple["thickness"].as_f64().unwrap() - 200.0).abs() < 1e-6);
    assert!(r_simple.get("solid").is_none());

    let r_rot = by_id("4");
    assert!((r_rot["thickness"].as_f64().unwrap() - 260.0).abs() < 1e-6);
    assert!((r_rot["end"][0].as_f64().unwrap() - 5000.0 * 30.0_f64.to_radians().cos()).abs() < 1e-3);
    assert!((r_rot["end"][1].as_f64().unwrap() - (2000.0 + 5000.0 * 30.0_f64.to_radians().sin())).abs() < 1e-3);

    let r_top = by_id("5");
    assert!((r_top["height"].as_f64().unwrap() - 1200.0).abs() < 1e-6);
    assert!((r_top["length"].as_f64().unwrap() - 12000.0).abs() < 1e-3);
    assert_eq!(r_top["solid"].as_bool(), Some(true));

    let r_flip = by_id("6");
    assert!((r_flip["start"][0].as_f64().unwrap() - 5000.0).abs() < 1e-3);
    assert!((r_flip["start"][2].as_f64().unwrap() - 0.0).abs() < 1e-6);
    assert!((r_flip["end"][0].as_f64().unwrap() - 0.0).abs() < 1e-3);
    assert!((r_flip["end"][2].as_f64().unwrap() - 400.0).abs() < 1e-6);

    let r_untyped = by_id("7");
    assert_eq!(r_untyped["solid"].as_bool(), Some(true));
}

#[test]
fn arc184_ramp_landings_path_line_hosted_railings_and_roundtrip() {
    let project = json!({
        "uid": 18402,
        "library": {
            "1": { "kind": "type:ramp", "name": "Ramp - 200mm", "guid": "rt-slab" },
            "2": { "kind": "type:ramp", "name": "Ramp - Solid", "guid": "rt-solid" }
        },
        "types": {
            "ramp": {
                "Ramp - 200mm": { "thickness": 200.0 },
                "Ramp - Solid": { "thickness": 200.0, "solid": true }
            }
        },
        "elements": {
            "1": { "guid": "l1", "category": "level", "name": "L1", "elevation": 0.0 },
            "2": { "guid": "l2", "category": "level", "name": "L2", "elevation": 3600.0 },
            // Turning landing (90 deg)
            "3": {
                "guid": "r-turn", "category": "ramp", "type": "rt-slab", "level": "l1",
                "height": 800.0, "start": [0.0, 0.0], "angle": 0.0, "width": 1200.0, "slope": 8.0,
                "landings": [{ "at": 400.0, "turn": 90.0 }]
            },
            // Path ramp with corner landing, per-segment slope, and left location line
            "4": {
                "guid": "r-path", "category": "ramp", "type": "rt-slab", "level": "l2",
                "start": [0.0, 8000.0], "width": 1500.0, "slope": 5.0, "line": "left",
                "path": [
                    { "to": [6000.0, 8000.0] },
                    { "to": [7500.0, 8000.0], "landing": true },
                    { "to": [13500.0, 9000.0], "slope": 8.0 }
                ]
            },
            // Hosted railings on r-turn (must follow both flights + turning landing)
            "5": { "guid": "rl-left", "category": "railing", "level": "l1", "host": "r-turn", "side": "left", "height": 1000.0 },
            "6": { "guid": "rl-right", "category": "railing", "level": "l1", "host": "r-turn", "side": "right", "height": 1000.0 }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();
    let els = ir["elements"].as_array().unwrap();
    let by_id = |id: &str| els.iter().find(|e| e["extensions"]["bimcraft_id"] == id).unwrap();

    let r_turn = by_id("3");
    let turn_runs = r_turn["runs"].as_array().unwrap();
    assert_eq!(turn_runs.len(), 2);
    assert!((turn_runs[0]["end"][0].as_f64().unwrap() - 5000.0).abs() < 1e-3);
    assert!((turn_runs[1]["start"][0].as_f64().unwrap() - 5600.0).abs() < 1e-3);
    assert!((turn_runs[1]["start"][1].as_f64().unwrap() - 600.0).abs() < 1e-3);
    assert!((turn_runs[1]["end"][1].as_f64().unwrap() - 5600.0).abs() < 1e-3);
    assert_eq!(r_turn["landings"].as_array().unwrap().len(), 1);

    // Path with line="left" shifts centreline 750 mm to the right (-Y)
    let r_path = by_id("4");
    let path_runs = r_path["runs"].as_array().unwrap();
    assert_eq!(path_runs.len(), 2);
    assert!((path_runs[0]["start"][1].as_f64().unwrap() - 7250.0).abs() < 1e-3);
    assert!((path_runs[0]["end"][2].as_f64().unwrap() - 3900.0).abs() < 1e-3);
    assert!((path_runs[1]["slope"].as_f64().unwrap() - 0.08).abs() < 1e-4);

    // Hosted railings follow r-turn from Z=0 across Z=400 landing up to Z=800
    let rl_l = by_id("5");
    let l_segs = rl_l["path"].as_array().unwrap();
    assert!(l_segs.len() >= 3);
    assert!((l_segs.first().unwrap()["start"][2].as_f64().unwrap() - 0.0).abs() < 1e-3);
    assert!((l_segs.last().unwrap()["end"][2].as_f64().unwrap() - 800.0).abs() < 1e-3);
    assert!((l_segs.last().unwrap()["end"][1].as_f64().unwrap() - 5600.0).abs() < 1e-3);

    // Round-trip write (fresh, no base) -> read preserves percent slope, landings, and path
    let (bimc2, _, _) = convert_ir_to_bimc_project(&ir, None, Some("Roundtrip")).unwrap();
    let b2_els = bimc2["elements"].as_object().unwrap();
    let b2_turn = b2_els
        .values()
        .find(|v| v["params"]["bimmux_sync_key"] == r_turn["sync_key"])
        .unwrap();
    assert!((b2_turn["slope"].as_f64().unwrap() - 8.0).abs() < 1e-4);
    assert_eq!(b2_turn["landings"].as_array().unwrap().len(), 1);
    assert!((b2_turn["landings"][0]["turn"].as_f64().unwrap() - 90.0).abs() < 1e-3);

    let b2_path = b2_els
        .values()
        .find(|v| v["params"]["bimmux_sync_key"] == r_path["sync_key"])
        .unwrap();
    assert!((b2_path["slope"].as_f64().unwrap() - 5.0).abs() < 1e-4);
    assert_eq!(b2_path["path"].as_array().unwrap().len(), 3);

    let mut ir2 = convert_bimc_project(&bimc2, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir2).unwrap();
    let els2 = ir2["elements"].as_array().unwrap();
    let r_turn2 = els2.iter().find(|e| e["sync_key"] == r_turn["sync_key"]).unwrap();
    let r_path2 = els2.iter().find(|e| e["sync_key"] == r_path["sync_key"]).unwrap();
    assert!((r_turn2["runs"][1]["end"][1].as_f64().unwrap() - 5600.0).abs() < 1.0);
    assert!((r_path2["height"].as_f64().unwrap() - r_path["height"].as_f64().unwrap()).abs() < 1.0);
    assert!((r_path2["runs"][1]["end"][0].as_f64().unwrap() - path_runs[1]["end"][0].as_f64().unwrap()).abs() < 1.0);
}

#[test]
fn arc184_ramp_arc_sketch_and_diagnostics_name_the_ramp() {
    let project = json!({
        "uid": 18403,
        "library": {
            "1": { "kind": "type:ramp", "name": "Ramp - 200mm", "guid": "rt-slab" }
        },
        "types": {
            "ramp": { "Ramp - 200mm": { "thickness": 200.0 } }
        },
        "elements": {
            "1": { "guid": "l1", "category": "level", "name": "L1", "elevation": 0.0 },
            // Clean 90 deg arc ramp -> native IR arc curve
            "2": {
                "guid": "r-arc", "category": "ramp", "name": "CurvedEntry", "type": "rt-slab", "level": "l1",
                "start": [0.0, 0.0], "width": 1200.0, "slope": 5.0,
                "path": [{ "to": [3000.0, 3000.0], "arc": 90.0 }]
            },
            // Curved landing -> emits diagnostic naming the ramp
            "3": {
                "guid": "r-arcland", "category": "ramp", "name": "CurvedLanding", "type": "rt-slab", "level": "l1",
                "start": [0.0, 6000.0], "width": 1200.0, "slope": 5.0,
                "path": [
                    { "to": [4000.0, 6000.0] },
                    { "to": [6000.0, 8000.0], "arc": 90.0, "landing": true },
                    { "to": [6000.0, 12000.0] }
                ]
            },
            // Valid sketched ramp -> emits approximation warning naming the ramp
            "4": {
                "guid": "r-sketch", "category": "ramp", "name": "SketchedEntry", "type": "rt-slab", "level": "l1",
                "height": 300.0, "width": 1000.0,
                "sketch": [
                    { "start": [0.0, 16000.0], "end": [4000.0, 16000.0] },
                    { "start": [0.0, 17000.0], "end": [4000.0, 17000.0] },
                    { "style": "ramp run", "start": [0.0, 16000.0], "end": [0.0, 17000.0] },
                    { "style": "ramp run", "start": [4000.0, 16000.0], "end": [4000.0, 17000.0] }
                ]
            },
            // Broken sketch -> emits warning naming the ramp and does NOT emit a silent stub
            "5": {
                "guid": "r-bad-sketch", "category": "ramp", "name": "BrokenSketch", "type": "rt-slab", "level": "l1",
                "height": 300.0, "width": 1000.0,
                "sketch": [{ "start": [0.0, 20000.0], "end": [2000.0, 20000.0] }]
            }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();
    let els = ir["elements"].as_array().unwrap();
    let diags = ir["diagnostics"].as_array().unwrap();

    let r_arc = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "2").unwrap();
    assert_eq!(r_arc["curve"]["type"], "arc");
    assert!(r_arc["height"].as_f64().unwrap() > 230.0);

    // Broken sketch must NOT produce a silently wrong ramp element
    assert!(els.iter().all(|e| e["extensions"]["bimcraft_id"] != "5"));

    // Diagnostics must explicitly name each affected ramp
    assert!(diags.iter().any(|d| {
        d["code"] == "BIMCRAFT_RAMP_ARC_LANDING_TESSELLATED"
            && d["message"].as_str().unwrap_or("").contains("CurvedLanding")
    }));
    assert!(diags.iter().any(|d| {
        d["code"] == "BIMCRAFT_RAMP_SKETCH_APPROXIMATED"
            && d["message"].as_str().unwrap_or("").contains("SketchedEntry")
    }));
    assert!(diags.iter().any(|d| {
        d["code"] == "BIMCRAFT_RAMP_SKETCH_UNSUPPORTED"
            && d["message"].as_str().unwrap_or("").contains("BrokenSketch")
    }));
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
fn arc183_doors_project_types_two_types_same_width_and_curtain_cell_base_preservation() {
    let project = json!({
        "format": 22,
        "name": "DoorAndCurtain",
        "uid": 18303,
        "next_id": 100020,
        "units": "mm",
        "materials": {
            "Concrete": { "color": [150, 150, 150] },
            "Metal": { "color": [170, 119, 68] },
            "Glass": { "color": [180, 210, 230], "transparency": 70 }
        },
        "types": {
            "wall": {
                "Wall_200": { "thickness": 200.0 },
                "CW_3x1": {
                    "thickness": 150.0,
                    "curtain": {
                        "columns": { "segments": [1000.0, 1000.0, 1000.0], "fit": "flexible", "justify": "start" },
                        "rows": { "segments": [2400.0], "fit": "flexible", "justify": "start" },
                        "panels": [["Glazed", "Glazed", "Glazed"]],
                        "vertical": [[{"type": "50 x 150"}, {"type": "50 x 150"}, {"type": "50 x 150"}]],
                        "horizontal": [[{"type": "50 x 150"}, {"type": "50 x 150"}, {"type": "50 x 150"}]],
                        "borders": {
                            "left": {"type": "50 x 150"},
                            "right": {"type": "50 x 150"},
                            "bottom": {"type": "50 x 150"},
                            "top": {"type": "50 x 150"}
                        },
                        "continuous": "vertical",
                        "min_panel": 50.0
                    }
                }
            },
            "floor": {},
            "door": {
                "Door_900_Std": { "width": 900.0, "height": 2100.0, "sill": 0.0, "operation": "swing" },
                "Door_900_Tall": { "width": 900.0, "height": 2400.0, "sill": 0.0, "operation": "swing" }
            },
            "window": {},
            "curtain_panel": {
                "Glazed": { "thickness": 24.0, "offset": 0.0, "material": "Glass" }
            },
            "mullion": {
                "50 x 150": {
                    "profile": { "kind": "rectangular", "width": 50.0, "depth": 150.0 },
                    "offset_x": 0.0,
                    "offset_y": 50.0,
                    "material": "Metal"
                }
            }
        },
        "families": {
            "CW door": {
                "category": "door",
                "parameters": [
                    { "name": "Width", "kind": "length", "value": 1000.0 },
                    { "name": "Height", "kind": "length", "value": 2400.0 }
                ],
                "types": { "T": { "Width": 1000.0, "Height": 2400.0 } },
                "forms": [
                    {
                        "plane": "xy",
                        "sketch": [
                            { "start": [-440.0, 0.0], "end": [440.0, 0.0] },
                            { "start": [440.0, 0.0], "end": [440.0, 24.0] },
                            { "start": [440.0, 24.0], "end": [-440.0, 24.0] },
                            { "start": [-440.0, 24.0], "end": [-440.0, 0.0] }
                        ],
                        "from": 60.0,
                        "to": 2340.0,
                        "material": "Metal"
                    }
                ]
            },
            "UnusedCustomChair": {
                "category": "generic",
                "types": { "Default": {} }
            }
        },
        "library": {},
        "elements": {
            "100000": { "guid": "lvl-1", "category": "level", "name": "L1", "elevation": 0.0 },
            "100001": {
                "guid": "w-solid",
                "category": "wall",
                "type": "Wall_200",
                "level": "lvl-1",
                "start": [0.0, 0.0],
                "end": [8000.0, 0.0],
                "height": 3200.0,
                "base_offset": 0.0
            },
            "100002": {
                "guid": "d-std",
                "category": "door",
                "type": "Door_900_Std",
                "host": "w-solid",
                "offset": 2000.0,
                "sill": 0.0,
                "mark": "D1"
            },
            "100003": {
                "guid": "d-tall",
                "category": "door",
                "type": "Door_900_Tall",
                "host": "w-solid",
                "offset": 5000.0,
                "sill": 0.0,
                "mark": "D2"
            },
            "100004": {
                "guid": "w-cw",
                "category": "wall",
                "type": "CW_3x1",
                "level": "lvl-1",
                "start": [0.0, 4000.0],
                "end": [3000.0, 4000.0],
                "height": 2400.0,
                "location": "exterior-finish",
                "curtain": { "openings": [[2, 0]] }
            },
            "100005": {
                "guid": "d-cw",
                "category": "door",
                "family": "CW door",
                "type": "T",
                "host": "w-cw",
                "offset": 2487.5,
                "sill": 50.0,
                "mark": "D3",
                "cell": { "column": 2, "row": 0 }
            }
        }
    });

    let ir1 = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();

    // 1. With --base: preserves UnusedCustomChair, does not create Project Door or CW door (curtain),
    // keeps curtain wall at start=[0, 4000] (not double-shifted).
    let base_res =
        convert_ir_to_bimc_project_with_diagnostics(&ir1, Some(project.clone()), None).unwrap();
    let bp = &base_res.project;
    assert!(bp["families"].get("UnusedCustomChair").is_some());
    assert!(bp["families"].get("Project Door").is_none());
    assert!(bp["families"].get("CW door (curtain)").is_none());
    assert_eq!(bp["elements"]["100004"]["start"], json!([0.0, 4000.0]));
    assert_eq!(bp["elements"]["100004"]["location"], "exterior-finish");
    assert!(bp["elements"]["100002"].get("family").is_none());
    assert!(bp["elements"]["100003"].get("family").is_none());

    // 2. Without --base: both same-width door types live in types.door with distinct heights,
    // curtain door family has Width/Height length params, curtain wall uses exterior-finish with exact start,
    // and re-reading is idempotent on sync_key and type_name.
    let fresh_res = convert_ir_to_bimc_project_with_diagnostics(&ir1, None, None).unwrap();
    let fp = &fresh_res.project;
    assert_eq!(fp["types"]["door"]["Door_900_Std"]["width"], 900.0);
    assert_eq!(fp["types"]["door"]["Door_900_Std"]["height"], 2100.0);
    assert_eq!(fp["types"]["door"]["Door_900_Tall"]["width"], 900.0);
    assert_eq!(fp["types"]["door"]["Door_900_Tall"]["height"], 2400.0);
    assert!(fp["families"].get("Project Door").is_none());

    let cw_fam = &fp["families"]["CW door"];
    assert_eq!(cw_fam["category"], "door");
    let fparams = cw_fam["parameters"].as_array().unwrap();
    assert!(fparams.iter().any(|p| p["name"] == "Width" && p["kind"] == "length"));
    assert!(fparams.iter().any(|p| p["name"] == "Height" && p["kind"] == "length"));
    assert!(!cw_fam["forms"].as_array().unwrap().is_empty());

    let cw_el = fp["elements"]
        .as_object()
        .unwrap()
        .values()
        .find(|e| e["guid"] == "w-cw")
        .unwrap();
    assert_eq!(cw_el["location"], "exterior-finish");
    assert!((cw_el["start"][1].as_f64().unwrap() - 4000.0).abs() < 1e-6);
    assert_eq!(cw_el["curtain"]["openings"], json!([[2, 0]]));

    let ir2 = convert_bimc_project(fp, None, None, "internal", None, false).unwrap();
    let by_sk1: HashMap<&str, &Value> = ir1["elements"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["sync_key"].as_str().unwrap(), e))
        .collect();
    let by_sk2: HashMap<&str, &Value> = ir2["elements"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["sync_key"].as_str().unwrap(), e))
        .collect();
    assert_eq!(by_sk1.len(), by_sk2.len());
    for (sk, e1) in &by_sk1 {
        let e2 = by_sk2[sk];
        assert_eq!(e1.get("type_name"), e2.get("type_name"), "type_name drift on {}", sk);
        assert_eq!(e1.get("parameters"), e2.get("parameters"), "params drift on {}", sk);
    }
}

#[test]
fn arc183_stair_write_emits_valid_bimcraft_fields_with_top_level_and_offsets() {
    let project = json!({
        "format": 22,
        "name": "StairTopLevel",
        "uid": 18304,
        "next_id": 100010,
        "units": "mm",
        "types": {
            "wall": {},
            "floor": {},
            "door": {},
            "window": {},
            "stair": { "Flight": { "waist": 180.0 } }
        },
        "library": {
            "999999": { "kind": "type:stair", "name": "Flight", "guid": "st-flight" }
        },
        "elements": {
            "100000": { "guid": "lvl-1", "category": "level", "name": "L1", "elevation": 0.0 },
            "100001": { "guid": "lvl-2", "category": "level", "name": "L2", "elevation": 3600.0 },
            "100002": {
                "guid": "st-1",
                "category": "stair",
                "type": "st-flight",
                "level": "lvl-1",
                "top_level": "lvl-2",
                "base_offset": 200.0,
                "top_offset": 100.0,
                "start": [100.0, 200.0],
                "angle": 90.0,
                "width": 1200.0,
                "riser": 175.0,
                "tread": 280.0
            }
        }
    });

    let ir1 = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    let fresh = convert_ir_to_bimc_project_with_diagnostics(&ir1, None, None).unwrap();
    let st_el = fresh.project["elements"]
        .as_object()
        .unwrap()
        .values()
        .find(|e| e["category"] == "stair")
        .unwrap();

    assert_eq!(st_el["riser"].as_f64(), Some(175.0));
    assert_eq!(st_el["tread"].as_f64(), Some(280.0));
    assert_eq!(st_el["width"].as_f64(), Some(1200.0));
    assert_eq!(st_el["angle"].as_f64(), Some(90.0));
    assert_eq!(st_el["start"], json!([100.0, 200.0]));
    assert_eq!(st_el["base_offset"].as_f64(), Some(200.0));
    assert_eq!(st_el["top_offset"].as_f64(), Some(100.0));
    assert_eq!(st_el["top_level"].as_str(), Some("lvl-2"));
    assert_eq!(fresh.project["types"]["stair"]["Flight"]["waist"], 180.0);
    for forbidden in ["name", "riser_count", "tread_depth", "waist_thickness", "runs", "length", "end"] {
        assert!(st_el.get(forbidden).is_none(), "Stair must not carry unknown field '{}'", forbidden);
    }

    let ir2 = convert_bimc_project(&fresh.project, None, None, "internal", None, false).unwrap();
    let s1 = ir1["elements"].as_array().unwrap().iter().find(|e| e["kind"] == "stair").unwrap();
    let s2 = ir2["elements"].as_array().unwrap().iter().find(|e| e["kind"] == "stair").unwrap();
    assert_eq!(s1["sync_key"], s2["sync_key"]);
    assert_eq!(s1["type_name"], s2["type_name"]);
    assert_eq!(s1["riser_count"], s2["riser_count"]);
    assert!((s1["height"].as_f64().unwrap() - s2["height"].as_f64().unwrap()).abs() < 1e-6);
    assert_eq!(s1["top_level"], s2["top_level"]);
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
fn arc185_railing_types_emit_system_types_and_match_heights_insets_and_nosing_z() {
    let project = json!({
        "uid": 18501,
        "library": {
            "1": { "kind": "type:railing", "name": "Simple - 1000mm", "guid": "rt-simple" },
            "2": { "kind": "type:railing", "name": "GlassPanel - 1050mm", "guid": "rt-glass" },
            "3": { "kind": "material", "name": "SteelGrey", "guid": "mat-steel" },
            "4": { "kind": "material", "name": "ClearGlass", "guid": "mat-glass" }
        },
        "materials": {
            "SteelGrey": { "color": [180, 182, 184] },
            "ClearGlass": { "color": [166, 200, 228], "transparency": 70 }
        },
        "types": {
            "railing": {
                "Simple - 1000mm": { "height": 1000.0, "spacing": 120.0 },
                "GlassPanel - 1050mm": {
                    "height": 1050.0,
                    "rails": [{
                        "name": "Top Rail", "shape": "rectangle", "width": 50.0, "depth": 50.0,
                        "height": 1050.0, "extend_start": 100.0, "extend_end": 100.0, "material": "mat-steel"
                    }],
                    "posts": [{
                        "name": "Post", "kind": "post", "shape": "rectangle", "width": 60.0, "depth": 60.0,
                        "spacing": 1200.0, "steps": 3, "top": "Top Rail", "material": "mat-steel"
                    }],
                    "panel": {
                        "thickness": 12.0, "bottom": 100.0, "top": "Top Rail",
                        "top_gap": 20.0, "side_gap": 20.0, "material": "mat-glass"
                    }
                }
            }
        },
        "elements": {
            "1": { "guid": "l1", "category": "level", "name": "L1", "elevation": 0.0 },
            "2": {
                "guid": "st-1", "category": "stair", "level": "l1",
                "start": [0.0, 0.0], "angle": 0.0, "height": 1500.0,
                "riser": 150.0, "tread": 300.0, "width": 1200.0
            },
            "3": {
                "guid": "rl-left", "category": "railing", "type": "rt-simple",
                "level": "l1", "host": "st-1", "side": "left"
            },
            "4": {
                "guid": "rl-path", "category": "railing", "type": "rt-glass",
                "level": "l1", "path": [[0.0, 4000.0], [3600.0, 4000.0]], "base_offset": 200.0
            }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();

    let stypes = ir["system_types"].as_array().unwrap();
    let simple_t = stypes
        .iter()
        .find(|t| t["kind"] == "railing" && t["name"] == "Simple - 1000mm")
        .expect("legacy railing system type");
    assert!((simple_t["height_mm"].as_f64().unwrap() - 1000.0).abs() < 1e-6);
    assert_eq!(simple_t["railing"]["rails"][0]["width_mm"], 50.0);
    assert_eq!(simple_t["railing"]["posts"][0]["kind"], "baluster");
    assert_eq!(simple_t["railing"]["posts"][0]["spacing_mm"], 120.0);

    let glass_t = stypes
        .iter()
        .find(|t| t["kind"] == "railing" && t["name"] == "GlassPanel - 1050mm")
        .expect("glass panel railing system type");
    assert_eq!(glass_t["railing"]["rails"][0]["material"], "SteelGrey");
    assert_eq!(glass_t["railing"]["rails"][0]["extend_start_mm"], 100.0);
    assert_eq!(glass_t["railing"]["panel"]["thickness_mm"], 12.0);
    assert_eq!(glass_t["railing"]["panel"]["material"], "ClearGlass");

    let els = ir["elements"].as_array().unwrap();
    let rl_left = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "3").unwrap();
    assert_eq!(rl_left["type_name"], "Simple - 1000mm");
    assert!((rl_left["height"].as_f64().unwrap() - 1000.0).abs() < 1e-6);
    assert!((rl_left["edge_inset_mm"].as_f64().unwrap() - 50.0).abs() < 1e-6);
    assert_eq!(rl_left["side"], "left");
    let p0 = rl_left["path"][0]["start"].as_array().unwrap();
    let p1 = rl_left["path"][0]["end"].as_array().unwrap();
    // 1200/2 - 50 = 550 mm sideways, starts at first riser nosing Z = 150 mm
    assert!((p0[1].as_f64().unwrap() - 550.0).abs() < 1e-6);
    assert!((p0[2].as_f64().unwrap() - 150.0).abs() < 1e-6);
    assert!((p1[0].as_f64().unwrap() - 2700.0).abs() < 1e-6);
    assert!((p1[2].as_f64().unwrap() - 1500.0).abs() < 1e-6);

    let rl_path = els.iter().find(|e| e["extensions"]["bimcraft_id"] == "4").unwrap();
    assert_eq!(rl_path["type_name"], "GlassPanel - 1050mm");
    assert!((rl_path["height"].as_f64().unwrap() - 1050.0).abs() < 1e-6);
    assert!((rl_path["base_offset"].as_f64().unwrap() - 200.0).abs() < 1e-6);
}

#[test]
fn arc185_stair_landing_and_flipped_arc_ramp_railings() {
    let project = json!({
        "uid": 18502,
        "library": {
            "1": { "kind": "type:railing", "name": "Guard - 1000mm", "guid": "rt-guard" }
        },
        "types": {
            "railing": {
                "Guard - 1000mm": { "height": 1000.0, "spacing": 120.0 }
            }
        },
        "elements": {
            "1": { "guid": "l1", "category": "level", "name": "L1", "elevation": 0.0 },
            "2": {
                "guid": "st-land", "category": "stair", "level": "l1",
                "start": [0.0, 0.0], "angle": 0.0, "height": 1500.0,
                "riser": 150.0, "tread": 300.0, "width": 1200.0,
                "landings": [{ "at": 5.0, "turn": 90.0 }]
            },
            "3": {
                "guid": "rl-st", "category": "railing", "type": "rt-guard",
                "level": "l1", "host": "st-land", "side": "right"
            },
            "4": {
                "guid": "rmp-flip", "category": "ramp", "level": "l1",
                "start": [0.0, 5000.0], "angle": 0.0, "height": 400.0,
                "width": 1500.0, "slope": 8.0, "flipped": true
            },
            "5": {
                "guid": "rl-flip", "category": "railing", "type": "rt-guard",
                "level": "l1", "host": "rmp-flip", "side": "left"
            },
            "6": {
                "guid": "rmp-arc", "category": "ramp", "level": "l1",
                "start": [0.0, 10000.0], "width": 1500.0, "slope": 8.0,
                "path": [{ "to": [3000.0, 13000.0], "arc": 90.0 }]
            },
            "7": {
                "guid": "rl-arc", "category": "railing", "type": "rt-guard",
                "level": "l1", "host": "rmp-arc", "side": "left"
            }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();
    let els = ir["elements"].as_array().unwrap();
    let by_id = |id: &str| els.iter().find(|e| e["extensions"]["bimcraft_id"] == id).unwrap();

    let st = by_id("2");
    assert_eq!(st["runs"].as_array().unwrap().len(), 2);
    assert_eq!(st["landings"].as_array().unwrap().len(), 1);

    let rl_st = by_id("3");
    let st_segs = rl_st["path"].as_array().unwrap();
    assert!(st_segs.len() >= 3, "landing stair railing must span flight 1, landing, and flight 2");
    assert!((st_segs.first().unwrap()["start"][2].as_f64().unwrap() - 150.0).abs() < 1e-3);
    assert!((st_segs.last().unwrap()["end"][2].as_f64().unwrap() - 1500.0).abs() < 1e-3);

    // Flipped ramp climbs from X=5000 (Z=0) back toward X=0 (Z=400); left side going up is Y = 5000 - 700 = 4300
    let rl_flip = by_id("5");
    let flip_segs = rl_flip["path"].as_array().unwrap();
    assert!((flip_segs[0]["start"][0].as_f64().unwrap() - 5000.0).abs() < 1.0);
    assert!((flip_segs[0]["start"][1].as_f64().unwrap() - 4300.0).abs() < 1.0);
    assert!((flip_segs[0]["start"][2].as_f64().unwrap() - 0.0).abs() < 1e-3);
    assert!((flip_segs.last().unwrap()["end"][2].as_f64().unwrap() - 400.0).abs() < 1e-3);

    // Arc ramp railing has multiple curved polyline segments climbing along the arc
    let rl_arc = by_id("7");
    let arc_segs = rl_arc["path"].as_array().unwrap();
    assert!(arc_segs.len() >= 10);
    assert!(arc_segs.last().unwrap()["end"][2].as_f64().unwrap() > 350.0);
}

#[test]
fn arc185_railing_write_roundtrip_preserves_type_and_host_without_flat_path() {
    let project = json!({
        "uid": 18503,
        "library": {
            "1": { "kind": "type:railing", "name": "CustomGlass - 1000", "guid": "rt-cg" },
            "2": { "kind": "material", "name": "GlassMat", "guid": "mat-g" }
        },
        "materials": {
            "GlassMat": { "color": [160, 200, 230], "transparency": 70 }
        },
        "types": {
            "railing": {
                "CustomGlass - 1000": {
                    "height": 1000.0,
                    "transition": "gooseneck",
                    "extension": 60.0,
                    "rails": [{
                        "name": "Top Rail", "shape": "circle", "width": 50.0, "height": 1000.0,
                        "offset": 20.0, "extend_start": 80.0, "extend_end": 80.0
                    }],
                    "posts": [{
                        "name": "Post", "kind": "post", "shape": "rectangle", "width": 60.0, "depth": 60.0,
                        "spacing": 1200.0, "steps": 3, "skip_ends": true, "top": "Top Rail"
                    }],
                    "panel": {
                        "thickness": 12.0, "bottom": 100.0, "top": "Top Rail",
                        "top_gap": 20.0, "side_gap": 25.0, "material": "mat-g"
                    }
                }
            }
        },
        "elements": {
            "1": { "guid": "l1", "category": "level", "name": "L1", "elevation": 0.0 },
            "2": {
                "guid": "st-1", "category": "stair", "level": "l1",
                "start": [0.0, 0.0], "angle": 0.0, "height": 1500.0,
                "riser": 150.0, "tread": 300.0, "width": 1200.0
            },
            "3": {
                "guid": "rl-host", "category": "railing", "type": "rt-cg",
                "level": "l1", "host": "st-1", "side": "left", "flip": true
            },
            "4": {
                "guid": "rl-free", "category": "railing", "type": "rt-cg",
                "level": "l1", "path": [[0.0, 4000.0], [3000.0, 4000.0]], "base_offset": 150.0
            }
        }
    });

    let mut ir1 = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir1).unwrap();

    // Write WITHOUT --base must keep the full railing type AND keep hosted railing as host+side without flat path
    let (bimc_out, _, _) = convert_ir_to_bimc_project(&ir1, None, Some("Roundtrip")).unwrap();
    let written_type = &bimc_out["types"]["railing"]["CustomGlass - 1000"];
    assert_eq!(written_type["height"], 1000.0);
    assert_eq!(written_type["transition"], "gooseneck");
    assert_eq!(written_type["extension"], 60.0);
    assert_eq!(written_type["rails"][0]["shape"], "circle");
    assert_eq!(written_type["rails"][0]["offset"], 20.0);
    assert_eq!(written_type["posts"][0]["skip_ends"], true);
    assert_eq!(written_type["panel"]["thickness"], 12.0);
    assert_eq!(written_type["panel"]["side_gap"], 25.0);

    let b_els = bimc_out["elements"].as_object().unwrap();
    let rl_host_sk = ir1["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["extensions"]["bimcraft_id"] == "3")
        .unwrap()["sync_key"]
        .as_str()
        .unwrap();
    let b_rl_host = b_els
        .values()
        .find(|v| v["params"]["bimmux_sync_key"].as_str() == Some(rl_host_sk))
        .expect("written hosted railing");
    assert!(b_rl_host.get("host").and_then(Value::as_str).is_some(), "hosted railing must keep host");
    assert_eq!(b_rl_host["side"], "left");
    assert_eq!(b_rl_host["flip"], true);
    assert!(b_rl_host.get("path").is_none(), "hosted railing must not be flattened into a path");

    let rl_free_sk = ir1["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["extensions"]["bimcraft_id"] == "4")
        .unwrap()["sync_key"]
        .as_str()
        .unwrap();
    let b_rl_free = b_els
        .values()
        .find(|v| v["params"]["bimmux_sync_key"].as_str() == Some(rl_free_sk))
        .expect("written freestanding railing");
    assert!(b_rl_free.get("host").is_none());
    assert_eq!(b_rl_free["path"], json!([[0.0, 4000.0], [3000.0, 4000.0]]));
    assert_eq!(b_rl_free["base_offset"], 150.0);

    // Read back the written project and verify full railing type preservation
    let mut ir2 = convert_bimc_project(&bimc_out, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir2).unwrap();
    let st1: Vec<&Value> = ir1["system_types"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|t| t["kind"] == "railing")
        .collect();
    let st2: Vec<&Value> = ir2["system_types"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|t| t["kind"] == "railing")
        .collect();
    assert_eq!(st1, st2, "railing system_types must survive read -> write -> read");
}

#[test]
fn arc185_railing_diagnostics_for_missing_type_and_unsupported_hosts() {
    let project = json!({
        "uid": 18504,
        "library": {
            "1": { "kind": "type:railing", "name": "MissingType", "guid": "rt-missing" }
        },
        "types": { "railing": {} },
        "elements": {
            "1": { "guid": "l1", "category": "level", "name": "L1", "elevation": 0.0 },
            "2": {
                "guid": "fl-1", "category": "floor", "level": "l1",
                "boundary": [[0.0, 0.0], [4000.0, 0.0], [4000.0, 4000.0], [0.0, 4000.0]]
            },
            "3": {
                "guid": "st-spiral", "category": "stair", "level": "l1",
                "start": [0.0, 6000.0], "angle": 0.0, "height": 1500.0,
                "riser": 150.0, "tread": 300.0, "width": 1200.0,
                "spiral": { "radius": 1500.0, "sweep": 180.0 }
            },
            "4": {
                "guid": "rl-badtype", "category": "railing", "name": "BalconyGuard",
                "type": "rt-missing", "level": "l1",
                "path": [[0.0, 0.0], [2000.0, 0.0]],
                "hosts": ["fl-1"]
            },
            "5": {
                "guid": "rl-spiral", "category": "railing", "name": "SpiralGuard",
                "level": "l1", "host": "st-spiral", "side": "left"
            },
            "6": {
                "guid": "rl-floor", "category": "railing", "name": "FloorEdgeGuard",
                "level": "l1", "host": "fl-1", "path": [[0.0, 1000.0], [3000.0, 1000.0]]
            }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();
    let diags = ir["diagnostics"].as_array().unwrap();

    assert!(diags.iter().any(|d| {
        d["code"] == "BIMCRAFT_RAILING_TYPE_MISSING"
            && d["message"].as_str().unwrap_or("").contains("BalconyGuard")
    }));
    assert!(diags.iter().any(|d| {
        d["code"] == "BIMCRAFT_RAILING_EXTRA_HOSTS_UNSUPPORTED"
            && d["message"].as_str().unwrap_or("").contains("BalconyGuard")
    }));
    assert!(diags.iter().any(|d| {
        d["code"] == "BIMCRAFT_RAILING_STAIR_HOST_APPROXIMATED"
            && d["message"].as_str().unwrap_or("").contains("SpiralGuard")
    }));
    assert!(diags.iter().any(|d| {
        d["code"] == "BIMCRAFT_RAILING_SURFACE_HOST_UNSUPPORTED"
            && d["message"].as_str().unwrap_or("").contains("FloorEdgeGuard")
    }));
}

#[test]
fn arc183_component_families_all_planes_void_arcs_type_params_and_zero_default_roundtrip() {
    let project = json!({
        "uid": 18310,
        "library": {
            "1": { "kind": "family", "name": "BenchMultiPlane", "guid": "f-bench" },
            "2": { "kind": "family-type", "name": "BenchMultiPlane: Small", "guid": "ft-bench-s" },
            "3": { "kind": "family-type", "name": "BenchMultiPlane: Large", "guid": "ft-bench-l" },
            "4": { "kind": "family", "name": "CurvedBollard", "guid": "f-bollard" },
            "5": { "kind": "family-type", "name": "CurvedBollard: Std", "guid": "ft-bollard-s" }
        },
        "families": {
            "BenchMultiPlane": {
                "category": "furniture",
                "parameters": [
                    { "name": "Length", "kind": "length", "value": 1200.0 },
                    { "name": "Depth", "kind": "length", "value": 500.0 },
                    { "name": "Height", "kind": "length", "value": 450.0 },
                    { "name": "HalfLen", "kind": "length", "formula": "Length / 2" }
                ],
                "types": {
                    "Small": { "Length": 1000.0, "Depth": 450.0, "Height": 450.0 },
                    "Large": { "Length": 1800.0, "Depth": 600.0, "Height": 500.0 }
                },
                "forms": [
                    {
                        "host": { "plane": BIMC_PLANE_REF_LEVEL },
                        "sketch": [
                            { "start": ["-HalfLen", 0.0], "end": ["HalfLen", 0.0] },
                            { "start": ["HalfLen", 0.0], "end": ["HalfLen", "Depth"] },
                            { "start": ["HalfLen", "Depth"], "end": ["-HalfLen", "Depth"] },
                            { "start": ["-HalfLen", "Depth"], "end": ["-HalfLen", 0.0] }
                        ],
                        "from": 0.0,
                        "to": "Height"
                    },
                    {
                        "host": { "plane": BIMC_PLANE_REF_LEVEL },
                        "void": true,
                        "sketch": [
                            { "start": [-150.0, 100.0], "end": [150.0, 100.0] },
                            { "start": [150.0, 100.0], "end": [150.0, 350.0] },
                            { "start": [150.0, 350.0], "end": [-150.0, 350.0] },
                            { "start": [-150.0, 350.0], "end": [-150.0, 100.0] }
                        ],
                        "from": 100.0,
                        "to": "Height + 10"
                    },
                    {
                        "host": { "plane": BIMC_PLANE_FRONT_BACK },
                        "visible": "Length > 1200",
                        "sketch": [
                            { "start": ["-HalfLen", "Height"], "end": ["HalfLen", "Height"] },
                            { "start": ["HalfLen", "Height"], "end": ["HalfLen", "Height + 350"] },
                            { "start": ["HalfLen", "Height + 350"], "end": ["-HalfLen", "Height + 350"] },
                            { "start": ["-HalfLen", "Height + 350"], "end": ["-HalfLen", "Height"] }
                        ],
                        "from": -80.0,
                        "to": 0.0
                    },
                    {
                        "host": { "plane": BIMC_PLANE_LEFT_RIGHT },
                        "sketch": [
                            { "start": [0.0, 0.0], "end": [400.0, 0.0] },
                            { "start": [400.0, 0.0], "end": [400.0, 120.0] },
                            { "start": [400.0, 120.0], "end": [120.0, 120.0] },
                            { "start": [120.0, 120.0], "end": [120.0, 500.0] },
                            { "start": [120.0, 500.0], "end": [0.0, 500.0] },
                            { "start": [0.0, 500.0], "end": [0.0, 0.0] }
                        ],
                        "from": -40.0,
                        "to": 40.0
                    }
                ]
            },
            "CurvedBollard": {
                "category": "generic",
                "parameters": [
                    { "name": "Span", "kind": "length", "value": 0.0 },
                    { "name": "Rise", "kind": "length", "value": 0.0 }
                ],
                "types": {
                    "Std": { "Span": 600.0, "Rise": 900.0 }
                },
                "planes": [
                    {
                        "guid": "11111111-2222-4333-8444-555555555501",
                        "name": "CapPlane",
                        "start": [-500.0, 0.0, 900.0],
                        "end": [500.0, 0.0, 900.0],
                        "up": [0.0, 500.0, 0.0]
                    }
                ],
                "forms": [
                    {
                        "host": { "plane": BIMC_PLANE_REF_LEVEL },
                        "sketch": [
                            { "start": [0.0, -150.0], "end": ["Span", -150.0] },
                            { "start": ["Span", -150.0], "end": ["Span", 150.0], "turn": 180.0 },
                            { "start": ["Span", 150.0], "end": [0.0, 150.0] },
                            { "start": [0.0, 150.0], "end": [0.0, -150.0], "turn": 180.0 }
                        ],
                        "from": 0.0,
                        "to": "Rise"
                    },
                    {
                        "host": { "plane": "11111111-2222-4333-8444-555555555501" },
                        "sketch": [{ "centre": [200.0, 0.0], "radius": 120.0 }],
                        "from": 0.0,
                        "to": 80.0
                    }
                ]
            }
        },
        "elements": {
            "100001": { "guid": "lvl-1", "category": "level", "name": "L1", "elevation": 0.0 },
            "100002": { "guid": "c-s", "category": "component", "family": "f-bench", "type": "ft-bench-s", "level": "lvl-1", "at": [0.0, 0.0] },
            "100003": { "guid": "c-l", "category": "component", "family": "f-bench", "type": "ft-bench-l", "level": "lvl-1", "at": [3000.0, 0.0] },
            "100004": { "guid": "c-b", "category": "component", "family": "f-bollard", "type": "ft-bollard-s", "level": "lvl-1", "at": [6000.0, 0.0] }
        }
    });

    let ir1 = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    let fresh = convert_ir_to_bimc_project_with_diagnostics(&ir1, None, None).unwrap();
    assert_eq!(fresh.skipped, 0);
    assert_eq!(fresh.empty_body, 0);

    let bench = &fresh.project["families"]["BenchMultiPlane"];
    assert_eq!(bench["category"], "furniture");
    let bforms = bench["forms"].as_array().unwrap();
    assert_eq!(bforms.len(), 4, "all 4 forms (XY, void, XZ visible, YZ polygon) must survive");
    assert_eq!(bforms[1]["void"], true);
    assert_eq!(bforms[2]["visible"], "Length > 1200");
    assert_eq!(bforms[3]["host"]["plane"], BIMC_PLANE_LEFT_RIGHT);
    assert_eq!(bforms[3]["sketch"].as_array().unwrap().len(), 6);
    assert_eq!(bench["types"]["Small"]["Length"], 1000.0);
    assert_eq!(bench["types"]["Large"]["Length"], 1800.0);
    assert!(bench["types"]["Small"].get("HalfLen").is_none(), "formula param must not be set in types");

    let bollard = &fresh.project["families"]["CurvedBollard"];
    let cforms = bollard["forms"].as_array().unwrap();
    assert_eq!(cforms.len(), 2, "zero-default type-driven curved family must keep both forms");
    assert!(cforms[0]["sketch"]
        .as_array()
        .unwrap()
        .iter()
        .any(|seg| seg.get("turn").and_then(Value::as_f64) == Some(180.0)));
    assert_eq!(
        cforms[1]["host"]["plane"],
        "11111111-2222-4333-8444-555555555501"
    );
    assert_eq!(bollard["planes"].as_array().unwrap().len(), 1);
}

#[test]
fn arc183_component_baked_only_multi_type_and_multi_material_write() {
    let ir = json!({
        "schema_version": "0.3",
        "units": "mm",
        "materials": [
            { "name": "Oak", "color_rgb": [165, 115, 65] },
            { "name": "Steel", "color_rgb": [140, 145, 150] }
        ],
        "family_definitions": [{
            "key": "test/baked_only",
            "name": "BakedFixture",
            "category": "OST_Furniture",
            "parameters": [],
            "types": [
                { "key": "Small", "name": "Small", "values": {} },
                { "key": "Big", "name": "Big", "values": {} }
            ],
            "baked": {
                "Small": {
                    "mesh": {
                        "vertices": [[0.0,0.0,0.0],[400.0,0.0,0.0],[400.0,400.0,0.0],[0.0,400.0,0.0],[0.0,0.0,500.0]],
                        "faces": [[0,1,2,3], [0,1,4], [1,2,4], [2,3,4], [3,0,4]]
                    },
                    "material": "Oak"
                },
                "Big": [
                    {
                        "mesh": {
                            "vertices": [[0.0,0.0,0.0],[900.0,0.0,0.0],[0.0,600.0,0.0],[0.0,0.0,700.0]],
                            "faces": [[0,2,1], [0,1,3], [1,2,3], [2,0,3]]
                        },
                        "material": "Oak"
                    },
                    {
                        "mesh": {
                            "vertices": [[0.0,0.0,700.0],[300.0,0.0,700.0],[0.0,300.0,700.0],[0.0,0.0,900.0]],
                            "faces": [[0,2,1], [0,1,3], [1,2,3], [2,0,3]]
                        },
                        "material": "Steel"
                    }
                ]
            }
        }],
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "L1", "elevation": 0.0 },
            { "sync_key": "c/s", "kind": "family_instance", "family_ref": "test/baked_only", "family_name": "BakedFixture", "type_name": "Small", "level": "L1", "location": [0.0, 0.0, 0.0] },
            { "sync_key": "c/b", "kind": "family_instance", "family_ref": "test/baked_only", "family_name": "BakedFixture", "type_name": "Big", "level": "L1", "location": [2000.0, 0.0, 0.0] }
        ]
    });

    let fresh = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    assert_eq!(fresh.skipped, 0);
    assert_eq!(fresh.empty_body, 0);
    let fam = &fresh.project["families"]["BakedFixture"];
    assert_eq!(fam["category"], "furniture");
    let forms = fam["forms"].as_array().unwrap();
    assert_eq!(forms.len(), 3, "1 mesh form for Small + 2 material-split mesh forms for Big");
    assert!(forms.iter().all(|f| !f["mesh"].as_array().unwrap().is_empty()));
    assert!(forms.iter().all(|f| f["visible"].as_str().unwrap().starts_with("BimmuxTypeIndex = ")));
    // Quad face [0,1,2,3] must fan-triangulate into 2 triangles (2 + 4 = 6 triangles total for Small).
    assert!(forms.iter().any(|f| f["mesh"].as_array().unwrap().len() == 6));
    assert!(fresh.project["materials"].get("Oak").is_some());
    assert!(fresh.project["materials"].get("Steel").is_some());
}

#[test]
fn property_line_follows_the_terrain_and_keeps_its_corners_on_write() {
    let project = json!({
        "format_version": 1,
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "L1", "elevation": 0.0 },
            "2": {
                "guid": "topo-1", "category": "toposolid", "level": "lvl-1",
                "boundary": [[0.0, 0.0], [10000.0, 0.0], [10000.0, 10000.0], [0.0, 10000.0]],
                "shape": { "points": [{ "at": [0.0, 0.0], "z": 0.0 }, { "at": [10000.0, 0.0], "z": 0.0 },
                                      { "at": [10000.0, 10000.0], "z": 0.0 }, { "at": [0.0, 10000.0], "z": 0.0 },
                                      { "at": [5000.0, 0.0], "z": 600.0 }, { "at": [5000.0, 10000.0], "z": 600.0 }] }
            },
            "3": {
                "guid": "plot-1", "category": "propertyline", "name": "Lot", "level": "lvl-1",
                "points": [[1000.0, 1000.0], [9000.0, 1000.0], [9000.0, 9000.0], [1000.0, 9000.0]]
            }
        }
    });
    let ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    let plot = ir["elements"].as_array().unwrap().iter().find(|e| e["kind"] == "property_line").unwrap().clone();
    let ring = plot["boundary"].as_array().unwrap();
    let top = ring.iter().map(|p| p[2].as_f64().unwrap()).fold(f64::MIN, f64::max);
    assert!((top - 600.0).abs() < 6.0, "{ring:?}");
    assert!(ring.len() > 4, "{ring:?}");

    let fresh = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    let written = fresh.project["elements"].as_object().unwrap().values()
        .find(|e| e["category"] == "propertyline").unwrap().clone();
    assert_eq!(written["points"].as_array().unwrap().len(), 4, "{written}");

    // BIMCraft has no arcs in a property line: an arc is written as points, not as one chord.
    let mut round = ir.clone();
    let plot = round["elements"].as_array_mut().unwrap().iter_mut().find(|e| e["kind"] == "property_line").unwrap();
    plot["boundary"] = json!([
        { "type": "arc", "start": [0, 0, 0], "mid": [5000, 5000, 0], "end": [10000, 0, 0] },
        { "type": "line", "start": [10000, 0, 0], "end": [0, 0, 0] }
    ]);
    let fresh = convert_ir_to_bimc_project_with_diagnostics(&round, None, None).unwrap();
    let written = fresh.project["elements"].as_object().unwrap().values()
        .find(|e| e["category"] == "propertyline").unwrap().clone();
    let top = written["points"].as_array().unwrap().iter().map(|p| p[1].as_f64().unwrap()).fold(f64::MIN, f64::max);
    assert!((top - 5000.0).abs() < 1.0, "{written}");
}

#[test]
fn arc183_leafless_openings_and_property_line_roundtrip() {
    let project = json!({
        "uid": 18311,
        "library": {
            "1": { "kind": "type:wall", "name": "W200", "guid": "tw-200" },
            "2": { "kind": "family", "name": "DoorOpening", "guid": "f-do" },
            "3": { "kind": "family-type", "name": "DoorOpening: 1100 x 2200", "guid": "ft-do" },
            "4": { "kind": "family", "name": "WinOpening", "guid": "f-wo" },
            "5": { "kind": "family-type", "name": "WinOpening: 1500 x 1200", "guid": "ft-wo" }
        },
        "types": {
            "wall": { "W200": { "thickness": 200.0 } },
            "floor": {},
            "door": {},
            "window": {}
        },
        "families": {
            "DoorOpening": {
                "category": "door",
                "parameters": [
                    { "name": "Width", "kind": "length", "value": 1100.0 },
                    { "name": "Height", "kind": "length", "value": 2200.0 }
                ],
                "types": { "1100 x 2200": { "Width": 1100.0, "Height": 2200.0 } },
                "forms": []
            },
            "WinOpening": {
                "category": "window",
                "parameters": [
                    { "name": "Width", "kind": "length", "value": 1500.0 },
                    { "name": "Height", "kind": "length", "value": 1200.0 }
                ],
                "types": { "1500 x 1200": { "Width": 1500.0, "Height": 1200.0 } },
                "forms": []
            }
        },
        "elements": {
            "100001": { "guid": "lvl-1", "category": "level", "name": "L1", "elevation": 0.0 },
            "100002": { "guid": "w-1", "category": "wall", "type": "tw-200", "level": "lvl-1", "start": [0.0, 0.0], "end": [8000.0, 0.0], "height": 3000.0 },
            "100003": { "guid": "op-d", "category": "door", "family": "f-do", "type": "ft-do", "host": "w-1", "offset": 2000.0, "sill": 0.0, "mark": "OP-D1" },
            "100004": { "guid": "op-w", "category": "window", "family": "f-wo", "type": "ft-wo", "host": "w-1", "offset": 5500.0, "sill": 900.0, "mark": "OP-W1" },
            "100005": { "guid": "pl-1", "category": "propertyline", "name": "Lot Alpha", "level": "lvl-1", "points": [[0.0, 0.0], [10000.0, 0.0], [10000.0, 5000.0], [0.0, 5000.0]] }
        }
    });

    let ir1 = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    let fresh = convert_ir_to_bimc_project_with_diagnostics(&ir1, None, None).unwrap();
    assert_eq!(fresh.skipped, 0);
    assert_eq!(fresh.empty_body, 0, "leafless openings are intentionally form-less and must not trigger empty_body");

    let elems = fresh.project["elements"].as_object().unwrap();
    let door_op = elems.values().find(|e| e["category"] == "door").unwrap();
    assert!((door_op["offset"].as_f64().unwrap() - 2000.0).abs() < 1e-3);
    assert!((door_op["sill"].as_f64().unwrap() - 0.0).abs() < 1e-3);
    assert_eq!(door_op["mark"], "OP-D1");
    let win_op = elems.values().find(|e| e["category"] == "window").unwrap();
    assert!((win_op["offset"].as_f64().unwrap() - 5500.0).abs() < 1e-3);
    assert!((win_op["sill"].as_f64().unwrap() - 900.0).abs() < 1e-3);
    assert_eq!(win_op["mark"], "OP-W1");

    let pl = elems.values().find(|e| e["category"] == "propertyline").unwrap();
    assert_eq!(pl["name"], "Lot Alpha");
    assert_eq!(pl["points"].as_array().unwrap().len(), 4);
    assert!(pl.get("params").is_none(), "PropertyLine has deny_unknown_fields and no params");

    // Re-read preserves both leafless openings and the property line
    let ir2 = convert_bimc_project(&fresh.project, None, None, "internal", None, false).unwrap();
    let els2 = ir2["elements"].as_array().unwrap();
    assert_eq!(els2.iter().filter(|e| e["kind"] == "opening").count(), 2);
    let pl2 = els2.iter().find(|e| e["kind"] == "property_line").unwrap();
    assert_eq!(pl2["name"], "Lot Alpha");
    assert!((pl2["area_m2"].as_f64().unwrap() - 50.0).abs() < 1e-3);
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
fn arc183_curtain_patterns_and_wall_edits_roundtrip_without_base() {
    let project = json!({
        "uid": 18310,
        "library": {
            "1": { "kind": "type:wall", "name": "CW", "guid": "cw-g" },
            "2": { "kind": "type:mullion", "name": "Thin", "guid": "m-thin" },
            "3": { "kind": "type:mullion", "name": "Wide", "guid": "m-wide" },
            "4": { "kind": "type:cornermullion", "name": "Corner", "guid": "m-corner" },
            "5": { "kind": "type:curtainpanel", "name": "Glazed", "guid": "p-g" },
            "6": { "kind": "type:curtainpanel", "name": "Solid", "guid": "p-s" },
            "7": { "kind": "material", "name": "Steel", "guid": "mat-s" }
        },
        "materials": { "Steel": { "color": [120, 120, 120] } },
        "types": {
            "mullion": {
                "Thin": { "profile": { "kind": "rectangular", "width": 50.0, "depth": 150.0 }, "offset_x": 0.0, "offset_y": 0.0, "material": "mat-s" },
                "Wide": { "profile": { "kind": "rectangular", "width": 90.0, "depth": 150.0 }, "offset_x": 12.0, "offset_y": 0.0, "material": "mat-s" }
            },
            "corner_mullion": {
                "Corner": { "profile": { "kind": "rectangular", "width": 150.0, "depth": 150.0 }, "offset_x": 50.0, "offset_y": 50.0, "rotation": 45.0, "material": "mat-s" }
            },
            "curtain_panel": {
                "Glazed": { "thickness": 24.0, "offset": 0.0, "material": "" },
                "Solid": { "thickness": 24.0, "offset": 0.0, "material": "mat-s" }
            },
            "wall": { "CW": { "thickness": 150.0, "curtain": {
                "columns": { "segments": [1000.0, 2000.0], "fit": "flexible", "justify": "start" },
                "rows": { "segments": [3000.0], "fit": "flexible", "justify": "start" },
                "panels": [["p-g", "p-s"]],
                "vertical": [[{ "type": "m-thin" }, { "type": "m-wide" }]],
                "horizontal": [[{ "type": "m-thin" }, null]],
                "borders": { "left": { "type": "m-thin" }, "right": { "type": "m-wide" }, "bottom": null, "top": null },
                "continuous": "vertical", "min_panel": 5.0, "corner": "m-corner"
            } } }
        },
        "elements": {
            "10": { "guid": "l1", "category": "level", "name": "L1", "elevation": 0.0 },
            "11": {
                "guid": "w-edited", "category": "wall", "type": "cw-g", "level": "l1",
                "start": [0.0, 0.0], "end": [6000.0, 0.0], "height": 3000.0, "location": "exterior-finish",
                "curtain": {
                    "removed": [{ "part": "vertical", "column": 1, "row": 0 }],
                    "parts": [{ "id": 77, "guid": "part-1", "at": { "part": "panel", "column": 2, "row": 0 }, "type": "p-s" }]
                }
            }
        }
    });
    let ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    // Through text, as between two processes.
    let mut ir: Value = serde_json::from_str(&serde_json::to_string(&ir).unwrap()).unwrap();
    let out = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap().project;
    let guid = |kind: &str, name: &str| {
        let lib = out["library"].as_object().unwrap();
        lib.values().find(|e| e["kind"] == kind && e["name"] == name).unwrap()["guid"].clone()
    };
    let layout = &out["types"]["wall"]["CW"]["curtain"];
    assert_eq!(layout["vertical"][0][1]["type"], guid("type:mullion", "Wide"));
    assert_eq!(layout["panels"][0][1], guid("type:curtainpanel", "Solid"));
    assert_eq!(layout["corner"], guid("type:cornermullion", "Corner"));
    assert!(layout["horizontal"][0][1].is_null());
    assert_eq!(layout["min_panel"], 5.0);
    assert_eq!(out["types"]["mullion"]["Wide"]["offset_x"], 12.0);
    assert_eq!(out["types"]["corner_mullion"]["Corner"]["rotation"], 45.0);
    assert_eq!(out["types"]["corner_mullion"]["Corner"]["material"], guid("material", "Steel"));

    let edits = |p: &Value| {
        p["elements"].as_object().unwrap().values().find(|e| e["category"] == "wall").unwrap()["curtain"].clone()
    };
    let got = edits(&out);
    assert_eq!(got["removed"], json!([{ "part": "vertical", "column": 1, "row": 0 }]));
    assert_eq!(got["parts"][0]["type"], guid("type:curtainpanel", "Solid"));
    assert!(got["parts"][0].get("id").is_none());

    // A grid changed in the IR no longer fits the edits: they are left out, and the writer says so.
    let wall = ir["elements"].as_array_mut().unwrap().iter_mut().find(|e| e["kind"] == "wall").unwrap();
    wall["curtain"]["columns"] = json!([3000.0, 3000.0]);
    let changed = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    assert!(edits(&changed.project).is_null());
    assert!(changed.diagnostics.iter().any(|d| d["code"] == "BIMCRAFT_CURTAIN_EDITS_DROPPED"));
}

#[test]
fn curtain_part_parameters_prefix_roundtrip() {
    let project = json!({
        "uid": 18311,
        "library": {
            "1": { "kind": "type:wall", "name": "CW", "guid": "cw-g" },
            "2": { "kind": "type:wall", "name": "Basic", "guid": "basic-g" },
            "3": { "kind": "type:mullion", "name": "M50", "guid": "m-50" },
            "4": { "kind": "type:curtainpanel", "name": "Glazed", "guid": "p-g" },
            "5": { "kind": "parameter", "name": "RUS_Wall", "guid": "par-wall" },
            "6": { "kind": "parameter", "name": "mullion__RUS_Name", "guid": "par-m-name" },
            "7": { "kind": "parameter", "name": "mullion__RUS_Stage", "guid": "par-m-stage" },
            "8": { "kind": "parameter", "name": "panel__RUS_Name", "guid": "par-p-name" },
            "9": { "kind": "parameter", "name": "panel__RUS_Exterior", "guid": "par-p-ext" },
            "13": { "kind": "parameter", "name": "panel__Solid 24__RUS_Name", "guid": "par-pt-solid-name" },
            "14": { "kind": "parameter", "name": "panel__Solid 24__RUS_Fire", "guid": "par-pt-solid-fire" },
            "15": { "kind": "parameter", "name": "panel__System Panel_ Glazed__RUS_Code", "guid": "par-pt-colon-code" }
        },
        "parameters": {
            "RUS_Wall": { "kind": "text", "scope": "instance", "categories": ["wall"] },
            "mullion__RUS_Name": { "kind": "text", "scope": "instance", "categories": ["wall"] },
            "mullion__RUS_Stage": { "kind": "number", "scope": "instance", "categories": ["wall"] },
            "panel__RUS_Name": { "kind": "text", "scope": "instance", "categories": ["wall"] },
            "panel__RUS_Exterior": { "kind": "yesno", "scope": "instance", "categories": ["wall"] },
            "panel__Solid 24__RUS_Name": { "kind": "text", "scope": "instance", "categories": ["wall"] },
            "panel__Solid 24__RUS_Fire": { "kind": "yesno", "scope": "instance", "categories": ["wall"] },
            "panel__System Panel_ Glazed__RUS_Code": { "kind": "text", "scope": "instance", "categories": ["wall"] }
        },
        "types": {
            "mullion": { "M50": { "profile": { "kind": "rectangular", "width": 50.0, "depth": 100.0 }, "offset_x": 0.0, "offset_y": 0.0 } },
            "curtain_panel": {
                "Glazed": { "thickness": 24.0, "offset": 0.0 },
                "Solid 24": { "thickness": 24.0, "offset": 0.0 },
                "System Panel: Glazed": { "thickness": 24.0, "offset": 0.0 }
            },
            "wall": {
                "Basic": { "thickness": 200.0 },
                "CW": { "thickness": 100.0, "curtain": {
                    "columns": { "segments": [1500.0], "fit": "flexible", "justify": "start" },
                    "rows": { "segments": [3000.0], "fit": "flexible", "justify": "start" },
                    "panels": [["p-g"]],
                    "vertical": [[{"type": "m-50"}]],
                    "horizontal": [[{"type": "m-50"}]],
                    "borders": { "left": {"type": "m-50"}, "right": {"type": "m-50"}, "bottom": {"type": "m-50"}, "top": {"type": "m-50"} }
                }}
            }
        },
        "elements": {
            "10": { "guid": "l1", "category": "level", "name": "L1", "elevation": 0.0 },
            "11": {
                "guid": "w-cw", "category": "wall", "type": "cw-g", "level": "l1",
                "start": [0.0, 0.0], "end": [3000.0, 0.0], "height": 3000.0, "location": "exterior-finish",
                "curtain": { "removed": [{ "part": "horizontal", "column": 0, "row": 0 }] },
                "params": {
                    "par-wall": "Storefront A",
                    "par-m-name": "Mullion Al",
                    "par-m-stage": 2,
                    "par-p-name": "Double Glazing",
                    "par-p-ext": true,
                    "par-pt-solid-name": "Solid Panel",
                    "par-pt-solid-fire": true,
                    "par-pt-colon-code": "GL-01"
                }
            },
            "12": {
                "guid": "w-plain", "category": "wall", "type": "basic-g", "level": "l1",
                "start": [0.0, 5000.0], "end": [3000.0, 5000.0], "height": 3000.0,
                "params": {
                    "par-wall": "Plain Wall",
                    "par-m-name": "KeptOnPlainWall",
                    "par-pt-solid-name": "KeptByTypeOnPlainWall"
                }
            }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    let walls: Vec<&Value> = ir["elements"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "wall")
        .collect();
    let cw = walls.iter().find(|w| w["type_name"] == "CW").unwrap();
    let plain = walls.iter().find(|w| w["type_name"] == "Basic").unwrap();

    // Prefixed params go into curtain.mullion_parameters / panel_parameters / panel_parameters_by_type without prefix, NOT wall parameters.
    assert_eq!(cw["parameters"]["RUS_Wall"], "Storefront A");
    assert!(cw["parameters"].get("mullion__RUS_Name").is_none());
    assert!(cw["parameters"].get("panel__RUS_Name").is_none());
    assert!(cw["parameters"].get("panel__Solid 24__RUS_Name").is_none());
    assert_eq!(
        cw["curtain"]["mullion_parameters"]["RUS_Name"],
        "Mullion Al"
    );
    assert_eq!(cw["curtain"]["mullion_parameters"]["RUS_Stage"], 2);
    assert_eq!(
        cw["curtain"]["panel_parameters"]["RUS_Name"],
        "Double Glazing"
    );
    assert_eq!(cw["curtain"]["panel_parameters"]["RUS_Exterior"], true);
    assert_eq!(
        cw["curtain"]["panel_parameters_by_type"]["Solid 24"]["RUS_Name"],
        "Solid Panel"
    );
    assert_eq!(
        cw["curtain"]["panel_parameters_by_type"]["Solid 24"]["RUS_Fire"],
        true
    );
    assert_eq!(
        cw["curtain"]["panel_parameters_by_type"]["System Panel: Glazed"]["RUS_Code"],
        "GL-01"
    );

    // Non-curtain wall does not split mullion__ or panel__ prefixes.
    assert_eq!(plain["parameters"]["mullion__RUS_Name"], "KeptOnPlainWall");
    assert_eq!(
        plain["parameters"]["panel__Solid 24__RUS_Name"],
        "KeptByTypeOnPlainWall"
    );

    // Edit curtain part parameters in IR, then bimcraft write -> keeps prefixes, registers params, keeps curtain edits!
    let cw_mut = ir["elements"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|e| e["kind"] == "wall" && e["type_name"] == "CW")
        .unwrap();
    cw_mut["curtain"]["mullion_parameters"]["RUS_Name"] = json!("Mullion Al Rev2");
    cw_mut["curtain"]["panel_parameters_by_type"]["Solid 24"]["RUS_Name"] =
        json!("Solid Panel Rev2");

    let written = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    assert!(
        !written
            .diagnostics
            .iter()
            .any(|d| d["code"] == "BIMCRAFT_PARAM_UNSUPPORTED"),
        "unexpected unsupported param warning: {:?}",
        written.diagnostics
    );
    assert!(
        !written
            .diagnostics
            .iter()
            .any(|d| d["code"] == "BIMCRAFT_CURTAIN_EDITS_DROPPED"),
        "editing part params must not drop curtain edits: {:?}",
        written.diagnostics
    );

    let proj_params = written.project["parameters"].as_object().unwrap();
    assert!(proj_params.contains_key("mullion__RUS_Name"));
    assert!(proj_params.contains_key("mullion__RUS_Stage"));
    assert!(proj_params.contains_key("panel__RUS_Name"));
    assert!(proj_params.contains_key("panel__RUS_Exterior"));
    assert!(proj_params.contains_key("panel__Solid 24__RUS_Name"));
    assert!(proj_params.contains_key("panel__Solid 24__RUS_Fire"));
    assert!(proj_params.contains_key("panel__System Panel_ Glazed__RUS_Code"));

    // BIMCraft refuses to open a file with any other parameter name.
    assert!(proj_params.keys().all(|k| is_bimcraft_nameable(k)));

    let out_cw = written.project["elements"]
        .as_object()
        .unwrap()
        .values()
        .find(|e| e["category"] == "wall" && e.get("curtain").is_some())
        .unwrap();
    assert_eq!(out_cw["params"]["mullion__RUS_Name"], "Mullion Al Rev2");
    assert_eq!(out_cw["params"]["panel__RUS_Name"], "Double Glazing");
    assert_eq!(out_cw["params"]["panel__RUS_Exterior"], true);
    assert_eq!(
        out_cw["params"]["panel__Solid 24__RUS_Name"],
        "Solid Panel Rev2"
    );
    assert_eq!(out_cw["params"]["panel__Solid 24__RUS_Fire"], true);
    assert_eq!(
        out_cw["params"]["panel__System Panel_ Glazed__RUS_Code"],
        "GL-01"
    );

    // Read back again -> identical IR curtain part parameters!
    let ir2 =
        convert_bimc_project(&written.project, None, None, "internal", None, false).unwrap();
    let cw2 = ir2["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["kind"] == "wall" && e["type_name"] == "CW")
        .unwrap();
    assert_eq!(
        cw2["curtain"]["mullion_parameters"]["RUS_Name"],
        "Mullion Al Rev2"
    );
    assert_eq!(cw2["curtain"]["mullion_parameters"]["RUS_Stage"], 2);
    assert_eq!(
        cw2["curtain"]["panel_parameters"]["RUS_Name"],
        "Double Glazing"
    );
    assert_eq!(cw2["curtain"]["panel_parameters"]["RUS_Exterior"], true);
    assert_eq!(
        cw2["curtain"]["panel_parameters_by_type"]["Solid 24"]["RUS_Name"],
        "Solid Panel Rev2"
    );
    assert_eq!(
        cw2["curtain"]["panel_parameters_by_type"]["Solid 24"]["RUS_Fire"],
        true
    );
    assert_eq!(
        cw2["curtain"]["panel_parameters_by_type"]["System Panel: Glazed"]["RUS_Code"],
        "GL-01"
    );
    assert_eq!(cw2["parameters"]["RUS_Wall"], "Storefront A");
}

/// Project drawn in BIMCraft: no element has a `bimmux_sync_key`.
fn native_project() -> Value {
    let square = |x: f64, y: f64, a: f64| json!([[x, y], [x + a, y], [x + a, y + a], [x, y + a]]);
    json!({
        "uid": 2401,
        "next_id": 100,
        "library": {
            "50": { "kind": "type:wall", "name": "Wall 200", "guid": "wt-1" },
            "51": { "kind": "type:door", "name": "D 900", "guid": "dt-1" },
            "52": { "kind": "type:window", "name": "W 1200", "guid": "nt-1" }
        },
        "types": {
            "wall": { "Wall 200": { "thickness": 200.0, "guid": "wt-1" } },
            "door": { "D 900": { "width": 900.0, "height": 2100.0, "guid": "dt-1" } },
            "window": { "W 1200": { "width": 1200.0, "height": 1500.0, "sill": 900.0, "guid": "nt-1" } }
        },
        "elements": {
            "1": { "guid": "a1000000-level-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "2": { "guid": "a2000000-level-2", "category": "level", "name": "Level 2", "elevation": 3000.0 },
            "3": { "guid": "a3000000-grid", "category": "grid", "name": "A", "start": [0.0, -1000.0], "end": [0.0, 9000.0] },
            "4": { "guid": "b1000000-wall-s", "category": "wall", "type": "wt-1", "level": "a1000000-level-1",
                   "start": [0.0, 0.0], "end": [8000.0, 0.0], "height": 3000.0 },
            "5": { "guid": "b2000000-wall-e", "category": "wall", "type": "wt-1", "level": "a1000000-level-1",
                   "start": [8000.0, 0.0], "end": [8000.0, 8000.0], "height": 3000.0 },
            "6": { "guid": "b3000000-wall-n", "category": "wall", "type": "wt-1", "level": "a1000000-level-1",
                   "start": [8000.0, 8000.0], "end": [0.0, 8000.0], "height": 3000.0 },
            "7": { "guid": "b4000000-wall-w", "category": "wall", "type": "wt-1", "level": "a1000000-level-1",
                   "start": [0.0, 8000.0], "end": [0.0, 0.0], "height": 3000.0 },
            "8": { "guid": "c1000000-floor", "category": "floor", "level": "a1000000-level-1", "boundary": square(0.0, 0.0, 8000.0) },
            "9": { "guid": "d1000000-door", "category": "door", "type": "dt-1", "host": "b1000000-wall-s", "offset": 2000.0, "sill": 0.0 },
            "10": { "guid": "d2000000-window", "category": "window", "type": "nt-1", "host": "b1000000-wall-s", "offset": 5000.0, "sill": 900.0 },
            "11": { "guid": "e1000000-column", "category": "column", "level": "a1000000-level-1", "at": [4000.0, 4000.0], "height": 3000.0 },
            "12": { "guid": "e2000000-room", "category": "room", "level": "a1000000-level-1", "name": "Hall", "number": "1", "point": [2000.0, 2000.0] },
            "13": { "guid": "e3000000-plot", "category": "propertyline", "name": "Plot", "level": "a1000000-level-1", "points": square(-5000.0, -5000.0, 30000.0) },
            "14": { "guid": "f1000000-stair", "category": "stair", "level": "a1000000-level-1", "top_level": "a2000000-level-2",
                    "start": [12000.0, 2000.0], "angle": 0.0, "width": 1200.0 },
            "15": { "guid": "f2000000-ramp", "category": "ramp", "level": "a1000000-level-1", "start": [12000.0, 6000.0], "height": 600.0, "width": 1500.0 },
            "16": { "guid": "f3000000-rail-host", "category": "railing", "host": "f1000000-stair", "side": "left" },
            "17": { "guid": "f4000000-rail-path", "category": "railing", "level": "a2000000-level-2", "path": [[0.0, 0.0], [4000.0, 0.0]] }
        }
    })
}

/// What `bimmux pull` returns for elements that `bimcraft read` sent to Revit: the keys, but no `extensions`.
fn pulled(project: &Value) -> Value {
    let mut ir = convert_bimc_project(project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();
    for el in ir["elements"].as_array_mut().unwrap() {
        el.as_object_mut().unwrap().remove("extensions");
    }
    ir
}

/// Category and GUID of every record by its id.
fn identities(project: &Value) -> BTreeMap<String, (String, String)> {
    let text = |v: &Value| v.as_str().unwrap().to_string();
    let elements = project["elements"].as_object().unwrap();
    elements.iter().map(|(id, e)| (id.clone(), (text(&e["category"]), text(&e["guid"])))).collect()
}

fn ir_element<'a>(ir: &'a mut Value, key_part: &str) -> &'a mut Value {
    let elements = ir["elements"].as_array_mut().unwrap();
    elements.iter_mut().find(|e| e["sync_key"].as_str().unwrap().contains(key_part)).unwrap()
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
fn arc213_family_symbols_round_trip_and_base_preservation() {
    let project = json!({
        "uid": 21302,
        "types": { "wall": { "Ext200": { "thickness": 200.0 } } },
        "library": {
            "1": { "kind": "type:wall", "name": "Ext200", "guid": "wt-200" },
            "2": { "kind": "family", "name": "Swing Door", "guid": "fam-door" },
            "3": { "kind": "family-type", "name": "Swing Door: 900x2100", "guid": "ft-door" }
        },
        "families": {
            "Swing Door": {
                "category": "door",
                "parameters": [
                    { "name": "Width", "kind": "length", "value": 900.0 },
                    { "name": "Height", "kind": "length", "value": 2100.0 },
                    { "name": "Frame Width", "kind": "length", "value": 50.0 },
                    { "name": "Show Swing", "kind": "yesno", "value": true }
                ],
                "types": { "900x2100": { "Width": 900.0, "Height": 2100.0 } },
                "forms": [{
                    "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                    "sketch": [
                        { "start": ["-Width / 2", "-50"], "end": ["Width / 2", "-50"] },
                        { "start": ["Width / 2", "-50"], "end": ["Width / 2", "50"] },
                        { "start": ["Width / 2", "50"], "end": ["-Width / 2", "50"] },
                        { "start": ["-Width / 2", "50"], "end": ["-Width / 2", "-50"] }
                    ],
                    "from": "0",
                    "to": "Height"
                }],
                "symbols": [
                    {
                        "line": [
                            ["-Width / 2 + Frame Width", "Wall Thickness / 2"],
                            ["-Width / 2 + Frame Width", "Wall Thickness / 2 + Width - 2 * Frame Width"]
                        ],
                        "subcategory": "Opening",
                        "visible": "Show Swing"
                    },
                    {
                        "arc": {
                            "centre": ["-Width / 2 + Frame Width", "Wall Thickness / 2"],
                            "radius": "Width - 2 * Frame Width",
                            "from": 0.0,
                            "to": 90.0
                        },
                        "subcategory": "Opening",
                        "visible": "Show Swing"
                    },
                    {
                        "dot": {
                            "centre": ["-Width / 2 + Frame Width", "Wall Thickness / 2"],
                            "radius": 20.0
                        },
                        "visible": "Show Swing"
                    }
                ]
            }
        },
        "elements": {
            "10": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "11": { "guid": "w1", "category": "wall", "type": "wt-200", "level": "lvl-1", "start": [0.0, 0.0], "end": [5000.0, 0.0], "height": 3000.0 },
            "12": { "guid": "d1", "category": "door", "family": "fam-door", "type": "ft-door", "host": "w1", "offset": 2000.0, "sill": 0.0 }
        }
    });

    // 1. Read BIMCraft -> IR v0.3: parametric and static symbols_2d preserve line, arc, dot, visible, subcategory.
    let ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    let fdef = &ir["family_definitions"][0];
    let param_syms = fdef["parametric"]["symbols_2d"].as_array().unwrap();
    let static_syms = fdef["symbols_2d"].as_array().unwrap();
    assert_eq!(param_syms.len(), 3);
    assert_eq!(static_syms.len(), 3);
    assert_eq!(param_syms[0]["visible"], "Show Swing");
    assert_eq!(param_syms[1]["type"], "arc");
    assert_eq!(param_syms[1]["visible"], "Show Swing");
    assert_eq!(param_syms[2]["type"], "dot");
    assert_eq!(static_syms[2]["type"], "dot");
    assert_eq!(static_syms[2]["radius"], 20.0);

    // 2. Write IR -> fresh .bimc: Family.symbols reconstructed with parametric expressions!
    let written = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    let fam_syms = written.project["families"]["Swing Door"]["symbols"]
        .as_array()
        .expect("Family.symbols must be reconstructed on bimcraft write");
    assert_eq!(fam_syms.len(), 3);
    assert_eq!(fam_syms[0]["line"][0][0], "-Width / 2 + Frame Width");
    assert_eq!(fam_syms[0]["subcategory"], "Opening");
    assert_eq!(fam_syms[0]["visible"], "Show Swing");
    assert_eq!(fam_syms[1]["arc"]["radius"], "Width - 2 * Frame Width");
    assert_eq!(fam_syms[1]["subcategory"], "Opening");
    assert_eq!(fam_syms[1]["visible"], "Show Swing");
    assert_eq!(fam_syms[2]["dot"]["radius"], 20.0);
    assert_eq!(fam_syms[2]["visible"], "Show Swing");

    // 3. Round-trip read of written .bimc reproduces the same parametric symbols_2d.
    let ir2 = convert_bimc_project(&written.project, None, None, "internal", None, false).unwrap();
    assert_eq!(
        ir2["family_definitions"][0]["parametric"]["symbols_2d"],
        ir["family_definitions"][0]["parametric"]["symbols_2d"]
    );

    // 4. --base merge when IR has NO symbols_2d preserves existing Family.symbols untouched!
    let mut base_with_text = project.clone();
    base_with_text["families"]["Swing Door"]["symbols"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "text": { "at": [0.0, 200.0], "height": 100.0, "value": "D" } }));
    let mut ir_no_syms = ir.clone();
    ir_no_syms["family_definitions"][0].as_object_mut().unwrap().remove("symbols_2d");
    ir_no_syms["family_definitions"][0]["parametric"].as_object_mut().unwrap().remove("symbols_2d");
    let merged = convert_ir_to_bimc_project_with_diagnostics(&ir_no_syms, Some(base_with_text.clone()), None).unwrap();
    assert_eq!(
        merged.project["families"]["Swing Door"]["symbols"],
        base_with_text["families"]["Swing Door"]["symbols"]
    );

    // 5. Fallback to static symbols_2d when parametric.symbols_2d is absent.
    let mut ir_static_only = ir.clone();
    ir_static_only["family_definitions"][0].as_object_mut().unwrap().remove("parametric");
    let static_written = convert_ir_to_bimc_project_with_diagnostics(&ir_static_only, None, None).unwrap();
    let static_fam_syms = static_written.project["families"]["Swing Door"]["symbols"]
        .as_array()
        .expect("static symbols_2d fallback must reconstruct Family.symbols");
    assert_eq!(static_fam_syms.len(), 3);
    assert_eq!(static_fam_syms[1]["arc"]["radius"], 800.0);
    assert_eq!(static_fam_syms[2]["dot"]["radius"], 20.0);
}

#[test]
fn p2_x1_opening_dims_priority_parsing_base_preservation_and_fallback_warn() {
    // 1. Fresh write without --base:
    //    - Window "0610 x 0610mm" -> 610 x 610 (not 1200 x 1500), no fallback warning
    //    - Door "0915 x 2134mm" -> 915 x 2134 (not 900 x 2100), no fallback warning
    //    - Imperial door `36" x 84"` -> 914.4 x 2133.6, no fallback warning
    //    - Window "0610 x 0610mm" with explicit Width/Height params -> params win (800 x 1200)
    //    - Door with explicit opening_dims_mm -> [1050, 2200] wins over type name
    //    - Unknown unparseable window "Custom Opaque" -> fallback 1200 x 1500 WITH BIMCRAFT_OPENING_DIMS_FALLBACK warn
    let ir = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "revit:opening-dims-test" },
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            {
                "sync_key": "wall/south",
                "kind": "wall",
                "level": "Level 1",
                "type_name": "Ext 200",
                "height": 3000.0,
                "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [12000.0, 0.0, 0.0] }
            },
            {
                "sync_key": "win/610",
                "kind": "family_instance",
                "category": "OST_Windows",
                "family_name": "Fixed Window",
                "type_name": "0610 x 0610mm",
                "host_sync_key": "wall/south",
                "level": "Level 1",
                "location": [1000.0, 0.0, 900.0],
                "sill_height": 900.0
            },
            {
                "sync_key": "door/915",
                "kind": "family_instance",
                "category": "OST_Doors",
                "family_name": "Single-Flush",
                "type_name": "0915 x 2134mm",
                "host_sync_key": "wall/south",
                "level": "Level 1",
                "location": [3000.0, 0.0, 0.0]
            },
            {
                "sync_key": "door/imp",
                "kind": "family_instance",
                "category": "OST_Doors",
                "family_name": "Single-Flush",
                "type_name": "36\" x 84\"",
                "host_sync_key": "wall/south",
                "level": "Level 1",
                "location": [5000.0, 0.0, 0.0]
            },
            {
                "sync_key": "win/param-wins",
                "kind": "family_instance",
                "category": "OST_Windows",
                "family_name": "Fixed Window",
                "type_name": "0610 x 0610mm Overridden",
                "host_sync_key": "wall/south",
                "level": "Level 1",
                "location": [7000.0, 0.0, 900.0],
                "sill_height": 900.0,
                "parameters": { "Width": 800.0, "Height": 1200.0 }
            },
            {
                "sync_key": "door/field-dims",
                "kind": "family_instance",
                "category": "OST_Doors",
                "family_name": "Single-Flush",
                "type_name": "Special Entry",
                "host_sync_key": "wall/south",
                "level": "Level 1",
                "location": [9000.0, 0.0, 0.0],
                "opening_dims_mm": [1050.0, 2200.0]
            },
            {
                "sync_key": "win/unknown",
                "kind": "family_instance",
                "category": "OST_Windows",
                "family_name": "Generic Window",
                "type_name": "Custom Opaque",
                "host_sync_key": "wall/south",
                "level": "Level 1",
                "location": [11000.0, 0.0, 900.0],
                "sill_height": 900.0
            }
        ]
    });

    let res = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    let win_types = res.project["types"]["window"].as_object().unwrap();
    let door_types = res.project["types"]["door"].as_object().unwrap();

    assert!((win_types["0610 x 0610mm"]["width"].as_f64().unwrap() - 610.0).abs() < 1e-6);
    assert!((win_types["0610 x 0610mm"]["height"].as_f64().unwrap() - 610.0).abs() < 1e-6);
    assert!((door_types["0915 x 2134mm"]["width"].as_f64().unwrap() - 915.0).abs() < 1e-6);
    assert!((door_types["0915 x 2134mm"]["height"].as_f64().unwrap() - 2134.0).abs() < 1e-6);
    assert!((door_types["36\" x 84\""]["width"].as_f64().unwrap() - 914.4).abs() < 0.1);
    assert!((door_types["36\" x 84\""]["height"].as_f64().unwrap() - 2133.6).abs() < 0.1);
    assert!((win_types["0610 x 0610mm Overridden"]["width"].as_f64().unwrap() - 800.0).abs() < 1e-6);
    assert!((win_types["0610 x 0610mm Overridden"]["height"].as_f64().unwrap() - 1200.0).abs() < 1e-6);
    assert!((door_types["Special Entry"]["width"].as_f64().unwrap() - 1050.0).abs() < 1e-6);
    assert!((door_types["Special Entry"]["height"].as_f64().unwrap() - 2200.0).abs() < 1e-6);
    assert!((win_types["Custom Opaque"]["width"].as_f64().unwrap() - 1200.0).abs() < 1e-6);
    assert!((win_types["Custom Opaque"]["height"].as_f64().unwrap() - 1500.0).abs() < 1e-6);

    let fallbacks: Vec<&Value> = res
        .diagnostics
        .iter()
        .filter(|d| d["code"] == "BIMCRAFT_OPENING_DIMS_FALLBACK")
        .collect();
    assert_eq!(fallbacks.len(), 1, "only the unparseable unknown type should warn");
    assert_eq!(fallbacks[0]["level"], "warn");
    assert_eq!(fallbacks[0]["metrics"]["sync_key"], "win/unknown");
    assert_eq!(fallbacks[0]["metrics"]["type_name"], "Custom Opaque");

    // 2. Patching an existing --base opening family preserves --base Width/Height with NO fallback warning
    let base = json!({
        "uid": 202601,
        "types": { "wall": { "Ext 200": { "thickness": 200.0 } } },
        "families": {
            "Studio Door": {
                "category": "door",
                "parameters": [
                    { "name": "Width", "kind": "length", "value": 850.0 },
                    { "name": "Height", "kind": "length", "value": 2050.0 }
                ],
                "types": { "Custom Flush": { "Width": 850.0, "Height": 2050.0 } },
                "forms": []
            }
        },
        "library": {
            "1": { "kind": "type:wall", "name": "Ext 200", "guid": "wt-200" },
            "2": { "kind": "family", "name": "Studio Door", "guid": "fam-studio-door" },
            "3": { "kind": "family-type", "name": "Studio Door: Custom Flush", "guid": "ft-studio-flush" },
            "4": { "kind": "parameter", "name": "bimmux_sync_key", "guid": "p-sk" }
        },
        "parameters": {
            "bimmux_sync_key": { "kind": "text", "scope": "instance", "categories": ["wall", "door"] }
        },
        "elements": {
            "10": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "11": {
                "guid": "w-1", "category": "wall", "type": "wt-200", "level": "lvl-1",
                "start": [0.0, 0.0], "end": [5000.0, 0.0], "height": 3000.0,
                "params": { "p-sk": "wall/1" }
            },
            "12": {
                "guid": "d-1", "category": "door", "family": "fam-studio-door", "type": "ft-studio-flush",
                "host": "w-1", "offset": 2000.0, "sill": 0.0,
                "params": { "p-sk": "door/base-1" }
            }
        }
    });
    let ir_patch = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "revit:base-dims" },
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            {
                "sync_key": "wall/1", "kind": "wall", "level": "Level 1", "type_name": "Ext 200",
                "height": 3000.0,
                "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [5000.0, 0.0, 0.0] }
            },
            {
                "sync_key": "door/base-1",
                "kind": "family_instance",
                "category": "OST_Doors",
                "family_name": "Studio Door",
                "type_name": "Custom Flush",
                "host_sync_key": "wall/1",
                "level": "Level 1",
                "location": [2500.0, 0.0, 0.0]
            }
        ]
    });
    let patched = convert_ir_to_bimc_project_with_diagnostics(&ir_patch, Some(base), None).unwrap();
    assert!(
        !patched.diagnostics.iter().any(|d| d["code"] == "BIMCRAFT_OPENING_DIMS_FALLBACK"),
        "existing --base family Width/Height must satisfy opening dims without fallback warning"
    );
    let fam_ty = &patched.project["families"]["Studio Door"]["types"]["Custom Flush"];
    assert!((fam_ty["Width"].as_f64().unwrap() - 850.0).abs() < 1e-6);
    assert!((fam_ty["Height"].as_f64().unwrap() - 2050.0).abs() < 1e-6);
}

#[test]
fn p1_door_hinge_side_consistent_across_all_four_wall_directions_and_roundtrip() {
    // 4 walls along +X (south), -X (north), +Y (east), -Y (west), each with 2 doors:
    //   flip_hand = false -> BIMCraft hinge at start jamb (-u) -> IR hand = -u
    //   flip_hand = true  -> BIMCraft hinge at end jamb (+u)   -> IR hand = +u
    let walls = [
        ("south", [0.0, 0.0], [6000.0, 0.0], [1.0, 0.0]),
        ("north", [6000.0, 6000.0], [0.0, 6000.0], [-1.0, 0.0]),
        ("east", [6000.0, 0.0], [6000.0, 6000.0], [0.0, 1.0]),
        ("west", [0.0, 6000.0], [0.0, 0.0], [0.0, -1.0]),
    ];

    let mut elements = Map::new();
    elements.insert(
        "1".to_string(),
        json!({ "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 }),
    );
    let mut id_counter = 10u64;
    for (name, s, e, _u) in walls {
        let wg = format!("wall-{name}");
        elements.insert(
            id_counter.to_string(),
            json!({
                "guid": wg, "category": "wall", "type": "wt-200", "level": "lvl-1",
                "start": s, "end": e, "height": 3000.0
            }),
        );
        id_counter += 1;
        for (flip_hand, off) in [(false, 2000.0), (true, 4000.0)] {
            let dg = format!("door-{name}-{}", if flip_hand { "end" } else { "start" });
            elements.insert(
                id_counter.to_string(),
                json!({
                    "guid": dg, "category": "door", "type": "dt-900", "host": wg,
                    "offset": off, "sill": 0.0, "flip_facing": false, "flip_hand": flip_hand
                }),
            );
            id_counter += 1;
        }
    }

    let project = json!({
        "uid": 202602,
        "types": {
            "wall": { "Ext 200": { "thickness": 200.0 } },
            "door": { "0915 x 2134mm": { "width": 915.0, "height": 2134.0, "sill": 0.0 } }
        },
        "library": {
            "1": { "kind": "type:wall", "name": "Ext 200", "guid": "wt-200" },
            "2": { "kind": "type:door", "name": "0915 x 2134mm", "guid": "dt-900" }
        },
        "elements": elements
    });

    // 1. bimcraft read -> ARC-248: unmirrored doors emit right-handed `hand = [facing_y, -facing_x, 0]`
    //    aligned with `facing` (`hand x facing = +Z`, so Revit places them unmirrored), while preserving
    //    BIMCraft hinge side in `extensions.hinge_side` ("start" / "end") and `extensions.bimcraft_flip_hand`.
    let ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    let ir_elems = ir["elements"].as_array().unwrap();
    for (name, _s, _e, u) in walls {
        for (flip_hand, tag) in [(false, "start"), (true, "end")] {
            let guid = format!("door-{name}-{tag}");
            let d = ir_elems
                .iter()
                .find(|el| el["extensions"]["bimcraft_guid"] == guid)
                .expect("door exported");
            let facing = d["facing"].as_array().unwrap();
            let fx = facing[0].as_f64().unwrap();
            let fy = facing[1].as_f64().unwrap();
            let hand = d["hand"].as_array().unwrap();
            let hx = hand[0].as_f64().unwrap();
            let hy = hand[1].as_f64().unwrap();
            assert!(
                (hx - fy).abs() < 1e-6 && (hy - (-fx)).abs() < 1e-6,
                "wall={name} flip_hand={flip_hand}: expected right-handed hand=[{fy}, {}], got [{hx}, {hy}]",
                -fx
            );
            assert!(
                (hx - u[0]).abs() < 1e-6 && (hy - u[1]).abs() < 1e-6,
                "wall={name} flip_hand={flip_hand}: unflipped facing must align hand with +u=[{}, {}], got [{hx}, {hy}]",
                u[0],
                u[1]
            );
            assert!(
                hx * fy - hy * fx > 0.99,
                "wall={name} flip_hand={flip_hand}: (hand, facing) must be right-handed"
            );
            assert_eq!(d.get("mirrored"), None, "unmirrored door must not set mirrored: true");
            assert_eq!(d["extensions"]["hinge_side"], json!(tag));
            assert_eq!(d["extensions"]["bimcraft_flip_hand"], json!(flip_hand));
        }
    }

    // 2. bimcraft write (fresh, no --base) -> verify every door recovers exact `flip_hand`
    let written = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    let w_elems = written.project["elements"].as_object().unwrap();
    for (name, _s, _e, _u) in walls {
        for (flip_hand, tag) in [(false, "start"), (true, "end")] {
            let guid = format!("door-{name}-{tag}");
            let d = w_elems
                .values()
                .find(|el| el["guid"] == guid)
                .expect("door written");
            assert_eq!(
                d["flip_hand"],
                json!(flip_hand),
                "round-trip mismatch on wall={name} tag={tag}"
            );
        }
    }

    // 3. Direct Revit-pulled door check: south wall (start=[0,0] -> end=[6000,0], u=[1,0]),
    //    Revit M_Single-Flush with hand=[1,0,0] hinges at EAST jamb (+u = s1) -> flip_hand=true!
    //    And optional extensions.hinge_side="start" explicitly overrides hand to flip_hand=false.
    let revit_ir = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "revit:hinge-test" },
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            {
                "sync_key": "wall/south", "kind": "wall", "level": "Level 1", "type_name": "Ext 200",
                "height": 3000.0,
                "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [6000.0, 0.0, 0.0] }
            },
            {
                "sync_key": "door/east-hinge",
                "kind": "family_instance",
                "category": "OST_Doors",
                "family_name": "Single-Flush",
                "type_name": "0915 x 2134mm",
                "host_sync_key": "wall/south",
                "level": "Level 1",
                "location": [2000.0, 0.0, 0.0],
                "facing": [0.0, 1.0, 0.0],
                "hand": [1.0, 0.0, 0.0]
            },
            {
                "sync_key": "door/override-start",
                "kind": "family_instance",
                "category": "OST_Doors",
                "family_name": "Single-Flush",
                "type_name": "0915 x 2134mm",
                "host_sync_key": "wall/south",
                "level": "Level 1",
                "location": [4000.0, 0.0, 0.0],
                "facing": [0.0, 1.0, 0.0],
                "hand": [1.0, 0.0, 0.0],
                "extensions": { "hinge_side": "start" }
            }
        ]
    });
    let revit_written = convert_ir_to_bimc_project_with_diagnostics(&revit_ir, None, None).unwrap();
    let rw_elems = revit_written.project["elements"].as_object().unwrap();
    let d_east = rw_elems
        .values()
        .find(|el| {
            el["category"] == "door"
                && (el["offset"].as_f64().unwrap() - 2000.0).abs() < 1.0
        })
        .unwrap();
    assert_eq!(
        d_east["flip_hand"], true,
        "Revit south-wall hand=[1,0,0] hinges at east jamb (+u = s1) -> flip_hand=true"
    );
    let d_override = rw_elems
        .values()
        .find(|el| {
            el["category"] == "door"
                && (el["offset"].as_f64().unwrap() - 4000.0).abs() < 1.0
        })
        .unwrap();
    assert_eq!(
        d_override["flip_hand"], false,
        "extensions.hinge_side='start' must override hand to flip_hand=false"
    );
}

#[test]
fn pr50_review_base_type_change_and_zero_inch_imperial_type_names() {
    // Finding 1: Changing an existing --base opening's type_name ("1200 x 1500mm" -> "0610 x 0610mm")
    // must NOT copy the old type's 1200x1500 dimensions into the new type, and switching to another
    // existing --base type ("Custom Narrow" 500x1100) must read that target type's dims.
    let base = json!({
        "uid": 202650,
        "types": {
            "wall": { "Ext 200": { "thickness": 200.0 } },
            "window": {
                "1200 x 1500mm": { "width": 1200.0, "height": 1500.0, "sill": 900.0 },
                "Custom Narrow": { "width": 500.0, "height": 1100.0, "sill": 1000.0 }
            }
        },
        "library": {
            "1": { "kind": "type:wall", "name": "Ext 200", "guid": "wt-200" },
            "2": { "kind": "type:window", "name": "1200 x 1500mm", "guid": "wint-1200" },
            "3": { "kind": "type:window", "name": "Custom Narrow", "guid": "wint-narrow" },
            "4": { "kind": "parameter", "name": "bimmux_sync_key", "guid": "p-sk" }
        },
        "parameters": {
            "bimmux_sync_key": { "kind": "text", "scope": "instance", "categories": ["wall", "window", "door"] }
        },
        "elements": {
            "10": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "11": {
                "guid": "w-1", "category": "wall", "type": "wt-200", "level": "lvl-1",
                "start": [0.0, 0.0], "end": [12000.0, 0.0], "height": 3000.0,
                "params": { "p-sk": "wall/1" }
            },
            "12": {
                "guid": "win-1", "category": "window", "type": "wint-1200",
                "host": "w-1", "offset": 2000.0, "sill": 900.0,
                "params": { "p-sk": "win/retype-new" }
            },
            "13": {
                "guid": "win-2", "category": "window", "type": "wint-1200",
                "host": "w-1", "offset": 5000.0, "sill": 900.0,
                "params": { "p-sk": "win/retype-existing" }
            }
        }
    });

    // Finding 2: Imperial feet-inches with 0" (e.g. "3'-0\" x 7'-0\"", "3'-0\" x 6'-8\"", "2'-0\" x 4'-0\"")
    let ir = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "revit:pr50-review" },
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            {
                "sync_key": "wall/1", "kind": "wall", "level": "Level 1", "type_name": "Ext 200",
                "height": 3000.0,
                "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [12000.0, 0.0, 0.0] }
            },
            {
                "sync_key": "win/retype-new",
                "kind": "family_instance",
                "category": "OST_Windows",
                "family_name": "Fixed Window",
                "type_name": "0610 x 0610mm",
                "host_sync_key": "wall/1",
                "level": "Level 1",
                "location": [2000.0, 0.0, 900.0],
                "sill_height": 900.0
            },
            {
                "sync_key": "win/retype-existing",
                "kind": "family_instance",
                "category": "OST_Windows",
                "family_name": "Fixed Window",
                "type_name": "Custom Narrow",
                "host_sync_key": "wall/1",
                "level": "Level 1",
                "location": [5000.0, 0.0, 1000.0],
                "sill_height": 1000.0
            },
            {
                "sync_key": "door/ft-in-zero-1",
                "kind": "family_instance",
                "category": "OST_Doors",
                "family_name": "Single-Flush",
                "type_name": "3'-0\" x 7'-0\"",
                "host_sync_key": "wall/1",
                "level": "Level 1",
                "location": [7500.0, 0.0, 0.0]
            },
            {
                "sync_key": "door/ft-in-zero-2",
                "kind": "family_instance",
                "category": "OST_Doors",
                "family_name": "Single-Flush",
                "type_name": "3'-0\" x 6'-8\"",
                "host_sync_key": "wall/1",
                "level": "Level 1",
                "location": [9500.0, 0.0, 0.0]
            },
            {
                "sync_key": "win/ft-in-zero-3",
                "kind": "family_instance",
                "category": "OST_Windows",
                "family_name": "Fixed Window",
                "type_name": "2'-0\" x 4'-0\"",
                "host_sync_key": "wall/1",
                "level": "Level 1",
                "location": [11000.0, 0.0, 900.0],
                "sill_height": 900.0
            }
        ]
    });

    let res = convert_ir_to_bimc_project_with_diagnostics(&ir, Some(base), None).unwrap();
    let win_types = res.project["types"]["window"].as_object().unwrap();
    let door_types = res.project["types"]["door"].as_object().unwrap();

    // Finding 1 assertions
    assert!((win_types["0610 x 0610mm"]["width"].as_f64().unwrap() - 610.0).abs() < 1e-6);
    assert!((win_types["0610 x 0610mm"]["height"].as_f64().unwrap() - 610.0).abs() < 1e-6);
    assert!((win_types["Custom Narrow"]["width"].as_f64().unwrap() - 500.0).abs() < 1e-6);
    assert!((win_types["Custom Narrow"]["height"].as_f64().unwrap() - 1100.0).abs() < 1e-6);

    // Finding 2 assertions
    assert!((door_types["3'-0\" x 7'-0\""]["width"].as_f64().unwrap() - 914.4).abs() < 0.1);
    assert!((door_types["3'-0\" x 7'-0\""]["height"].as_f64().unwrap() - 2133.6).abs() < 0.1);
    assert!((door_types["3'-0\" x 6'-8\""]["width"].as_f64().unwrap() - 914.4).abs() < 0.1);
    assert!((door_types["3'-0\" x 6'-8\""]["height"].as_f64().unwrap() - 2032.0).abs() < 0.1);
    assert!((win_types["2'-0\" x 4'-0\""]["width"].as_f64().unwrap() - 609.6).abs() < 0.1);
    assert!((win_types["2'-0\" x 4'-0\""]["height"].as_f64().unwrap() - 1219.2).abs() < 0.1);

    assert!(
        !res.diagnostics.iter().any(|d| d["code"] == "BIMCRAFT_OPENING_DIMS_FALLBACK"),
        "none of the valid retyped or imperial 0\" openings should emit fallback warning: {:?}",
        res.diagnostics
    );
    // Top-level zero dimension must still be rejected
    assert_eq!(parse_opening_dims_from_type_name("0 x 2100"), None);
}

#[test]
fn localized_revit_doors_and_windows_write_as_native_openings_without_base() {
    // Regression test for localized Russian (and other non-English) Revit round-trip without --base:
    // 1. `revit.category` ("Двери"/"Окна"/"Türen") must NOT shadow top-level BuiltInCategory
    //    (`OST_Doors`/`OST_Windows`).
    // 2. Localized-only capitalized Cyrillic `revit.category` ("Двери"/"Окна") must match via
    //    Unicode `.to_lowercase()`, writing native BIMCraft "door"/"window" (NOT "component"),
    //    while preserving opening dimensions and `flip_hand`.
    let ir = json!({
        "schema_version": "0.4",
        "units": "mm",
        "source": { "id": "revit:ru-localized-openings" },
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Уровень 1", "elevation": 0.0 },
            {
                "sync_key": "wall/south",
                "kind": "wall",
                "level": "Уровень 1",
                "type_name": "Стена 200",
                "height": 3000.0,
                "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [12000.0, 0.0, 0.0] }
            },
            {
                // Both language-invariant BuiltInCategory and localized Russian revit.category
                "sync_key": "door/ru-both",
                "kind": "family_instance",
                "category": "OST_Doors",
                "revit": { "category": "Двери", "unique_id": "ru-door-1" },
                "family_name": "Дверь однопольная",
                "type_name": "0900 x 2100 мм",
                "host_sync_key": "wall/south",
                "level": "Уровень 1",
                "location": [2000.0, 0.0, 0.0],
                "facing": [0.0, 1.0, 0.0],
                "hand": [1.0, 0.0, 0.0],
                "parameters": { "Ширина": 910.0, "Высота": 2110.0 }
            },
            {
                // Both language-invariant BuiltInCategory and localized Russian revit.category
                "sync_key": "win/ru-both",
                "kind": "family_instance",
                "category": "OST_Windows",
                "revit": { "category": "Окна", "unique_id": "ru-win-1" },
                "family_name": "Окно глухое",
                "type_name": "1200 x 1500 мм",
                "host_sync_key": "wall/south",
                "level": "Уровень 1",
                "location": [4500.0, 0.0, 880.0],
                "sill_height": 880.0,
                "facing": [0.0, 1.0, 0.0],
                "hand": [-1.0, 0.0, 0.0],
                "parameters": { "Ширина": 1220.0, "Высота": 1520.0, "Высота нижнего бруса": 880.0 }
            },
            {
                // Localized-only capitalized Cyrillic revit.category (no top-level category)
                "sync_key": "door/ru-only",
                "kind": "family_instance",
                "revit": { "category": "Двери", "unique_id": "ru-door-2" },
                "family_name": "Дверь входная",
                "type_name": "1000 x 2200 мм",
                "host_sync_key": "wall/south",
                "level": "Уровень 1",
                "location": [7000.0, 0.0, 0.0],
                "facing": [0.0, 1.0, 0.0],
                "hand": [-1.0, 0.0, 0.0]
            },
            {
                // Localized-only capitalized Cyrillic revit.category (no top-level category)
                "sync_key": "win/ru-only",
                "kind": "family_instance",
                "revit": { "category": "Окна", "unique_id": "ru-win-2" },
                "family_name": "Окно поворотное",
                "type_name": "1400 x 1600 мм",
                "host_sync_key": "wall/south",
                "level": "Уровень 1",
                "location": [9000.0, 0.0, 850.0],
                "sill_height": 850.0,
                "facing": [0.0, 1.0, 0.0],
                "hand": [1.0, 0.0, 0.0]
            },
            {
                // Non-English/non-Russian locale with language-invariant OST_Doors
                "sync_key": "door/de-both",
                "kind": "family_instance",
                "category": "OST_Doors",
                "revit": { "category": "Türen", "unique_id": "de-door-1" },
                "family_name": "Einzeltür",
                "type_name": "0850 x 2050 mm",
                "host_sync_key": "wall/south",
                "level": "Уровень 1",
                "location": [10800.0, 0.0, 0.0],
                "facing": [0.0, 1.0, 0.0],
                "hand": [1.0, 0.0, 0.0]
            }
        ]
    });

    let res = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    let elems = res.project["elements"].as_object().unwrap();

    // None of the five hosted openings may fall back to "component"
    assert!(
        !elems.values().any(|el| el["category"] == "component"),
        "localized doors/windows must not be written as components: {elems:#?}"
    );

    let find_at_offset = |want_offset: f64| -> &Value {
        elems
            .values()
            .find(|el| {
                el.get("offset")
                    .and_then(Value::as_f64)
                    .is_some_and(|off| (off - want_offset).abs() < 1.0)
            })
            .unwrap_or_else(|| panic!("missing opening at offset {want_offset}"))
    };

    let d_ru_both = find_at_offset(2000.0);
    assert_eq!(d_ru_both["category"], "door");
    assert_eq!(d_ru_both["flip_hand"], true);

    let w_ru_both = find_at_offset(4500.0);
    assert_eq!(w_ru_both["category"], "window");
    assert_eq!(w_ru_both["flip_hand"], false);
    assert!((w_ru_both["sill"].as_f64().unwrap() - 880.0).abs() < 1e-6);

    let d_ru_only = find_at_offset(7000.0);
    assert_eq!(d_ru_only["category"], "door");
    assert_eq!(d_ru_only["flip_hand"], false);

    let w_ru_only = find_at_offset(9000.0);
    assert_eq!(w_ru_only["category"], "window");
    assert_eq!(w_ru_only["flip_hand"], true);
    assert!((w_ru_only["sill"].as_f64().unwrap() - 850.0).abs() < 1e-6);

    let d_de_both = find_at_offset(10800.0);
    assert_eq!(d_de_both["category"], "door");
    assert_eq!(d_de_both["flip_hand"], true);

    // Dimensions are preserved in BIMCraft opening types
    let door_types = res.project["types"]["door"].as_object().unwrap();
    let win_types = res.project["types"]["window"].as_object().unwrap();

    assert!((door_types["0900 x 2100 мм"]["width"].as_f64().unwrap() - 910.0).abs() < 1e-6);
    assert!((door_types["0900 x 2100 мм"]["height"].as_f64().unwrap() - 2110.0).abs() < 1e-6);
    assert!((door_types["1000 x 2200 мм"]["width"].as_f64().unwrap() - 1000.0).abs() < 1e-6);
    assert!((door_types["1000 x 2200 мм"]["height"].as_f64().unwrap() - 2200.0).abs() < 1e-6);
    assert!((door_types["0850 x 2050 mm"]["width"].as_f64().unwrap() - 850.0).abs() < 1e-6);
    assert!((door_types["0850 x 2050 mm"]["height"].as_f64().unwrap() - 2050.0).abs() < 1e-6);

    assert!((win_types["1200 x 1500 мм"]["width"].as_f64().unwrap() - 1220.0).abs() < 1e-6);
    assert!((win_types["1200 x 1500 мм"]["height"].as_f64().unwrap() - 1520.0).abs() < 1e-6);
    assert!((win_types["1200 x 1500 мм"]["sill"].as_f64().unwrap() - 880.0).abs() < 1e-6);
    assert!((win_types["1400 x 1600 мм"]["width"].as_f64().unwrap() - 1400.0).abs() < 1e-6);
    assert!((win_types["1400 x 1600 мм"]["height"].as_f64().unwrap() - 1600.0).abs() < 1e-6);

    assert!(
        !res.diagnostics
            .iter()
            .any(|d| d["code"] == "BIMCRAFT_OPENING_DIMS_FALLBACK"),
        "unexpected opening dims fallback warning: {:?}",
        res.diagnostics
    );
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

    // None of the unsupported walls should carry an invalid IR profile
    for el in ir["elements"].as_array().unwrap() {
        if el["kind"] == "wall" {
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
    assert_eq!(warns.len(), 5, "expected 5 profile warnings: {warns:#?}");

    for expected_sk in [
        "wall/multi_loop_hole",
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
    let multi_warn = warns
        .iter()
        .find(|d| d["metrics"]["sync_key"] == "wall/multi_loop_hole")
        .unwrap();
    assert_eq!(multi_warn["metrics"]["loop_count"], 2);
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
    assert_eq!(warns.len(), 4, "expected 4 roof warnings: {warns:#?}");
    assert!(warns.iter().any(|d| d["reason"].as_str().is_some_and(|r| r.contains("non-rectangular"))));
    assert!(warns.iter().any(|d| d["reason"].as_str().is_some_and(|r| r.contains("plate_offsets"))));
    assert!(warns.iter().any(|d| d["reason"].as_str().is_some_and(|r| r.contains("courtyards"))));
    assert!(warns.iter().any(|d| d["reason"].as_str().is_some_and(|r| r.contains("extrusion"))));
    for w in &warns {
        assert!(w["sync_key"].as_str().is_some_and(|s| !s.is_empty()));
        assert_eq!(w["metrics"]["sync_key"], w["sync_key"]);
    }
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
fn arc236_mirrored_unhosted_component_matches_bimcraft_across_all_angles_and_round_trips() {
    // Asymmetric L-shaped component family (distinct X and Y extents and off-axis centroid)
    // so any 180-deg error or wrong reflection axis shows up immediately in bbox & corners.
    let local_l_pts: &[[f64; 2]] = &[
        [0.0, 0.0],
        [600.0, 0.0],
        [600.0, 150.0],
        [200.0, 150.0],
        [200.0, 400.0],
        [0.0, 400.0],
    ];
    let height_mm = 300.0;
    let sketch_segs: Vec<Value> = (0..local_l_pts.len())
        .map(|i| {
            let a = local_l_pts[i];
            let b = local_l_pts[(i + 1) % local_l_pts.len()];
            json!({ "start": [a[0], a[1]], "end": [b[0], b[1]] })
        })
        .collect();

    let mut elements = Map::new();
    elements.insert(
        "10".to_string(),
        json!({ "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 }),
    );

    let angles = [0.0_f64, 90.0, 180.0, 270.0];
    let mut cases: Vec<(String, [f64; 2], f64, bool)> = Vec::new();
    let mut elem_id = 100u32;
    for (ai, &angle) in angles.iter().enumerate() {
        for &mirrored in &[false, true] {
            let guid = format!("comp-a{}-m{}", angle as i32, if mirrored { 1 } else { 0 });
            let at = [
                (ai as f64) * 2000.0,
                if mirrored { 2000.0 } else { 0.0 },
            ];
            let mut rec = json!({
                "guid": guid,
                "category": "component",
                "family": "fam-l",
                "type": "ft-l",
                "level": "lvl-1",
                "at": [at[0], at[1]],
                "angle": angle,
            });
            if mirrored {
                rec["mirrored"] = json!(true);
            }
            elements.insert(elem_id.to_string(), rec);
            elem_id += 1;
            cases.push((guid, at, angle, mirrored));
        }
    }

    let project = json!({
        "format": 22,
        "name": "Mirrored Component Parity",
        "uid": 23601,
        "next_id": 200,
        "units": "mm",
        "materials": {},
        "library": {
            "1": { "kind": "family", "name": "AsymL", "guid": "fam-l" },
            "2": { "kind": "family-type", "name": "AsymL: TypeA", "guid": "ft-l" }
        },
        "families": {
            "AsymL": {
                "category": "generic",
                "types": { "TypeA": {} },
                "forms": [{
                    "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                    "sketch": sketch_segs,
                    "from": 0.0,
                    "to": height_mm
                }]
            }
        },
        "elements": Value::Object(elements),
    });

    let ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    let mut level_z = HashMap::new();
    level_z.insert("level 1".to_string(), 0.0);
    let ctx = bimmux_geom::IrV03Context::from_doc(&ir, 1.0, &level_z);
    let ir_elems = ir["elements"].as_array().unwrap();

    // Exact expected volume of the L-shape: (600*150 + 200*250) * 300 = 140_000 * 300 = 42_000_000 mm^3
    let expected_vol = 42_000_000.0_f64;

    for (guid, at, angle, mirrored) in &cases {
        let ir_el = ir_elems
            .iter()
            .find(|e| e["extensions"]["bimcraft_guid"].as_str() == Some(guid.as_str()))
            .unwrap_or_else(|| panic!("missing IR element for {guid}"));

        let expected_ir_rot = if *mirrored {
            (angle + 180.0).rem_euclid(360.0)
        } else {
            *angle
        };
        let actual_ir_rot = ir_el["rotation_deg"].as_f64().unwrap();
        assert!(
            (actual_ir_rot - expected_ir_rot).abs() < 1e-6,
            "guid={guid} angle={angle} mirrored={mirrored}: expected IR rotation_deg={expected_ir_rot}, got {actual_ir_rot}"
        );
        assert_eq!(
            ir_el.get("mirrored").and_then(Value::as_bool).unwrap_or(false),
            *mirrored
        );

        let parts = bimmux_geom::build_family_instance_v03_parts(
            ir_el,
            &ctx,
            1.0,
            0.0,
            [0.8, 0.8, 0.8, 1.0],
        );
        assert!(!parts.is_empty(), "bimmux-geom produced no parts for {guid}");

        // Compute world bbox, vertex list, and total signed volume from bimmux-geom output
        let mut actual_min = [f64::INFINITY; 3];
        let mut actual_max = [f64::NEG_INFINITY; 3];
        let mut all_verts: Vec<[f64; 3]> = Vec::new();
        let mut total_signed_vol = 0.0_f64;
        for ((vs, ts), _, _) in &parts {
            for &v in vs {
                for k in 0..3 {
                    actual_min[k] = actual_min[k].min(v[k]);
                    actual_max[k] = actual_max[k].max(v[k]);
                }
                all_verts.push(v);
            }
            for &[a, b, c] in ts {
                let p0 = vs[a as usize];
                let p1 = vs[b as usize];
                let p2 = vs[c as usize];
                let cross = [
                    p1[1] * p2[2] - p1[2] * p2[1],
                    p1[2] * p2[0] - p1[0] * p2[2],
                    p1[0] * p2[1] - p1[1] * p2[0],
                ];
                total_signed_vol += (p0[0] * cross[0] + p0[1] * cross[1] + p0[2] * cross[2]) / 6.0;
            }
        }
        assert!(
            (total_signed_vol - expected_vol).abs() < 10.0,
            "guid={guid} expected positive signed volume {expected_vol}, got {total_signed_vol}"
        );

        // Compute exact expected BIMCraft world points: at + Rot(angle) * (x, mirrored ? -y : y, z)
        let (sa, ca) = angle.to_radians().sin_cos();
        let mut exp_min = [f64::INFINITY; 3];
        let mut exp_max = [f64::NEG_INFINITY; 3];
        for &[lx, ly] in local_l_pts {
            let my = if *mirrored { -ly } else { ly };
            let wx = at[0] + lx * ca - my * sa;
            let wy = at[1] + lx * sa + my * ca;
            for &wz in &[0.0_f64, height_mm] {
                let exp_pt = [wx, wy, wz];
                for k in 0..3 {
                    exp_min[k] = exp_min[k].min(exp_pt[k]);
                    exp_max[k] = exp_max[k].max(exp_pt[k]);
                }
                let found = all_verts.iter().any(|v| {
                    (v[0] - exp_pt[0]).abs() < 1e-3
                        && (v[1] - exp_pt[1]).abs() < 1e-3
                        && (v[2] - exp_pt[2]).abs() < 1e-3
                });
                assert!(
                    found,
                    "guid={guid} angle={angle} mirrored={mirrored}: expected BIMCraft corner {exp_pt:?} not found in bimmux-geom vertices {all_verts:?}"
                );
            }
        }
        for k in 0..3 {
            assert!(
                (actual_min[k] - exp_min[k]).abs() < 1e-3 && (actual_max[k] - exp_max[k]).abs() < 1e-3,
                "guid={guid} axis {k}: expected bbox [{}, {}], got [{}, {}]",
                exp_min[k],
                exp_max[k],
                actual_min[k],
                actual_max[k]
            );
        }
    }

    // Round-trip write IR -> .bimc and confirm exact `angle` and `mirrored` survive for all 8 cases!
    let written = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    let wb_elems = written.project["elements"].as_object().unwrap();
    for (guid, _at, angle, mirrored) in &cases {
        let ir_el = ir_elems
            .iter()
            .find(|e| e["extensions"]["bimcraft_guid"].as_str() == Some(guid.as_str()))
            .unwrap();
        let sk = ir_el["sync_key"].as_str().unwrap();
        let wb_el = wb_elems
            .values()
            .find(|e| e["params"]["bimmux_sync_key"].as_str() == Some(sk))
            .unwrap_or_else(|| panic!("missing written-back component for {sk}"));
        let wb_angle = wb_el["angle"].as_f64().unwrap_or(0.0);
        assert!(
            (wb_angle - angle).abs() < 1e-6,
            "round-trip guid={guid} mirrored={mirrored}: expected angle={angle}, got {wb_angle}"
        );
        assert_eq!(
            wb_el.get("mirrored").and_then(Value::as_bool).unwrap_or(false),
            *mirrored,
            "round-trip guid={guid} mirrored mismatch"
        );
    }

    // Also verify writing an IR unhosted mirrored instance with omitted rotation_deg (implicit 0)
    // writes BIMCraft angle = 180.0 so BIMCraft reproduces MirrorX.
    let ir_implicit_zero = json!({
        "schema_version": "0.3",
        "units": "mm",
        "source": { "id": "test:implicit-zero" },
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            {
                "sync_key": "comp/mirrored_zero",
                "kind": "family_instance",
                "family_name": "AsymL",
                "type_name": "TypeA",
                "level": "Level 1",
                "location": [1000.0, 500.0, 0.0],
                "mirrored": true
            }
        ]
    });
    let wb_zero = convert_ir_to_bimc_project_with_diagnostics(&ir_implicit_zero, None, None).unwrap();
    let comp_zero = wb_zero.project["elements"]
        .as_object()
        .unwrap()
        .values()
        .find(|e| e["category"] == "component")
        .expect("written component");
    assert_eq!(comp_zero["mirrored"], json!(true));
    assert!((comp_zero["angle"].as_f64().unwrap() - 180.0).abs() < 1e-6);
}

#[test]
fn arc228_family_sketch_sub_1mm_edges_cleaned_and_preserve_parametric_volume() {
    // Three wedge families (base 1000 mm x height 500 mm, extruded 400 mm -> exact vol 100_000_000 mm^3),
    // each with a 0.3 mm short edge in a different position:
    //   1) WedgeStart: extra vertex 0.3 mm from corner on first edge
    //   2) WedgeWrap:  0.3 mm closing wrap-around edge at end of sketch
    //   3) WedgeBevel: non-collinear 0.3 mm micro-bevel at a corner
    let project = json!({
        "format": 22,
        "name": "Short Edge Family Sketch Cleanup",
        "uid": 22801,
        "next_id": 100,
        "units": "mm",
        "materials": {},
        "library": {
            "1": { "kind": "family", "name": "WedgeStart", "guid": "f-ws" },
            "2": { "kind": "family-type", "name": "WedgeStart: A", "guid": "ft-ws" },
            "3": { "kind": "family", "name": "WedgeWrap", "guid": "f-ww" },
            "4": { "kind": "family-type", "name": "WedgeWrap: A", "guid": "ft-ww" },
            "5": { "kind": "family", "name": "WedgeBevel", "guid": "f-wb" },
            "6": { "kind": "family-type", "name": "WedgeBevel: A", "guid": "ft-wb" }
        },
        "families": {
            "WedgeStart": {
                "category": "generic",
                "types": { "A": {} },
                "forms": [{
                    "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                    "sketch": [
                        { "start": [0.0, 0.0], "end": [0.3, 0.0] },
                        { "start": [0.3, 0.0], "end": [1000.0, 0.0] },
                        { "start": [1000.0, 0.0], "end": [0.0, 500.0] },
                        { "start": [0.0, 500.0], "end": [0.0, 0.0] }
                    ],
                    "from": 0.0,
                    "to": 400.0
                }]
            },
            "WedgeWrap": {
                "category": "generic",
                "types": { "A": {} },
                "forms": [{
                    "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                    "sketch": [
                        { "start": [0.3, 0.0], "end": [1000.0, 0.0] },
                        { "start": [1000.0, 0.0], "end": [0.0, 500.0] },
                        { "start": [0.0, 500.0], "end": [0.0, 0.0] },
                        { "start": [0.0, 0.0], "end": [0.3, 0.0] }
                    ],
                    "from": 0.0,
                    "to": 400.0
                }]
            },
            "WedgeBevel": {
                "category": "generic",
                "types": { "A": {} },
                "forms": [{
                    "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                    "sketch": [
                        { "start": [0.0, 0.0], "end": [1000.0, 0.0] },
                        { "start": [1000.0, 0.0], "end": [1000.0, 0.3] },
                        { "start": [1000.0, 0.3], "end": [0.0, 500.0] },
                        { "start": [0.0, 500.0], "end": [0.0, 0.0] }
                    ],
                    "from": 0.0,
                    "to": 400.0
                }]
            }
        },
        "elements": {
            "10": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "11": { "guid": "c-ws", "category": "component", "family": "f-ws", "type": "ft-ws", "level": "lvl-1", "at": [0.0, 0.0] },
            "12": { "guid": "c-ww", "category": "component", "family": "f-ww", "type": "ft-ww", "level": "lvl-1", "at": [2000.0, 0.0] },
            "13": { "guid": "c-wb", "category": "component", "family": "f-wb", "type": "ft-wb", "level": "lvl-1", "at": [4000.0, 0.0] }
        }
    });

    let ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    let diags = ir["diagnostics"].as_array().cloned().unwrap_or_default();
    assert!(
        !diags.iter().any(|d| d["code"] == "BIMCRAFT_FAMILY_PARAMETRIC_DROPPED"),
        "cleaned short-edge wedges must not emit BIMCRAFT_FAMILY_PARAMETRIC_DROPPED: {:?}",
        diags
    );

    let mut level_z = HashMap::new();
    level_z.insert("level 1".to_string(), 0.0);
    let ctx = bimmux_geom::IrV03Context::from_doc(&ir, 1.0, &level_z);
    let fdefs = ir["family_definitions"].as_array().unwrap();
    let elems = ir["elements"].as_array().unwrap();
    let expected_vol = 0.5 * 1000.0 * 500.0 * 400.0; // 100_000_000 mm^3

    for (fam_name, comp_guid) in [
        ("WedgeStart", "c-ws"),
        ("WedgeWrap", "c-ww"),
        ("WedgeBevel", "c-wb"),
    ] {
        let fdef = fdefs
            .iter()
            .find(|f| f["name"] == fam_name)
            .unwrap_or_else(|| panic!("missing family_definition {fam_name}"));
        let forms = fdef["parametric"]["forms"]
            .as_array()
            .unwrap_or_else(|| panic!("{fam_name} must preserve parametric.forms"));
        assert_eq!(forms.len(), 1);
        assert_eq!(forms[0]["kind"], "polygon_extrusion");

        let profile = forms[0]["profile"].as_array().unwrap();
        assert_eq!(
            profile.len(),
            3,
            "{fam_name} should simplify 4-vertex wedge with 0.3 mm short edge down to 3 vertices: {:?}",
            profile
        );
        let pts: Vec<[f64; 2]> = profile
            .iter()
            .map(|p| {
                let x = p[0].as_str().unwrap().parse::<f64>().unwrap();
                let y = p[1].as_str().unwrap().parse::<f64>().unwrap();
                [x, y]
            })
            .collect();
        for i in 0..pts.len() {
            let a = pts[i];
            let b = pts[(i + 1) % pts.len()];
            let edge_len = (b[0] - a[0]).hypot(b[1] - a[1]);
            assert!(
                edge_len >= 0.85,
                "{fam_name} edge {i} length {edge_len:.4} mm must be >= 0.85 mm"
            );
        }

        let el = elems
            .iter()
            .find(|e| e["extensions"]["bimcraft_guid"] == comp_guid)
            .unwrap();
        let parts = bimmux_geom::build_family_instance_v03_parts(
            el,
            &ctx,
            1.0,
            0.0,
            [0.8, 0.8, 0.8, 1.0],
        );
        assert!(!parts.is_empty());
        let vol: f64 = parts
            .iter()
            .map(|((vs, ts), _, _)| {
                ts.iter()
                    .map(|&[a, b, c]| {
                        let p0 = vs[a as usize];
                        let p1 = vs[b as usize];
                        let p2 = vs[c as usize];
                        let cr = [
                            p1[1] * p2[2] - p1[2] * p2[1],
                            p1[2] * p2[0] - p1[0] * p2[2],
                            p1[0] * p2[1] - p1[1] * p2[0],
                        ];
                        (p0[0] * cr[0] + p0[1] * cr[1] + p0[2] * cr[2]) / 6.0
                    })
                    .sum::<f64>()
            })
            .sum();
        let rel_err = (vol - expected_vol).abs() / expected_vol;
        assert!(
            rel_err < 0.005,
            "{fam_name} volume {vol:.1} mm^3 deviates from expected {expected_vol:.1} mm^3 by {:.3}%",
            rel_err * 100.0
        );
    }
}

#[test]
fn arc228_degenerate_family_sketch_emits_parametric_dropped_warning() {
    let project = json!({
        "format": 22,
        "name": "Degenerate Family Sketch Warning",
        "uid": 22802,
        "next_id": 100,
        "units": "mm",
        "materials": {},
        "library": {
            "1": { "kind": "family", "name": "CollapsedLineFam", "guid": "f-line" },
            "2": { "kind": "family-type", "name": "CollapsedLineFam: A", "guid": "ft-line" },
            "3": { "kind": "family", "name": "MicroTriFam", "guid": "f-micro" },
            "4": { "kind": "family-type", "name": "MicroTriFam: A", "guid": "ft-micro" }
        },
        "families": {
            "CollapsedLineFam": {
                "category": "generic",
                "types": { "A": {} },
                "forms": [{
                    "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                    "sketch": [
                        { "start": [0.0, 0.0], "end": [500.0, 0.0] },
                        { "start": [500.0, 0.0], "end": [0.0, 0.0] }
                    ],
                    "from": 0.0,
                    "to": 400.0
                }]
            },
            "MicroTriFam": {
                "category": "generic",
                "types": { "A": {} },
                "forms": [{
                    "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                    "sketch": [
                        { "start": [0.0, 0.0], "end": [0.4, 0.0] },
                        { "start": [0.4, 0.0], "end": [0.0, 0.4] },
                        { "start": [0.0, 0.4], "end": [0.0, 0.0] }
                    ],
                    "from": 0.0,
                    "to": 400.0
                }]
            }
        },
        "elements": {
            "10": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "11": { "guid": "c-line", "category": "component", "family": "f-line", "type": "ft-line", "level": "lvl-1", "at": [0.0, 0.0] },
            "12": { "guid": "c-micro", "category": "component", "family": "f-micro", "type": "ft-micro", "level": "lvl-1", "at": [1000.0, 0.0] }
        }
    });

    let ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    let fdefs = ir["family_definitions"].as_array().unwrap();
    let diags = ir["diagnostics"].as_array().unwrap();

    for fam_name in ["CollapsedLineFam", "MicroTriFam"] {
        let fdef = fdefs.iter().find(|f| f["name"] == fam_name).unwrap();
        assert!(
            fdef.get("parametric").is_none(),
            "{fam_name} genuinely degenerate sketch should not emit parametric forms"
        );
        let dropped_warn = diags
            .iter()
            .find(|d| {
                d["level"] == "warn"
                    && d["code"] == "BIMCRAFT_FAMILY_PARAMETRIC_DROPPED"
                    && d["metrics"]["family_name"] == fam_name
            })
            .unwrap_or_else(|| {
                panic!("missing BIMCRAFT_FAMILY_PARAMETRIC_DROPPED warn for {fam_name}: {diags:?}")
            });
        let msg = dropped_warn["message"].as_str().unwrap_or("");
        assert!(
            msg.contains(fam_name),
            "warning message must name family '{fam_name}': {msg}"
        );
        let reason = dropped_warn["metrics"]["reason"].as_str().unwrap_or("");
        assert!(
            !reason.is_empty(),
            "warning metrics.reason must be non-empty for {fam_name}"
        );
        let fam_key = dropped_warn["metrics"]["family_key"].as_str().unwrap_or("");
        assert_eq!(fam_key, fdef["key"].as_str().unwrap());
    }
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

#[test]
fn arc237_family_sketch_preserves_cw_ccw_arcs_inner_hole_and_full_circle_without_tessellation_warn() {
    let project = json!({
        "uid": 23701,
        "library": {
            "1": { "kind": "family", "name": "Pilaster_Arc", "guid": "fam-pilaster" },
            "2": { "kind": "family-type", "name": "Pilaster_Arc: Standard", "guid": "ft-pilaster" }
        },
        "families": {
            "Pilaster_Arc": {
                "category": "generic",
                "types": { "Standard": {} },
                "forms": [
                    {
                        // Outer loop with both CCW (+180) and CW (-180) arcs + inner circular hole
                        "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                        "sketch": [
                            { "start": [0.0, 0.0], "end": [400.0, 0.0] },
                            { "start": [400.0, 0.0], "end": [400.0, 200.0], "turn": 180.0 },
                            { "start": [400.0, 200.0], "end": [260.0, 200.0] },
                            { "start": [260.0, 200.0], "end": [140.0, 200.0], "turn": -180.0 },
                            { "start": [140.0, 200.0], "end": [0.0, 200.0] },
                            { "start": [0.0, 200.0], "end": [0.0, 0.0] },
                            { "centre": [200.0, 70.0], "radius": 35.0 }
                        ],
                        "from": 0.0,
                        "to": 2500.0
                    },
                    {
                        // Standalone full circle medallion
                        "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                        "sketch": [
                            { "centre": [800.0, 100.0], "radius": 100.0 }
                        ],
                        "from": 0.0,
                        "to": 500.0
                    }
                ]
            }
        },
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "2": {
                "guid": "comp-pilaster-1",
                "category": "component",
                "family": "fam-pilaster",
                "type": "ft-pilaster",
                "level": "lvl-1",
                "at": [0.0, 0.0]
            }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).expect("ARC-237 IR must validate against schema v0.3");
    let mut ir_v04 = ir.clone();
    ir_v04["schema_version"] = json!("0.4");
    validate_and_enrich_ir(&mut ir_v04).expect("ARC-237 IR must validate against schema v0.4");

    // No BIMCRAFT_FORM_CURVE_TESSELLATED or BIMCRAFT_LOSSY_SUMMARY for lossless 2D arcs & circles
    let diags = ir.get("diagnostics").and_then(Value::as_array).cloned().unwrap_or_default();
    assert!(
        !diags.iter().any(|d| d["code"] == "BIMCRAFT_FORM_CURVE_TESSELLATED"),
        "lossless circular arcs/circles must not emit BIMCRAFT_FORM_CURVE_TESSELLATED: {diags:?}"
    );
    assert!(
        !diags.iter().any(|d| d["code"] == "BIMCRAFT_LOSSY_SUMMARY"),
        "clean arc family must not emit BIMCRAFT_LOSSY_SUMMARY: {diags:?}"
    );
    let comp_el = ir["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["extensions"]["bimcraft_guid"] == "comp-pilaster-1")
        .unwrap();
    assert!(comp_el.get("lossy").is_none(), "lossless arc family instance must not be tagged lossy");

    let fdef = ir["family_definitions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == "Pilaster_Arc")
        .unwrap();
    let forms = fdef["parametric"]["forms"].as_array().unwrap();
    assert_eq!(forms.len(), 2);

    // Form 0: outer loop (4 lines + 1 CCW arc + 1 CW arc) + 1 inner void_loop (2x 180-deg arcs)
    let f0 = &forms[0];
    let f0_curves = f0["curves"].as_array().expect("form 0 must preserve curves");
    assert_eq!(f0_curves.len(), 6);
    let f0_arcs: Vec<&Value> = f0_curves.iter().filter(|c| c["type"] == "arc").collect();
    assert_eq!(f0_arcs.len(), 2, "outer loop must preserve both CCW and CW arcs");
    assert!(f0_arcs.iter().all(|a| a.get("start").is_some() && a.get("mid").is_some() && a.get("end").is_some()));
    let turns: Vec<f64> = f0_arcs
        .iter()
        .filter_map(|a| a["turn_deg"].as_str().and_then(|s| s.parse::<f64>().ok()).or_else(|| a["turn_deg"].as_f64()))
        .collect();
    assert!(turns.iter().any(|&t| t > 179.0), "expected CCW +180 arc, got {turns:?}");
    assert!(turns.iter().any(|&t| t < -179.0), "expected CW -180 arc, got {turns:?}");

    let f0_voids = f0["void_loops"].as_array().expect("form 0 must preserve circular hole in void_loops");
    assert_eq!(f0_voids.len(), 1);
    let hole_loop = f0_voids[0].as_array().unwrap();
    assert_eq!(hole_loop.len(), 2, "circular hole must split into two 180-deg arcs");
    for seg in hole_loop {
        assert_eq!(seg["type"], "arc");
        assert!(seg.get("mid").is_some());
        assert_ne!(seg["start"], seg["end"], "split circle arcs must have distinct start/end");
    }

    // Tessellated profile, holes, and fallback_mesh remain intact with accurate volume
    assert!(f0["profile"].as_array().unwrap().len() >= 10);
    assert_eq!(f0["holes"].as_array().unwrap().len(), 1);
    let expected_area = 400.0 * 200.0
        + 0.5 * std::f64::consts::PI * 100.0 * 100.0
        - 0.5 * std::f64::consts::PI * 60.0 * 60.0
        - std::f64::consts::PI * 35.0 * 35.0;
    let expected_vol0 = expected_area * 2500.0;
    let got_vol0 = signed_mesh_volume(&f0["fallback_mesh"]);
    assert!(
        ((got_vol0 - expected_vol0) / expected_vol0).abs() < 0.03,
        "form 0 volume mismatch: got {got_vol0}, expected {expected_vol0}"
    );

    // Form 1: standalone full circle split into two 180-deg arcs
    let f1 = &forms[1];
    let f1_curves = f1["curves"].as_array().expect("form 1 full circle must preserve curves");
    assert_eq!(f1_curves.len(), 2);
    assert!(f1_curves.iter().all(|c| c["type"] == "arc" && c.get("mid").is_some() && c["start"] != c["end"]));
    let expected_vol1 = std::f64::consts::PI * 100.0 * 100.0 * 500.0;
    let got_vol1 = signed_mesh_volume(&f1["fallback_mesh"]);
    assert!(
        ((got_vol1 - expected_vol1) / expected_vol1).abs() < 0.03,
        "form 1 circle volume mismatch: got {got_vol1}, expected {expected_vol1}"
    );

    // Round-trip write preserves outer arcs + inner hole arcs back into BIMCraft sketch
    let written = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    let rt_forms = written.project["families"]["Pilaster_Arc"]["forms"].as_array().unwrap();
    assert_eq!(rt_forms.len(), 2);
    let rt_f0_sketch = rt_forms[0]["sketch"].as_array().unwrap();
    // 6 outer segments + 2 inner hole arc segments = 8 segments with 4 arcs total
    assert_eq!(rt_f0_sketch.len(), 8);
    assert_eq!(
        rt_f0_sketch.iter().filter(|s| s.get("turn").is_some()).count(),
        4
    );
}

#[test]
fn arc248_hosted_door_window_right_handed_hand_explicit_mirrored_and_conditional_curtain_suffix() {
    let door_fam = json!({
        "category": "door",
        "parameters": [
            { "name": "Width", "kind": "length", "value": 900.0 },
            { "name": "Height", "kind": "length", "value": 2100.0 }
        ],
        "types": { "Standard": { "Width": 900.0, "Height": 2100.0 } },
        "forms": [{
            "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
            "sketch": [
                { "start": ["-Width/2", -25.0], "end": ["Width/2", -25.0] },
                { "start": ["Width/2", -25.0], "end": ["Width/2", 25.0] },
                { "start": ["Width/2", 25.0], "end": ["-Width/2", 25.0] },
                { "start": ["-Width/2", 25.0], "end": ["-Width/2", -25.0] }
            ],
            "from": 0.0,
            "to": "Height"
        }]
    });

    let project = json!({
        "uid": 24801,
        "types": {
            "mullion": { "M50": { "profile": { "kind": "rectangular", "width": 50.0, "depth": 120.0 } } },
            "curtain_panel": { "Glazed": { "thickness": 24.0 } },
            "wall": {
                "Wall_200": { "thickness": 200.0 },
                "CW_Grid": {
                    "thickness": 120.0,
                    "curtain": {
                        "columns": { "segments": [1000.0, 1000.0, 1000.0] },
                        "rows": { "segments": [2400.0] },
                        "panels": [["Glazed", "Glazed", "Glazed"]],
                        "vertical": [[{ "type": "M50" }, { "type": "M50" }, { "type": "M50" }]],
                        "horizontal": [[{ "type": "M50" }, { "type": "M50" }, { "type": "M50" }]],
                        "borders": {
                            "left": { "type": "M50" }, "right": { "type": "M50" },
                            "bottom": { "type": "M50" }, "top": { "type": "M50" }
                        }
                    }
                }
            }
        },
        "library": {
            "1": { "kind": "type:wall", "name": "Wall_200", "guid": "wt-solid" },
            "2": { "kind": "type:wall", "name": "CW_Grid", "guid": "wt-cw" },
            "3": { "kind": "family", "name": "Door_Single", "guid": "fam-dual" },
            "4": { "kind": "family-type", "name": "Door_Single: Standard", "guid": "ft-dual" },
            "5": { "kind": "family", "name": "Door_Curtain", "guid": "fam-cw-only" },
            "6": { "kind": "family-type", "name": "Door_Curtain: Standard", "guid": "ft-cw-only" }
        },
        "families": {
            "Door_Single": door_fam.clone(),
            "Door_Curtain": door_fam
        },
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            "2": {
                "guid": "w-solid", "category": "wall", "type": "wt-solid", "level": "lvl-1",
                "start": [0.0, 0.0], "end": [8000.0, 0.0], "height": 3000.0
            },
            "3": {
                "guid": "w-cw", "category": "wall", "type": "wt-cw", "level": "lvl-1",
                "start": [0.0, 4000.0], "end": [3000.0, 4000.0], "height": 2400.0,
                "curtain": { "openings": [[0, 0], [2, 0]] }
            },
            // Unmirrored, flip_facing=false, flip_hand=false -> facing=[0,1,0], hand=[1,0,0]
            "4": {
                "guid": "d-normal", "category": "door", "family": "fam-dual", "type": "ft-dual",
                "host": "w-solid", "offset": 1500.0, "sill": 0.0, "flip_facing": false, "flip_hand": false
            },
            // Unmirrored, flip_facing=true, flip_hand=false -> facing=[0,-1,0], hand=[-1,0,0] (180 deg rotation, right-handed)
            "5": {
                "guid": "d-flip-face", "category": "door", "family": "fam-dual", "type": "ft-dual",
                "host": "w-solid", "offset": 3500.0, "sill": 0.0, "flip_facing": true, "flip_hand": false
            },
            // Explicitly mirrored=true, flip_facing=false -> facing=[0,1,0], hand=[-1,0,0] (left-handed), mirrored=true
            "6": {
                "guid": "d-mirrored", "category": "door", "family": "fam-dual", "type": "ft-dual",
                "host": "w-solid", "offset": 5500.0, "sill": 0.0, "flip_facing": false, "flip_hand": true, "mirrored": true
            },
            // Curtain cell using Door_Single (ALSO used in solid wall!) -> must get "Door_Single (curtain)"
            "7": {
                "guid": "d-cw-dual", "category": "door", "family": "fam-dual", "type": "ft-dual",
                "host": "w-cw", "cell": { "column": 0, "row": 0 }, "flip_facing": false, "flip_hand": false
            },
            // Curtain cell using Door_Curtain (used ONLY in curtain wall!) -> must keep clean "Door_Curtain"
            "8": {
                "guid": "d-cw-only", "category": "door", "family": "fam-cw-only", "type": "ft-cw-only",
                "host": "w-cw", "cell": { "column": 2, "row": 0 }, "flip_facing": false, "flip_hand": true
            }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).expect("ARC-248 IR must validate");
    let els = ir["elements"].as_array().unwrap();
    let by_guid = |g: &str| els.iter().find(|e| e["extensions"]["bimcraft_guid"] == g).unwrap();

    // 1. Unmirrored normal door: right-handed hand=[1,0,0], facing=[0,1,0], hinge_side="start"
    let d_norm = by_guid("d-normal");
    assert_eq!(d_norm["facing"], json!([0.0, 1.0, 0.0]));
    assert_eq!(d_norm["hand"], json!([1.0, 0.0, 0.0]));
    assert!(d_norm.get("mirrored").is_none());
    assert_eq!(d_norm["extensions"]["hinge_side"], json!("start"));

    // 2. Unmirrored flip_facing=true door: right-handed hand=[-1,0,0], facing=[0,-1,0] (hand x facing = +1)
    let d_ff = by_guid("d-flip-face");
    assert_eq!(d_ff["facing"], json!([0.0, -1.0, 0.0]));
    assert_eq!(d_ff["hand"], json!([-1.0, 0.0, 0.0]));
    assert!(d_ff.get("mirrored").is_none());
    assert_eq!(d_ff["extensions"]["hinge_side"], json!("start"));

    // 3. Explicitly mirrored=true door: left-handed hand=[-1,0,0], facing=[0,1,0], mirrored=true
    let d_mir = by_guid("d-mirrored");
    assert_eq!(d_mir["facing"], json!([0.0, 1.0, 0.0]));
    assert_eq!(d_mir["hand"], json!([-1.0, 0.0, 0.0]));
    assert_eq!(d_mir["mirrored"], json!(true));
    assert_eq!(d_mir["extensions"]["hinge_side"], json!("end"));

    // 4. Conditional "(curtain)" suffix:
    //    - Door_Single is used in both solid wall and curtain wall -> curtain cell gets "Door_Single (curtain)"
    //    - Door_Curtain is used exclusively in curtain wall -> keeps clean "Door_Curtain" without "(curtain)"
    assert_eq!(d_norm["family_name"], json!("Door_Single"));
    let d_cw_dual = by_guid("d-cw-dual");
    assert_eq!(d_cw_dual["family_name"], json!("Door_Single (curtain)"));
    let d_cw_only = by_guid("d-cw-only");
    assert_eq!(d_cw_only["family_name"], json!("Door_Curtain"));
    assert_eq!(d_cw_only["extensions"]["hinge_side"], json!("end"));
    assert_eq!(d_cw_only["facing"], json!([0.0, 1.0, 0.0]));
    assert_eq!(d_cw_only["hand"], json!([1.0, 0.0, 0.0]));

    let fdefs = ir["family_definitions"].as_array().unwrap();
    assert!(fdefs.iter().any(|f| f["name"] == "Door_Single" && f["hosting"] == "wall_opening"));
    assert!(fdefs.iter().any(|f| f["name"] == "Door_Single (curtain)" && f["hosting"] == "curtain_panel"));
    assert!(fdefs.iter().any(|f| f["name"] == "Door_Curtain" && f["hosting"] == "curtain_panel"));
    assert!(
        !fdefs.iter().any(|f| f["name"] == "Door_Curtain (curtain)"),
        "curtain-only family must not get unnecessary '(curtain)' suffix"
    );
}

#[test]
fn arc244_lossy_tags_and_grouped_summary_diagnostic_schema_valid() {
    let project = json!({
        "uid": 24401,
        "types": {
            "mullion": {
                "M_Shifted": {
                    "profile": { "kind": "rectangular", "width": 50.0, "depth": 120.0 },
                    "offset_x": 15.0
                }
            },
            "curtain_panel": { "Glazed": { "thickness": 24.0 } },
            "wall": {
                "Wall_200": { "thickness": 200.0 },
                "CW_Shifted": {
                    "thickness": 120.0,
                    "curtain": {
                        "columns": { "segments": [1500.0, 1500.0] },
                        "rows": { "segments": [3000.0] },
                        "panels": [["Glazed", "Glazed"]],
                        "vertical": [[{ "type": "M_Shifted" }, { "type": "M_Shifted" }]],
                        "horizontal": [[{ "type": "M_Shifted" }, { "type": "M_Shifted" }]],
                        "borders": {
                            "left": { "type": "M_Shifted" }, "right": { "type": "M_Shifted" },
                            "bottom": { "type": "M_Shifted" }, "top": { "type": "M_Shifted" }
                        }
                    }
                }
            },
            "roof": { "Roof_250": { "thickness": 250.0 } }
        },
        "library": {
            "1": { "kind": "type:wall", "name": "Wall_200", "guid": "wt-200" },
            "2": { "kind": "type:wall", "name": "CW_Shifted", "guid": "wt-cw" },
            "3": { "kind": "type:roof", "name": "Roof_250", "guid": "rt-250" },
            "4": { "kind": "family", "name": "F_Ellipse", "guid": "fam-ell" },
            "5": { "kind": "family-type", "name": "F_Ellipse: A", "guid": "ft-ell" },
            "6": { "kind": "family", "name": "F_Sweep_Dropped", "guid": "fam-sw" },
            "7": { "kind": "family-type", "name": "F_Sweep_Dropped: A", "guid": "ft-sw" }
        },
        "families": {
            // Elliptical arc in polygon_extrusion -> genuinely tessellated (BIMCRAFT_FORM_CURVE_TESSELLATED)
            "F_Ellipse": {
                "category": "generic",
                "types": { "A": {} },
                "forms": [{
                    "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                    "sketch": [{ "centre": [0.0, 0.0], "rx": 200.0, "ry": 100.0, "start_deg": 0.0, "end_deg": 360.0 }],
                    "from": 0.0,
                    "to": 500.0
                }]
            },
            // Unsupported sweep -> BIMCRAFT_FAMILY_PARAMETRIC_DROPPED + BIMCRAFT_UNSUPPORTED_FAMILY_FORM
            "F_Sweep_Dropped": {
                "category": "generic",
                "types": { "A": {} },
                "forms": [{
                    "host": { "plane": "9e3c0a10-1f0b-4d8c-8a5e-0000000000a1" },
                    "sketch": [{ "start": [0.0, 0.0], "end": [400.0, 0.0] }],
                    "sweep": { "profile": [{ "start": [-20.0, -20.0], "end": [20.0, -20.0] }] },
                    "from": 0.0,
                    "to": 0.0
                }]
            }
        },
        "elements": {
            "1": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            // Clean plain wall -> must NOT be tagged lossy
            "2": {
                "guid": "w-clean", "category": "wall", "type": "wt-200", "level": "lvl-1",
                "start": [0.0, 0.0], "end": [4000.0, 0.0], "height": 3000.0
            },
            // Curved wall with profile -> BIMCRAFT_WALL_PROFILE_UNSUPPORTED
            "3": {
                "guid": "w-bad-prof", "category": "wall", "type": "wt-200", "level": "lvl-1",
                "start": [0.0, 3000.0], "end": [4000.0, 3000.0], "arc": 45.0, "height": 3000.0,
                "profile": { "loops": [[[0.0, 0.0], [4000.0, 0.0], [4000.0, 3000.0], [0.0, 2000.0]]] }
            },
            // Curtain wall using shifted mullion -> BIMCRAFT_CURTAIN_MULLION_SHIFT
            "4": {
                "guid": "w-cw-shift", "category": "wall", "type": "wt-cw", "level": "lvl-1",
                "start": [0.0, 6000.0], "end": [3000.0, 6000.0], "height": 3000.0
            },
            // Roof with courtyard -> BIMCRAFT_ROOF_SLOPE_UNSUPPORTED
            "5": {
                "guid": "rf-bad", "category": "roof", "type": "rt-250", "level": "lvl-1",
                "offset": 3000.0,
                "boundary": [[0.0, 0.0], [6000.0, 0.0], [6000.0, 6000.0], [0.0, 6000.0]],
                "slope": 25.0,
                "courtyards": [[[2000.0, 2000.0], [4000.0, 2000.0], [4000.0, 4000.0], [2000.0, 4000.0]]]
            },
            // Component referencing F_Ellipse -> BIMCRAFT_FORM_CURVE_TESSELLATED
            "6": {
                "guid": "c-ell", "category": "component", "family": "fam-ell", "type": "ft-ell",
                "level": "lvl-1", "at": [1000.0, 1000.0]
            },
            // Component referencing F_Sweep_Dropped -> BIMCRAFT_FAMILY_PARAMETRIC_DROPPED
            "7": {
                "guid": "c-sw", "category": "component", "family": "fam-sw", "type": "ft-sw",
                "level": "lvl-1", "at": [2000.0, 1000.0]
            }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).expect("ARC-244 IR must validate against v0.3 schema");
    let mut ir_v04 = ir.clone();
    ir_v04["schema_version"] = json!("0.4");
    validate_and_enrich_ir(&mut ir_v04).expect("ARC-244 IR must validate against v0.4 schema");

    let els = ir["elements"].as_array().unwrap();
    let by_guid = |g: &str| els.iter().find(|e| e["extensions"]["bimcraft_guid"] == g).unwrap();

    // Clean wall must NOT carry lossy tag
    assert!(by_guid("w-clean").get("lossy").is_none());
    assert!(by_guid("w-clean")["extensions"].get("lossy").is_none());

    // Every simplified element carries both top-level `lossy` and `extensions.lossy`
    let assert_lossy = |guid: &str, expected_code: &str| {
        let el = by_guid(guid);
        let top_lossy = el.get("lossy").unwrap_or_else(|| panic!("{guid} missing top-level lossy"));
        let ext_lossy = el["extensions"]
            .get("lossy")
            .unwrap_or_else(|| panic!("{guid} missing extensions.lossy"));
        assert_eq!(top_lossy, ext_lossy);
        let reasons = top_lossy["reasons"].as_array().unwrap();
        assert!(
            reasons.iter().any(|r| r == expected_code),
            "{guid} expected reason {expected_code}, got {reasons:?}"
        );
        assert!(
            !top_lossy["summary"].as_str().unwrap_or("").is_empty(),
            "{guid} lossy summary must be non-empty"
        );
    };

    assert_lossy("w-bad-prof", "BIMCRAFT_WALL_PROFILE_UNSUPPORTED");
    assert_lossy("w-cw-shift", "BIMCRAFT_CURTAIN_MULLION_SHIFT");
    assert_lossy("rf-bad", "BIMCRAFT_ROOF_SLOPE_UNSUPPORTED");
    assert_lossy("c-ell", "BIMCRAFT_FORM_CURVE_TESSELLATED");
    assert_lossy("c-sw", "BIMCRAFT_FAMILY_PARAMETRIC_DROPPED");

    // When BIMCRAFT_FORM_CURVE_TESSELLATED is emitted (F_Ellipse), raw un-chained / elliptical
    // `curves` must NOT be attached onto the tessellated `polygon_extrusion` form.
    let f_ell_def = ir["family_definitions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == "F_Ellipse")
        .expect("F_Ellipse definition present");
    let f_ell_form = &f_ell_def["parametric"]["forms"][0];
    assert_eq!(f_ell_form["kind"], "polygon_extrusion");
    assert!(
        f_ell_form.get("curves").is_none(),
        "tessellated elliptical polygon_extrusion must not attach raw curves: {f_ell_form:?}"
    );
    assert!(
        f_ell_form["profile"].as_array().is_some_and(|p| p.len() >= 12),
        "tessellated elliptical polygon_extrusion must retain tessellated profile"
    );

    // Exactly one grouped BIMCRAFT_LOSSY_SUMMARY diagnostic with exact counts
    let diags = ir["diagnostics"].as_array().unwrap();
    let summaries: Vec<&Value> = diags
        .iter()
        .filter(|d| d["code"] == "BIMCRAFT_LOSSY_SUMMARY")
        .collect();
    assert_eq!(summaries.len(), 1, "must emit exactly one BIMCRAFT_LOSSY_SUMMARY");
    let metrics = &summaries[0]["metrics"];
    assert_eq!(metrics["simplified_elements"], json!(5));
    let counts = metrics["counts_by_reason"].as_object().unwrap();
    assert_eq!(counts["BIMCRAFT_WALL_PROFILE_UNSUPPORTED"], json!(1));
    assert_eq!(counts["BIMCRAFT_CURTAIN_MULLION_SHIFT"], json!(1));
    assert_eq!(counts["BIMCRAFT_ROOF_SLOPE_UNSUPPORTED"], json!(1));
    assert_eq!(counts["BIMCRAFT_FORM_CURVE_TESSELLATED"], json!(1));
    assert_eq!(counts["BIMCRAFT_FAMILY_PARAMETRIC_DROPPED"], json!(1));
}
