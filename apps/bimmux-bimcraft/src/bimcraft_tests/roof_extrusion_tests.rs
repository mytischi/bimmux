use super::*;

#[test]
fn arc250_extrusion_roof_barrel_vault_reads_validates_meshes_and_roundtrips() {
    // Synthetic arched barrel-vault extrusion roof shell (thickness = 30 mm) with an arc profile.
    let project = json!({
        "format": 22,
        "uid": 25001,
        "types": {
            "roof": {
                "Roof_Vault_30": { "thickness": 30.0 }
            }
        },
        "library": {
            "1": { "kind": "type:roof", "name": "Roof_Vault_30", "guid": "rt-vault-30" }
        },
        "elements": {
            "100001": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 3000.0 },
            "100002": {
                "guid": "roof-vault-01",
                "category": "roof",
                "type": "rt-vault-30",
                "level": "lvl-1",
                "offset": 0.0,
                "extrusion": {
                    "line": [[0.0, 0.0], [6000.0, 0.0]],
                    "profile": [
                        { "start": [0.0, 0.0], "end": [6000.0, 0.0], "turn": -180.0 }
                    ],
                    "from": 0.0,
                    "to": 8000.0
                }
            }
        }
    });

    let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir).unwrap();

    // Must emit zero skipped diagnostics!
    let diags = ir.get("diagnostics").and_then(Value::as_array).cloned().unwrap_or_default();
    assert!(
        !diags.iter().any(|d| d["code"] == "BIMCRAFT_ELEMENT_SKIPPED" || d["code"] == "BIMCRAFT_SKIPPED_SUMMARY"),
        "valid extrusion roof must never be skipped: {diags:#?}"
    );
    assert!(
        !diags.iter().any(|d| d["code"] == "BIMCRAFT_ROOF_SLOPE_UNSUPPORTED"),
        "extrusion roof must not emit BIMCRAFT_ROOF_SLOPE_UNSUPPORTED: {diags:#?}"
    );

    let roof = ir["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["kind"] == "roof")
        .expect("extrusion roof element must be present in IR");
    assert_eq!(roof["thickness_mm"].as_f64(), Some(30.0));
    assert!(roof.get("boundary").is_none());
    let ext = roof["extrusion"].as_object().expect("extrusion object");
    assert_eq!(ext["origin"], json!([0.0, 0.0, 3000.0]));
    assert_eq!(ext["normal"], json!([0.0, 1.0, 0.0]));
    assert_eq!(ext["extrusion_start"], json!(0.0));
    assert_eq!(ext["extrusion_end"], json!(8000.0));
    let profile = ext["profile"].as_array().unwrap();
    assert_eq!(profile.len(), 1);
    assert_eq!(profile[0]["type"], "arc");
    assert!((profile[0]["mid"][0].as_f64().unwrap() - 3000.0).abs() < 0.1);
    assert!((profile[0]["mid"][2].as_f64().unwrap() - 6000.0).abs() < 0.1);

    // Geometry generation via bimmux-geom produces a watertight closed barrel-vault solid!
    let mesh = bimmux_geom::build_roof_mesh_from_ir(roof, &[], 1.0, 3000.0, 30.0)
        .expect("extrusion roof mesh");
    assert!(bimmux_geom::mesh_is_closed(&mesh), "barrel vault mesh must be watertight");
    let r = 3000.0_f64;
    let t = 30.0_f64;
    let expected_vol = 0.5 * std::f64::consts::PI * (r * r - (r - t) * (r - t)) * 8000.0;
    let vol = bimmux_geom::mesh_signed_volume(&mesh);
    assert!(
        (vol - expected_vol).abs() / expected_vol < 5e-3,
        "vol={vol} expected={expected_vol}"
    );

    // Round-trip IR -> BIMCraft -> IR preserves arc profile and geometry!
    let written = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    assert_eq!(written.skipped, 0);
    let bimc_roof = written.project["elements"]
        .as_object()
        .unwrap()
        .values()
        .find(|e| e["category"] == "roof")
        .expect("written extrusion roof");
    assert!(bimc_roof.get("boundary").is_none());
    assert!(bimc_roof["extrusion"]["profile"].is_array());

    let mut ir2 = convert_bimc_project(&written.project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir2).unwrap();
    let roof2 = ir2["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["kind"] == "roof")
        .expect("round-trip extrusion roof");
    assert_eq!(roof2["extrusion"]["profile"][0]["type"], "arc");
    let mesh2 = bimmux_geom::build_roof_mesh_from_ir(roof2, &[], 1.0, 3000.0, 30.0)
        .expect("round-trip extrusion roof mesh");
    assert!(bimmux_geom::mesh_is_closed(&mesh2));
    let vol2 = bimmux_geom::mesh_signed_volume(&mesh2);
    assert!((vol2 - vol).abs() / vol < 1e-4, "round-trip vol={vol2} orig={vol}");
}

#[test]
fn arc250_skipped_elements_emit_explicit_diagnostics_and_summary_count() {
    let project = json!({
        "format": 22,
        "uid": 25002,
        "types": {
            "roof": { "Roof_250": { "thickness": 250.0 } }
        },
        "library": {
            "1": { "kind": "type:roof", "name": "Roof_250", "guid": "rt-250" }
        },
        "elements": {
            "100001": { "guid": "lvl-1", "category": "level", "name": "Level 1", "elevation": 0.0 },
            // 1. Malformed extrusion roof (missing profile) -> must emit BIMCRAFT_ELEMENT_SKIPPED
            "100002": {
                "guid": "roof-bad-ext",
                "category": "roof",
                "type": "rt-250",
                "level": "lvl-1",
                "extrusion": { "line": [[0.0, 0.0], [4000.0, 0.0]], "from": 0.0, "to": 5000.0 }
            },
            // 2. Degenerate floor with < 3 boundary points -> must emit BIMCRAFT_ELEMENT_SKIPPED
            "100003": {
                "guid": "floor-bad-bnd",
                "category": "floor",
                "level": "lvl-1",
                "boundary": [[0.0, 0.0], [1000.0, 0.0]]
            },
            // 3. Unsupported 3D category -> must emit BIMCRAFT_ELEMENT_SKIPPED
            "100004": {
                "guid": "mystery-3d",
                "category": "custom_sculpture",
                "level": "lvl-1"
            }
        }
    });

    let ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
    let diags = ir["diagnostics"].as_array().expect("diagnostics");

    let skipped_diags: Vec<&Value> = diags
        .iter()
        .filter(|d| d["code"] == "BIMCRAFT_ELEMENT_SKIPPED")
        .collect();
    assert_eq!(skipped_diags.len(), 3, "expected 3 BIMCRAFT_ELEMENT_SKIPPED: {skipped_diags:#?}");

    let roof_skip = skipped_diags
        .iter()
        .find(|d| d["metrics"]["bimcraft_id"] == "100002")
        .expect("missing roof skip diagnostic");
    assert_eq!(roof_skip["metrics"]["kind"], "roof");
    assert!(roof_skip["metrics"]["reason"].as_str().is_some_and(|r| r.contains("profile")));

    let floor_skip = skipped_diags
        .iter()
        .find(|d| d["metrics"]["bimcraft_id"] == "100003")
        .expect("missing floor skip diagnostic");
    assert_eq!(floor_skip["metrics"]["kind"], "floor");

    let custom_skip = skipped_diags
        .iter()
        .find(|d| d["metrics"]["bimcraft_id"] == "100004")
        .expect("missing custom_sculpture skip diagnostic");
    assert_eq!(custom_skip["metrics"]["kind"], "custom_sculpture");

    let summary = diags
        .iter()
        .find(|d| d["code"] == "BIMCRAFT_SKIPPED_SUMMARY")
        .expect("expected BIMCRAFT_SKIPPED_SUMMARY diagnostic");
    assert_eq!(summary["metrics"]["skipped_count"], 3);
    assert_eq!(summary["metrics"]["counts_by_kind"]["roof"], 1);
    assert_eq!(summary["metrics"]["counts_by_kind"]["floor"], 1);
    assert_eq!(summary["metrics"]["counts_by_kind"]["custom_sculpture"], 1);
    assert_eq!(read_post::count_skipped_elements_in_ir(&ir), 3);
}

#[test]
fn arc250_extrusion_roof_write_roundtrip_preserves_non_level_origin_z_and_tilted_plane() {
    // Case 1: Vertical plane where IR `origin[2]` differs from `lvl_elev + offset`:
    //   - Roof A: level at 3000 mm, offset 0, origin at Z=0, profile at Z=3000..6000
    //   - Roof B: level at 3000 mm, offset 0, origin at Z=4500, profile at Z=4500..6000
    // Case 2: Tilted normal [0, 1/sqrt(2), 1/sqrt(2)] (non-horizontal extrusion direction).
    let inv_s2 = std::f64::consts::FRAC_1_SQRT_2;
    let ir = json!({
        "schema_version": "0.3",
        "units": "mm",
        "source": { "id": "test:extrusion-origin-z" },
        "system_types": [
            { "kind": "roof", "name": "Roof_Shell_100", "thickness_mm": 100.0 }
        ],
        "elements": [
            { "sync_key": "lvl/L2", "kind": "level", "name": "Level 2", "elevation": 3000.0 },
            {
                "sync_key": "roof/origin_zero",
                "kind": "roof",
                "level": "Level 2",
                "type_name": "Roof_Shell_100",
                "thickness_mm": 100.0,
                "offset": 0.0,
                "extrusion": {
                    "origin": [0.0, 0.0, 0.0],
                    "u_axis": [1.0, 0.0, 0.0],
                    "normal": [0.0, 1.0, 0.0],
                    "extrusion_start": 0.0,
                    "extrusion_end": 5000.0,
                    "profile": [
                        { "type": "line", "start": [0.0, 0.0, 3000.0], "end": [3000.0, 0.0, 6000.0] },
                        { "type": "line", "start": [3000.0, 0.0, 6000.0], "end": [6000.0, 0.0, 3000.0] }
                    ]
                }
            },
            {
                "sync_key": "roof/origin_elevated",
                "kind": "roof",
                "level": "Level 2",
                "type_name": "Roof_Shell_100",
                "thickness_mm": 100.0,
                "offset": 0.0,
                "extrusion": {
                    "origin": [0.0, 0.0, 4500.0],
                    "u_axis": [1.0, 0.0, 0.0],
                    "normal": [0.0, 1.0, 0.0],
                    "extrusion_start": 0.0,
                    "extrusion_end": 5000.0,
                    "profile": [
                        { "type": "arc", "start": [0.0, 0.0, 4500.0], "mid": [1500.0, 0.0, 6000.0], "end": [3000.0, 0.0, 4500.0] }
                    ]
                }
            },
            {
                "sync_key": "roof/tilted_plane",
                "kind": "roof",
                "level": "Level 2",
                "type_name": "Roof_Shell_100",
                "thickness_mm": 100.0,
                "offset": 0.0,
                "extrusion": {
                    "origin": [0.0, 0.0, 3500.0],
                    "u_axis": [1.0, 0.0, 0.0],
                    "normal": [0.0, inv_s2, inv_s2],
                    "extrusion_start": 0.0,
                    "extrusion_end": 4000.0,
                    "profile": [
                        { "type": "line", "start": [0.0, 0.0, 3500.0], "end": [4000.0, 0.0, 3500.0] }
                    ]
                }
            }
        ]
    });

    let written = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
    assert_eq!(written.skipped, 0);

    let mut ir2 = convert_bimc_project(&written.project, None, None, "internal", None, false).unwrap();
    validate_and_enrich_ir(&mut ir2).unwrap();

    let bbox_of = |el: &Value| -> ([f64; 3], [f64; 3], f64) {
        let mesh = bimmux_geom::build_roof_mesh_from_ir(el, &[], 1.0, 3000.0, 100.0)
            .expect("extrusion roof mesh");
        assert!(bimmux_geom::mesh_is_closed(&mesh));
        let mut mn = [f64::INFINITY; 3];
        let mut mx = [f64::NEG_INFINITY; 3];
        for v in &mesh.0 {
            for k in 0..3 {
                mn[k] = mn[k].min(v[k]);
                mx[k] = mx[k].max(v[k]);
            }
        }
        (mn, mx, bimmux_geom::mesh_signed_volume(&mesh))
    };

    for sk in ["roof/origin_zero", "roof/origin_elevated", "roof/tilted_plane"] {
        let orig = ir["elements"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["sync_key"] == sk)
            .unwrap();
        let rt = ir2["elements"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["sync_key"] == sk)
            .unwrap();
        let (mn1, mx1, v1) = bbox_of(orig);
        let (mn2, mx2, v2) = bbox_of(rt);
        for k in 0..3 {
            assert!(
                (mn1[k] - mn2[k]).abs() < 0.5 && (mx1[k] - mx2[k]).abs() < 0.5,
                "{sk} axis {k} bbox drifted across round-trip: orig=({mn1:?}..{mx1:?}) rt=({mn2:?}..{mx2:?})"
            );
        }
        assert!(
            (v1 - v2).abs() / v1 < 1e-4,
            "{sk} volume drifted across round-trip: orig={v1} rt={v2}"
        );
    }
}
