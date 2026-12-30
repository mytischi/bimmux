use super::*;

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
