use super::*;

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
