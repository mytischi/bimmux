mod elements_and_drawings;
mod elevations;
mod room_bounding_and_curtain;

use super::compare::round_bbox_diff_mm;
use super::*;
use bimmux_geom::{
    axis_box, build_plain_wall_meshes, curtain_parts, extruded_polygon_prism_with_holes,
    mesh_signed_volume, IrV03Context, RawMesh,
};
use serde_json::{json, Value};
use std::collections::HashMap;

fn raw_mesh_to_revit_element(
    sync_key: &str,
    element_id: i64,
    kind: &str,
    mesh: &RawMesh,
    shift_internal: [f64; 3],
    materials: &[&str],
) -> RevitElementSnapshot {
    let mut vertices = Vec::with_capacity(mesh.0.len() * 3);
    for &[x, y, z] in &mesh.0 {
        vertices.push(x + shift_internal[0]);
        vertices.push(y + shift_internal[1]);
        vertices.push(z + shift_internal[2]);
    }
    let mut indices = Vec::with_capacity(mesh.1.len() * 3);
    for &[a, b, c] in &mesh.1 {
        indices.push(a);
        indices.push(b);
        indices.push(c);
    }
    let vol = mesh_signed_volume(mesh).abs();
    RevitElementSnapshot {
        sync_key: sync_key.to_string(),
        element_id,
        kind: kind.to_string(),
        has_geometry: true,
        solid_volume_mm3: Some(vol),
        materials: materials.iter().map(|s| s.to_string()).collect(),
        vertices,
        indices,
        ..Default::default()
    }
}

#[test]
fn round_column_bbox_forgives_facets_but_not_a_shift_or_another_size() {
    let ir = [-200.0, -200.0, 0.0, 200.0, 200.0, 3600.0];
    let diff = |b| round_bbox_diff_mm(ir, b);
    assert_eq!(diff([-200.0, -198.54, 0.0, 200.0, 198.54, 3600.0]), 0.0);
    assert!((diff([-198.5, -200.0, 0.0, 201.5, 200.0, 3600.0]) - 1.5).abs() < 1e-9);
    assert!((diff([-190.0, -190.0, 0.0, 190.0, 190.0, 3600.0]) - 10.0).abs() < 1e-9);
    assert!((diff([-200.0, -200.0, 0.0, 200.0, 200.0, 3598.0]) - 2.0).abs() < 1e-9);
}

#[test]
fn arc141_matching_walls_with_joins_and_hosted_opening_pass() {
    let ir = json!({
        "schema_version": "0.3",
        "units": "mm",
        "coord_system": { "origin": "project_base" },
        "system_types": [
            { "kind": "wall", "name": "Wall200", "layers": [{ "thickness_mm": 200.0, "material": "Concrete" }] }
        ],
        "elements": [
            { "sync_key": "level/L1", "kind": "level", "name": "L1", "elevation": 0.0 },
            { "sync_key": "grid/A", "kind": "grid", "name": "A", "curve": { "type": "line", "start": [0,0,0], "end": [0,5000,0] } },
            { "sync_key": "room/R1", "kind": "room", "name": "Office", "level": "L1", "location": [1000,1000,0] },
            {
                "sync_key": "wall/W1", "kind": "wall", "level": "L1", "type_name": "Wall200",
                "height": 3000.0, "join_ends": true,
                "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [6000.0, 0.0, 0.0] }
            },
            {
                "sync_key": "wall/W2", "kind": "wall", "level": "L1", "type_name": "Wall200",
                "height": 3000.0, "join_ends": true,
                "curve": { "type": "line", "start": [6000.0, 0.0, 0.0], "end": [6000.0, 4000.0, 0.0] }
            },
            {
                "sync_key": "opening/O1", "kind": "opening", "host_sync_key": "wall/W1",
                "location": [3000.0, 0.0, 0.0], "width": 1000.0, "height": 2100.0, "sill_height": 0.0
            }
        ]
    });

    // Build exact joined+cut meshes using bimmux-geom as ground truth for Revit snapshot
    let mut lvl_z = HashMap::new();
    lvl_z.insert("l1".to_string(), 0.0);
    let ctx = IrV03Context::from_doc(&ir, 1.0, &lvl_z);
    let m1 = build_plain_wall_meshes("wall/w1", &ctx.host_walls["wall/w1"], &ctx);
    let m2 = build_plain_wall_meshes("wall/w2", &ctx.host_walls["wall/w2"], &ctx);

    // Merge m1 parts into one snapshot element
    let mut verts1 = Vec::new();
    let mut idx1 = Vec::new();
    let mut vol1 = 0.0;
    for m in &m1 {
        let base = (verts1.len() / 3) as u32;
        for &[x, y, z] in &m.0 {
            verts1.extend_from_slice(&[x, y, z]);
        }
        for &[a, b, c] in &m.1 {
            idx1.extend_from_slice(&[base + a, base + b, base + c]);
        }
        vol1 += mesh_signed_volume(m).abs();
    }
    let mut r1 = RevitElementSnapshot {
        sync_key: "wall/W1".to_string(),
        element_id: 101,
        kind: "wall".to_string(),
        has_geometry: true,
        solid_volume_mm3: Some(vol1),
        materials: vec!["Concrete".to_string()],
        vertices: verts1,
        indices: idx1,
        ..Default::default()
    };
    let r2 = raw_mesh_to_revit_element("wall/W2", 102, "wall", &m2[0], [0.0; 3], &["Concrete"]);
    r1.element_id = 101;

    let snap = RevitVerifySnapshot {
        document: "TestModel".to_string(),
        elements: vec![
            r1,
            r2,
            RevitElementSnapshot {
                sync_key: "level/L1".to_string(),
                element_id: 103,
                kind: "level".to_string(),
                has_geometry: false,
                ..Default::default()
            },
            RevitElementSnapshot {
                sync_key: "grid/A".to_string(),
                element_id: 104,
                kind: "grid".to_string(),
                has_geometry: false,
                ..Default::default()
            },
            RevitElementSnapshot {
                sync_key: "room/R1".to_string(),
                element_id: 105,
                kind: "room".to_string(),
                has_geometry: false,
                ..Default::default()
            },
            RevitElementSnapshot {
                sync_key: "opening/O1".to_string(),
                element_id: 106,
                kind: "opening".to_string(),
                has_geometry: false,
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    let report = verify_ir_against_revit(&ir, &snap, &VerifyOptions::default());
    assert!(report.passed, "report={:?}", report);
    assert_eq!(report.summary.matched_ok, 2);
    assert_eq!(report.summary.differing, 0);
    assert_eq!(report.summary.missing_in_revit, 0);
    // level, grid, room, opening are present in Revit -> skipped and NEVER counted as matched_ok
    assert_eq!(report.summary.skipped, 4);
}

#[test]
fn arc141_missing_level_grid_room_opening_reported_in_missing_in_revit() {
    let ir = json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": [
            { "sync_key": "level/L1", "kind": "level", "name": "L1", "elevation": 0.0 },
            { "sync_key": "grid/A", "kind": "grid", "name": "A", "curve": { "type": "line", "start": [0,0,0], "end": [0,5000,0] } },
            { "sync_key": "room/R1", "kind": "room", "name": "Office", "level": "L1", "location": [1000,1000,0] },
            { "sync_key": "area/A1", "kind": "area", "name": "Zone1", "level": "L1", "location": [1000,1000,0] },
            {
                "sync_key": "wall/W1", "kind": "wall", "level": "L1", "thickness_mm": 200.0, "height": 3000.0,
                "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [4000.0, 0.0, 0.0] }
            },
            {
                "sync_key": "opening/O1", "kind": "opening", "host_sync_key": "wall/W1",
                "location": [2000.0, 0.0, 0.0], "width": 1000.0, "height": 2000.0, "sill_height": 0.0
            }
        ]
    });

    let mut lvl_z = HashMap::new();
    lvl_z.insert("l1".to_string(), 0.0);
    let ctx = IrV03Context::from_doc(&ir, 1.0, &lvl_z);
    let m1 = build_plain_wall_meshes("wall/w1", &ctx.host_walls["wall/w1"], &ctx);
    let mut verts = Vec::new();
    let mut idx = Vec::new();
    let mut vol = 0.0;
    for m in &m1 {
        let base = (verts.len() / 3) as u32;
        for &[x, y, z] in &m.0 {
            verts.extend_from_slice(&[x, y, z]);
        }
        for &[a, b, c] in &m.1 {
            idx.extend_from_slice(&[base + a, base + b, base + c]);
        }
        vol += mesh_signed_volume(m).abs();
    }

    // Only wall/W1 and level/L1 exist in Revit; grid/A, room/R1, area/A1, opening/O1 are missing!
    let snap = RevitVerifySnapshot {
        document: "MissingNonSolidDoc".to_string(),
        elements: vec![
            RevitElementSnapshot {
                sync_key: "wall/W1".to_string(),
                element_id: 901,
                kind: "wall".to_string(),
                has_geometry: true,
                solid_volume_mm3: Some(vol),
                vertices: verts,
                indices: idx,
                ..Default::default()
            },
            RevitElementSnapshot {
                sync_key: "level/L1".to_string(),
                element_id: 902,
                kind: "level".to_string(),
                has_geometry: false,
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    let report = verify_ir_against_revit(&ir, &snap, &VerifyOptions::default());
    assert!(!report.passed);
    assert_eq!(report.summary.matched_ok, 1);
    assert_eq!(report.summary.skipped, 1);
    assert_eq!(report.skipped[0].sync_key, "level/L1");
    assert_eq!(report.skipped[0].revit_id, Some(902));
    let missing_keys: Vec<&str> = report
        .missing_in_revit
        .iter()
        .map(|m| m.sync_key.as_str())
        .collect();
    assert_eq!(
        missing_keys,
        vec!["area/A1", "grid/A", "opening/O1", "room/R1"]
    );
}

fn make_revit_prism_element(
    sync_key: &str,
    element_id: i64,
    ring_xy_internal: &[[f64; 2]],
    z0_internal: f64,
    z1_internal: f64,
    solid_volume_mm3: f64,
    materials: &[&str],
) -> RevitElementSnapshot {
    let mesh = extruded_polygon_prism_with_holes(ring_xy_internal, &[], z0_internal, z1_internal)
        .expect("valid prism");
    let mut el = raw_mesh_to_revit_element(
        sync_key,
        element_id,
        "wall",
        &mesh,
        [0.0; 3],
        materials,
    );
    el.solid_volume_mm3 = Some(solid_volume_mm3);
    el
}

fn make_revit_box_wall(
    sync_key: &str,
    element_id: i64,
    min_internal: [f64; 3],
    max_internal: [f64; 3],
    solid_volume_mm3: f64,
    materials: &[&str],
) -> RevitElementSnapshot {
    let mesh = axis_box(min_internal, max_internal);
    let mut el = raw_mesh_to_revit_element(
        sync_key,
        element_id,
        "wall",
        &mesh,
        [0.0; 3],
        materials,
    );
    el.solid_volume_mm3 = Some(solid_volume_mm3);
    el
}

fn build_measured_joins_ir() -> Value {
    json!({
        "schema_version": "0.3",
        "units": "mm",
        "coord_system": { "origin": "internal", "offset": [0, 0, 0], "rotation_deg": 0 },
        "source": { "id": "joins-live", "tool": "t" },
        "materials": [{ "name": "J C" }, { "name": "J I" }],
        "system_types": [
            { "kind": "wall", "name": "J200", "layers": [{ "thickness_mm": 200.0, "material": "J C" }] },
            { "kind": "wall", "name": "J100", "layers": [{ "thickness_mm": 100.0, "material": "J C" }] },
            { "kind": "wall", "name": "J350", "layers": [{ "thickness_mm": 150.0, "material": "J I" }, { "thickness_mm": 200.0, "material": "J C" }] }
        ],
        "elements": [
            { "sync_key": "j/l", "kind": "level", "name": "J1", "elevation": 50000.0 },
            { "sync_key": "j/rect/s", "kind": "wall", "level": "J1", "type_name": "J200", "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [60000.0, 0.0, 50000.0], "end": [64000.0, 0.0, 50000.0] } },
            { "sync_key": "j/rect/e", "kind": "wall", "level": "J1", "type_name": "J200", "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [64000.0, 0.0, 50000.0], "end": [64000.0, 3000.0, 50000.0] } },
            { "sync_key": "j/rect/n", "kind": "wall", "level": "J1", "type_name": "J200", "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [64000.0, 3000.0, 50000.0], "end": [60000.0, 3000.0, 50000.0] } },
            { "sync_key": "j/rect/w", "kind": "wall", "level": "J1", "type_name": "J200", "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [60000.0, 3000.0, 50000.0], "end": [60000.0, 0.0, 50000.0] } },
            { "sync_key": "j/T/through", "kind": "wall", "level": "J1", "type_name": "J200", "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [68000.0, 0.0, 50000.0], "end": [72000.0, 0.0, 50000.0] } },
            { "sync_key": "j/T/stem", "kind": "wall", "level": "J1", "type_name": "J200", "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [70000.0, 0.0, 50000.0], "end": [70000.0, 3000.0, 50000.0] } },
            { "sync_key": "j/X/a", "kind": "wall", "level": "J1", "type_name": "J200", "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [76000.0, 1500.0, 50000.0], "end": [80000.0, 1500.0, 50000.0] } },
            { "sync_key": "j/X/b", "kind": "wall", "level": "J1", "type_name": "J200", "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [78000.0, 0.0, 50000.0], "end": [78000.0, 3000.0, 50000.0] } },
            { "sync_key": "j/Lmix/200", "kind": "wall", "level": "J1", "type_name": "J200", "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [84000.0, 0.0, 50000.0], "end": [88000.0, 0.0, 50000.0] } },
            { "sync_key": "j/Lmix/100", "kind": "wall", "level": "J1", "type_name": "J100", "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [88000.0, 0.0, 50000.0], "end": [88000.0, 3000.0, 50000.0] } },
            { "sync_key": "j/Lheight/3000", "kind": "wall", "level": "J1", "type_name": "J200", "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [92000.0, 0.0, 50000.0], "end": [96000.0, 0.0, 50000.0] } },
            { "sync_key": "j/Lheight/1200", "kind": "wall", "level": "J1", "type_name": "J200", "height": 1200.0, "join_ends": true, "curve": { "type": "line", "start": [96000.0, 0.0, 50000.0], "end": [96000.0, 3000.0, 50000.0] } },
            { "sync_key": "j/Llayer/a", "kind": "wall", "level": "J1", "type_name": "J350", "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [100000.0, 0.0, 50000.0], "end": [104000.0, 0.0, 50000.0] } },
            { "sync_key": "j/Llayer/b", "kind": "wall", "level": "J1", "type_name": "J350", "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [104000.0, 0.0, 50000.0], "end": [104000.0, 3000.0, 50000.0] } },
            { "sync_key": "j/L45/a", "kind": "wall", "level": "J1", "type_name": "J200", "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [108000.0, 0.0, 50000.0], "end": [112000.0, 0.0, 50000.0] } },
            { "sync_key": "j/L45/b", "kind": "wall", "level": "J1", "type_name": "J200", "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [112000.0, 0.0, 50000.0], "end": [114000.0, 2000.0, 50000.0] } },
            { "sync_key": "j/free/a", "kind": "wall", "level": "J1", "type_name": "J200", "height": 3000.0, "join_ends": false, "curve": { "type": "line", "start": [116000.0, 0.0, 50000.0], "end": [120000.0, 0.0, 50000.0] } },
            { "sync_key": "j/free/b", "kind": "wall", "level": "J1", "type_name": "J200", "height": 3000.0, "join_ends": false, "curve": { "type": "line", "start": [120000.0, 0.0, 50000.0], "end": [120000.0, 3000.0, 50000.0] } }
        ]
    })
}

#[test]
fn arc141_joined_wall_butt_joints_and_crossings_pass_with_measured_revit_numbers() {
    let ir = build_measured_joins_ir();
    // Measured Revit 2026 butt-joint geometry & volumes with PBP = [1000, 2000, 500]
    let pbp = BasePointMm { x_mm: 1000.0, y_mm: 2000.0, z_mm: 500.0, angle_deg: 0.0 };
    let z0 = 50000.0;
    let z1 = 53000.0;
    let snap = RevitVerifySnapshot {
        document: "pbp".to_string(),
        project_base_point: Some(pbp),
        elements: vec![
            RevitElementSnapshot {
                sync_key: "j/l".to_string(),
                element_id: 8527,
                kind: "level".to_string(),
                has_geometry: false,
                ..Default::default()
            },
            // Closed rectangle 200/200 (s runs through both ends, w stops at both ends, e & n butt one end)
            make_revit_box_wall("j/rect/s", 8558, [59900.0, -100.0, z0], [64100.0, 100.0, z1], 2_520_000_000.0, &["J C"]),
            make_revit_box_wall("j/rect/e", 8559, [63900.0, 100.0, z0], [64100.0, 3100.0, z1], 1_800_000_000.0, &["J C"]),
            make_revit_box_wall("j/rect/n", 8560, [59900.0, 2900.0, z0], [63900.0, 3100.0, z1], 2_400_000_000.0, &["J C"]),
            make_revit_box_wall("j/rect/w", 8561, [59900.0, 100.0, z0], [60100.0, 2900.0, z1], 1_680_000_000.0, &["J C"]),
            // T joint (no difference)
            make_revit_box_wall("j/T/through", 8562, [68000.0, -100.0, z0], [72000.0, 100.0, z1], 2_400_000_000.0, &["J C"]),
            make_revit_box_wall("j/T/stem", 8563, [69900.0, 100.0, z0], [70100.0, 3000.0, z1], 1_740_000_000.0, &["J C"]),
            // X crossing in mid-span (Revit cuts crossing out of b: 2.40 + 1.68 = 4.08 m3)
            make_revit_box_wall("j/X/a", 8564, [76000.0, 1400.0, z0], [80000.0, 1600.0, z1], 2_400_000_000.0, &["J C"]),
            make_revit_box_wall("j/X/b", 8565, [77900.0, 0.0, z0], [78100.0, 3000.0, z1], 1_680_000_000.0, &["J C"]),
            // L 200/100 mixed thickness
            make_revit_box_wall("j/Lmix/200", 8566, [84000.0, -100.0, z0], [88050.0, 100.0, z1], 2_430_000_000.0, &["J C"]),
            make_revit_box_wall("j/Lmix/100", 8567, [87950.0, 100.0, z0], [88050.0, 3000.0, z1], 870_000_000.0, &["J C"]),
            // L heights 3000/1200
            make_revit_box_wall("j/Lheight/3000", 8568, [92000.0, -100.0, z0], [96100.0, 100.0, z1], 2_460_000_000.0, &["J C"]),
            make_revit_box_wall("j/Lheight/1200", 8569, [95900.0, 100.0, z0], [96100.0, 3000.0, 51200.0], 696_000_000.0, &["J C"]),
            // L layered 350 mm
            make_revit_box_wall("j/Llayer/a", 8570, [100000.0, -175.0, z0], [104175.0, 175.0, z1], 4_383_750_000.0, &["J C", "J I"]),
            make_revit_box_wall("j/Llayer/b", 8571, [103825.0, 175.0, z0], [104175.0, 3000.0, z1], 2_966_250_000.0, &["J C", "J I"]),
            // L 45 degree corner (wall a runs through to b's outer face; wall b stops at a's inner face y=100)
            make_revit_prism_element(
                "j/L45/a",
                8572,
                &[
                    [108000.0, -100.0],
                    [112041.421, -100.0],
                    [112241.421, 100.0],
                    [108000.0, 100.0],
                ],
                z0,
                z1,
                2_484_852_813.74,
                &["J C"],
            ),
            make_revit_prism_element(
                "j/L45/b",
                8573,
                &[
                    [112241.421, 100.0],
                    [114070.711, 1929.289],
                    [113929.289, 2070.711],
                    [111958.579, 100.0],
                ],
                z0,
                z1,
                1_612_203_461.11,
                &["J C"],
            ),
            // Free unjoined walls (join_ends: false)
            make_revit_box_wall("j/free/a", 8574, [116000.0, -100.0, z0], [120000.0, 100.0, z1], 2_400_000_000.0, &["J C"]),
            make_revit_box_wall("j/free/b", 8575, [119900.0, 0.0, z0], [120100.0, 3000.0, z1], 1_800_000_000.0, &["J C"]),
        ],
        ..Default::default()
    };

    let report = verify_ir_against_revit(&ir, &snap, &VerifyOptions::default());
    assert!(report.passed, "measured joins should pass: {:?}", report);
    assert_eq!(report.summary.matched_ok, 18);
    assert_eq!(report.summary.matched_via_wall_joins, 13);
    assert_eq!(report.summary.differing, 0);
    assert_eq!(report.summary.missing_in_revit, 0);
    assert_eq!(report.summary.skipped, 1);
}

#[test]
fn arc141_joined_wall_error_cases_still_fail_strictly() {
    let base_l_ir = json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": [
            { "sync_key": "l/a", "kind": "wall", "thickness_mm": 200.0, "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [4000.0, 0.0, 0.0] } },
            { "sync_key": "l/b", "kind": "wall", "thickness_mm": 200.0, "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [4000.0, 0.0, 0.0], "end": [4000.0, 3000.0, 0.0] } }
        ]
    });

    // Baseline valid butt joint: a runs to x=4100 (2.46 m3), b stops at y=100 (1.74 m3), sum=4.20 m3
    let good_a = make_revit_box_wall("l/a", 1, [0.0, -100.0, 0.0], [4100.0, 100.0, 3000.0], 2_460_000_000.0, &[]);
    let good_b = make_revit_box_wall("l/b", 2, [3900.0, 100.0, 0.0], [4100.0, 3000.0, 3000.0], 1_740_000_000.0, &[]);
    let good_snap = RevitVerifySnapshot { document: "GoodL".into(), elements: vec![good_a.clone(), good_b.clone()], ..Default::default() };
    let good_rep = verify_ir_against_revit(&base_l_ir, &good_snap, &VerifyOptions::default());
    assert!(good_rep.passed, "baseline L butt joint must pass: {:?}", good_rep);
    assert_eq!(good_rep.summary.matched_via_wall_joins, 2);

    // Error 1: Wall B moved 5 mm sideways (+X)
    let moved_b = make_revit_box_wall("l/b", 2, [3905.0, 100.0, 0.0], [4105.0, 3000.0, 3000.0], 1_740_000_000.0, &[]);
    let rep1 = verify_ir_against_revit(
        &base_l_ir,
        &RevitVerifySnapshot { document: "ErrSideways".into(), elements: vec![good_a.clone(), moved_b], ..Default::default() },
        &VerifyOptions::default(),
    );
    assert!(!rep1.passed, "5 mm sideways shift must fail");
    assert!(rep1.differing.iter().any(|d| d.sync_key == "l/b"));

    // Error 2: Wall B 50 mm too low
    let low_b = make_revit_box_wall("l/b", 2, [3900.0, 100.0, 0.0], [4100.0, 3000.0, 2950.0], 1_711_000_000.0, &[]);
    let rep2 = verify_ir_against_revit(
        &base_l_ir,
        &RevitVerifySnapshot { document: "ErrLow".into(), elements: vec![good_a.clone(), low_b], ..Default::default() },
        &VerifyOptions::default(),
    );
    assert!(!rep2.passed, "50 mm too low must fail");
    assert!(rep2.differing.iter().any(|d| d.sync_key == "l/b"));

    // Error 3: Wall B missing in Revit
    let rep3 = verify_ir_against_revit(
        &base_l_ir,
        &RevitVerifySnapshot { document: "ErrMissing".into(), elements: vec![good_a.clone()], ..Default::default() },
        &VerifyOptions::default(),
    );
    assert!(!rep3.passed, "missing corner wall must fail");
    assert_eq!(rep3.missing_in_revit.len(), 1);
    assert_eq!(rep3.missing_in_revit[0].sync_key, "l/b");

    // Error 4a: Real 20 mm gap in the corner (wall B stops at y=120 instead of y=100)
    let gap_b = make_revit_box_wall("l/b", 2, [3900.0, 120.0, 0.0], [4100.0, 3000.0, 3000.0], 1_728_000_000.0, &[]);
    let rep4a = verify_ir_against_revit(
        &base_l_ir,
        &RevitVerifySnapshot { document: "ErrGap".into(), elements: vec![good_a.clone(), gap_b], ..Default::default() },
        &VerifyOptions::default(),
    );
    assert!(!rep4a.passed, "20 mm corner gap must fail");

    // Error 4b: Real outer corner notch (both walls stop at centerline: a ends at x=4000, b starts at y=0 -> 100x100 notch)
    let notch_a = make_revit_box_wall("l/a", 1, [0.0, -100.0, 0.0], [4000.0, 100.0, 3000.0], 2_400_000_000.0, &[]);
    let notch_b = make_revit_box_wall("l/b", 2, [3900.0, 0.0, 0.0], [4100.0, 3000.0, 3000.0], 1_800_000_000.0, &[]);
    let rep4b = verify_ir_against_revit(
        &base_l_ir,
        &RevitVerifySnapshot { document: "ErrNotch".into(), elements: vec![notch_a, notch_b], ..Default::default() },
        &VerifyOptions::default(),
    );
    assert!(!rep4b.passed, "outer corner notch must fail even when sum of volumes matches");

    // Bonus: Walls with join_ends=false MUST keep strict per-wall comparison (no group forgiveness)
    let unjoined_ir = json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": [
            { "sync_key": "u/a", "kind": "wall", "thickness_mm": 200.0, "height": 3000.0, "join_ends": false, "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [4000.0, 0.0, 0.0] } },
            { "sync_key": "u/b", "kind": "wall", "thickness_mm": 200.0, "height": 3000.0, "join_ends": false, "curve": { "type": "line", "start": [4000.0, 0.0, 0.0], "end": [4000.0, 3000.0, 0.0] } }
        ]
    });
    let butt_u_a = make_revit_box_wall("u/a", 11, [0.0, -100.0, 0.0], [4100.0, 100.0, 3000.0], 2_460_000_000.0, &[]);
    let butt_u_b = make_revit_box_wall("u/b", 12, [3900.0, 100.0, 0.0], [4100.0, 3000.0, 3000.0], 1_740_000_000.0, &[]);
    let rep_unjoined = verify_ir_against_revit(
        &unjoined_ir,
        &RevitVerifySnapshot { document: "Unjoined".into(), elements: vec![butt_u_a, butt_u_b], ..Default::default() },
        &VerifyOptions::default(),
    );
    assert!(!rep_unjoined.passed, "join_ends=false walls must stay strictly compared");
    assert_eq!(rep_unjoined.summary.matched_via_wall_joins, 0);
}

#[test]
fn arc141_detects_bbox_shift_volume_loss_material_mismatch_missing_and_no_body() {
    let ir = json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": [
            {
                "sync_key": "wall/shifted", "kind": "wall", "thickness_mm": 200.0, "height": 3000.0,
                "material": "Brick",
                "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [4000.0, 0.0, 0.0] }
            },
            {
                "sync_key": "wall/no_body", "kind": "wall", "thickness_mm": 200.0, "height": 3000.0,
                "curve": { "type": "line", "start": [0.0, 2000.0, 0.0], "end": [4000.0, 2000.0, 0.0] }
            },
            {
                "sync_key": "wall/missing", "kind": "wall", "thickness_mm": 200.0, "height": 3000.0,
                "curve": { "type": "line", "start": [0.0, 4000.0, 0.0], "end": [4000.0, 4000.0, 0.0] }
            }
        ]
    });

    // Shifted by 50 mm in Z, half volume, wrong material
    let wrong_mesh = axis_box([0.0, -100.0, 50.0], [4000.0, 100.0, 3050.0]);
    let mut r_shifted = raw_mesh_to_revit_element(
        "wall/shifted",
        201,
        "wall",
        &wrong_mesh,
        [0.0; 3],
        &["Concrete"],
    );
    r_shifted.solid_volume_mm3 = Some(r_shifted.solid_volume_mm3.unwrap() * 0.5);

    let r_empty = RevitElementSnapshot {
        sync_key: "wall/no_body".to_string(),
        element_id: 202,
        kind: "wall".to_string(),
        has_geometry: false,
        ..Default::default()
    };

    let snap = RevitVerifySnapshot {
        document: "BrokenModel".to_string(),
        elements: vec![r_shifted, r_empty],
        ..Default::default()
    };

    let report = verify_ir_against_revit(&ir, &snap, &VerifyOptions::default());
    assert!(!report.passed);
    assert_eq!(report.summary.matched_ok, 0);
    assert_eq!(report.summary.missing_in_revit, 1);
    assert_eq!(report.missing_in_revit[0].sync_key, "wall/missing");
    assert_eq!(report.summary.no_body, 1);
    assert_eq!(report.summary.differing, 2);

    let d_shifted = report
        .differing
        .iter()
        .find(|d| d.sync_key == "wall/shifted")
        .unwrap();
    assert_eq!(d_shifted.revit_id, 201);
    assert!(d_shifted.reasons.contains(&"bbox".to_string()));
    assert!(d_shifted.reasons.contains(&"volume".to_string()));
    assert!(d_shifted.reasons.contains(&"materials".to_string()));
    assert!((d_shifted.bbox_diff_mm.unwrap() - 50.0).abs() < 1e-2);
    assert_eq!(d_shifted.missing_materials, vec!["Brick".to_string()]);

    let d_empty = report
        .differing
        .iter()
        .find(|d| d.sync_key == "wall/no_body")
        .unwrap();
    assert_eq!(d_empty.revit_id, 202);
    assert_eq!(d_empty.reasons, vec!["no_body".to_string()]);
}

#[test]
fn arc141_shifted_project_base_point_handles_both_project_base_and_internal_origins() {
    let pbp = BasePointMm {
        x_mm: 1000.0,
        y_mm: 2000.0,
        z_mm: 500.0,
        angle_deg: 0.0,
    };
    let box_proj = axis_box([0.0, -100.0, 0.0], [3000.0, 100.0, 3000.0]);

    // Case 1: origin = project_base -> Revit places it at internal = project + PBP
    let ir_pbp = json!({
        "schema_version": "0.3",
        "units": "mm",
        "coord_system": { "origin": "project_base" },
        "elements": [{
            "sync_key": "wall/W1", "kind": "wall", "thickness_mm": 200.0, "height": 3000.0,
            "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [3000.0, 0.0, 0.0] }
        }]
    });
    let snap_pbp = RevitVerifySnapshot {
        document: "ShiftedPbp".to_string(),
        project_base_point: Some(pbp.clone()),
        elements: vec![raw_mesh_to_revit_element(
            "wall/W1",
            301,
            "wall",
            &box_proj,
            [1000.0, 2000.0, 500.0],
            &[],
        )],
        ..Default::default()
    };
    let rep1 = verify_ir_against_revit(&ir_pbp, &snap_pbp, &VerifyOptions::default());
    assert!(rep1.passed, "project_base should pass: {:?}", rep1);
    assert_eq!(rep1.project_base_point_mm, [1000.0, 2000.0, 500.0]);

    // Case 2: origin = internal -> IR coords ARE internal coords [1000..4000, 2000, 500..3500]
    let ir_internal = json!({
        "schema_version": "0.3",
        "units": "mm",
        "coord_system": { "origin": "internal" },
        "elements": [{
            "sync_key": "wall/W1", "kind": "wall", "thickness_mm": 200.0, "height": 3000.0,
            "curve": { "type": "line", "start": [1000.0, 2000.0, 500.0], "end": [4000.0, 2000.0, 500.0] }
        }]
    });
    let rep2 = verify_ir_against_revit(&ir_internal, &snap_pbp, &VerifyOptions::default());
    assert!(rep2.passed, "internal origin should pass: {:?}", rep2);

    // Case 3: origin = internal, but IR wrote Z=0 instead of Z=500 -> 500 mm Z mismatch detected!
    let ir_wrong_z = json!({
        "schema_version": "0.3",
        "units": "mm",
        "coord_system": { "origin": "internal" },
        "elements": [{
            "sync_key": "wall/W1", "kind": "wall", "thickness_mm": 200.0, "height": 3000.0,
            "curve": { "type": "line", "start": [1000.0, 2000.0, 0.0], "end": [4000.0, 2000.0, 0.0] }
        }]
    });
    let rep3 = verify_ir_against_revit(&ir_wrong_z, &snap_pbp, &VerifyOptions::default());
    assert!(!rep3.passed);
    assert!((rep3.differing[0].bbox_diff_mm.unwrap() - 500.0).abs() < 1e-2);
}

#[test]
fn arc141_joined_overlapping_bodies_accept_either_sum_or_union_volume() {
    // Two overlapping extrusions inside one parametric family:
    // Box A: [0..1000, 0..200, 0..200] -> vol = 40,000,000 mm^3
    // Box B: [500..1500, 0..200, 0..200] -> vol = 40,000,000 mm^3
    // Overlap: [500..1000, 0..200, 0..200] -> vol = 20,000,000 mm^3
    // Sum = 80,000,000 mm^3; Union = 60,000,000 mm^3
    let ir = json!({
        "schema_version": "0.3",
        "units": "mm",
        "family_definitions": [{
            "key": "fam/overlap",
            "name": "OverlapFam",
            "category": "OST_GenericModel",
            "parametric": {
                "forms": [
                    { "kind": "box_extrusion", "x_min": "0", "x_max": "1000", "y_min": "0", "y_max": "200", "z_min": "0", "z_max": "200", "material": "Steel" },
                    { "kind": "box_extrusion", "x_min": "500", "x_max": "1500", "y_min": "0", "y_max": "200", "z_min": "0", "z_max": "200", "material": "Steel" }
                ]
            }
        }],
        "elements": [{
            "sync_key": "inst/1",
            "kind": "family_instance",
            "family_ref": "fam/overlap",
            "location": [0.0, 0.0, 0.0]
        }]
    });

    let union_box = axis_box([0.0, 0.0, 0.0], [1500.0, 200.0, 200.0]);
    // Revit returns union volume (60e6) -> PASS
    let r_union =
        raw_mesh_to_revit_element("inst/1", 401, "family_instance", &union_box, [0.0; 3], &["Steel"]);
    let snap_union = RevitVerifySnapshot {
        document: "UnionDoc".to_string(),
        elements: vec![r_union.clone()],
        ..Default::default()
    };
    let rep_union = verify_ir_against_revit(&ir, &snap_union, &VerifyOptions::default());
    assert!(rep_union.passed, "union volume should pass: {:?}", rep_union);

    // Revit returns sum volume (80e6) -> ALSO PASS
    let mut r_sum = r_union;
    r_sum.solid_volume_mm3 = Some(80_000_000.0);
    let snap_sum = RevitVerifySnapshot {
        document: "SumDoc".to_string(),
        elements: vec![r_sum],
        ..Default::default()
    };
    let rep_sum = verify_ir_against_revit(&ir, &snap_sum, &VerifyOptions::default());
    assert!(rep_sum.passed, "sum volume should pass: {:?}", rep_sum);
}

#[test]
fn arc141_library_families_are_skipped_never_matched_but_checked_for_presence() {
    let ir = json!({
        "schema_version": "0.3",
        "units": "mm",
        "family_definitions": [{
            "key": "fam/lib_door",
            "name": "LibDoor",
            "category": "OST_Doors",
            "resolve": { "target_family": "M_Single-Flush" }
        }],
        "elements": [
            { "sync_key": "door/present", "kind": "family_instance", "family_ref": "fam/lib_door", "location": [0,0,0] },
            { "sync_key": "door/missing", "kind": "family_instance", "family_ref": "fam/lib_door", "location": [2000,0,0] },
            { "sync_key": "furn/no_ref", "kind": "family_instance", "family_name": "Desk", "type_name": "1500mm", "location": [3000,0,0] }
        ]
    });

    let dummy_box = axis_box([0.0, 0.0, 0.0], [900.0, 100.0, 2100.0]);
    let snap = RevitVerifySnapshot {
        document: "LibDoc".to_string(),
        elements: vec![
            raw_mesh_to_revit_element("door/present", 501, "door", &dummy_box, [0.0; 3], &[]),
            raw_mesh_to_revit_element("furn/no_ref", 502, "family_instance", &dummy_box, [0.0; 3], &[]),
        ],
        ..Default::default()
    };

    let rep = verify_ir_against_revit(&ir, &snap, &VerifyOptions::default());
    assert!(!rep.passed);
    assert_eq!(rep.summary.matched_ok, 0); // library families NEVER counted as matched!
    assert_eq!(rep.summary.skipped, 2);
    assert_eq!(rep.summary.missing_in_revit, 1);
    assert_eq!(rep.missing_in_revit[0].sync_key, "door/missing");
}

#[test]
fn arc141_curtain_wall_with_panels_mullions_and_door_cell_passes() {
    let ir = json!({
        "schema_version": "0.3",
        "units": "mm",
        "system_types": [
            { "kind": "mullion", "name": "M50x100", "width_mm": 50.0, "depth_mm": 100.0, "material": "Aluminum" },
            { "kind": "curtain_panel", "name": "Glazing24", "thickness_mm": 24.0, "material": "Glass" },
            {
                "kind": "wall",
                "name": "Storefront",
                "curtain": {
                    "panel": "Glazing24",
                    "mullions": {
                        "left": "M50x100", "right": "M50x100", "bottom": "M50x100",
                        "top": "M50x100", "vertical": "M50x100", "horizontal": "M50x100"
                    }
                }
            }
        ],
        "elements": [
            {
                "sync_key": "cw/1",
                "kind": "wall",
                "type_name": "Storefront",
                "height": 3000.0,
                "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [2000.0, 0.0, 0.0] },
                "curtain": {
                    "columns": [1000.0, 1000.0],
                    "rows": [2200.0, 800.0],
                    "remove_mullions": [{ "column": 0, "row": 0, "side": "bottom" }]
                }
            },
            {
                "sync_key": "cw/door1",
                "kind": "family_instance",
                "family_name": "CurtainDoor",
                "type_name": "1000x2200",
                "host_sync_key": "cw/1",
                "cell": { "column": 0, "row": 0 }
            }
        ]
    });

    let lvl_z = HashMap::new();
    let ctx = IrV03Context::from_doc(&ir, 1.0, &lvl_z);
    let hw = &ctx.host_walls["cw/1"];
    let cparts = curtain_parts(&ir["elements"][0], &ctx.curtain, 1.0).unwrap();
    let mut verts = Vec::new();
    let mut indices = Vec::new();
    let mut vol = 0.0;
    for part in cparts {
        let m = part.mesh(hw.p0, hw.dir_xy);
        let base = (verts.len() / 3) as u32;
        for &[x, y, z] in &m.0 {
            verts.extend_from_slice(&[x, y, z]);
        }
        for &[a, b, c] in &m.1 {
            indices.extend_from_slice(&[base + a, base + b, base + c]);
        }
        vol += mesh_signed_volume(&m).abs();
    }
    let cw_snap = RevitElementSnapshot {
        sync_key: "cw/1".to_string(),
        element_id: 601,
        kind: "wall".to_string(),
        has_geometry: true,
        is_curtain_wall: true,
        solid_volume_mm3: Some(vol),
        materials: vec!["Aluminum".to_string(), "Glass".to_string()],
        vertices: verts,
        indices,
        ..Default::default()
    };
    let door_box = axis_box([0.0, -50.0, 0.0], [1000.0, 50.0, 2200.0]);
    let door_snap =
        raw_mesh_to_revit_element("cw/door1", 602, "door", &door_box, [0.0; 3], &[]);

    let snap = RevitVerifySnapshot {
        document: "CurtainDoc".to_string(),
        elements: vec![cw_snap, door_snap],
        ..Default::default()
    };

    let rep = verify_ir_against_revit(&ir, &snap, &VerifyOptions::default());
    assert!(rep.passed, "curtain wall verify should pass: {:?}", rep);
    assert_eq!(rep.summary.matched_ok, 1); // cw/1 matched
    assert_eq!(rep.summary.skipped, 1); // cw/door1 is library family without family_ref
}

#[test]
fn arc141_custom_tolerances_and_opening_only_family_and_cli_args() {
    use crate::cli_args::{Cli, Commands};
    use clap::Parser;

    let parsed = Cli::try_parse_from([
        "bimmux",
        "verify",
        "model.ir.json",
        "--bbox-tol-mm",
        "2.5",
        "--volume-tol-pct",
        "1.5",
        "--no-materials",
    ])
    .unwrap();
    match parsed.command {
        Commands::Verify(v) => {
            assert_eq!(v.bbox_tol_mm, 2.5);
            assert_eq!(v.volume_tol_pct, 1.5);
            assert!(v.no_materials);
        }
        _ => panic!("expected Verify"),
    }

    // Opening-only family (plain wall opening window with empty forms) should be skipped, not no_body
    let ir = json!({
        "schema_version": "0.3",
        "units": "mm",
        "family_definitions": [{
            "key": "fam/plain_opening",
            "name": "PlainOpening",
            "category": "OST_Windows",
            "parametric": {
                "forms": [],
                "opening_cut": { "width": "1000", "height": "2000" }
            }
        }],
        "elements": [
            {
                "sync_key": "wall/W1", "kind": "wall", "thickness_mm": 200.0, "height": 3000.0,
                "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [3000.0, 0.0, 0.0] }
            },
            {
                "sync_key": "win/open1", "kind": "family_instance", "family_ref": "fam/plain_opening",
                "host_sync_key": "wall/W1", "location": [1500.0, 0.0, 0.0]
            }
        ]
    });

    let lvl_z = HashMap::new();
    let ctx = IrV03Context::from_doc(&ir, 1.0, &lvl_z);
    let w_meshes = build_plain_wall_meshes("wall/w1", &ctx.host_walls["wall/w1"], &ctx);
    // Slightly off by 1.5 mm -> fails default 1.0 mm tol, passes 2.5 mm tol
    let mut verts = Vec::new();
    let mut idx = Vec::new();
    let mut vol = 0.0;
    for m in &w_meshes {
        let base = (verts.len() / 3) as u32;
        for &[x, y, z] in &m.0 {
            verts.extend_from_slice(&[x + 1.5, y, z]);
        }
        for &[a, b, c] in &m.1 {
            idx.extend_from_slice(&[base + a, base + b, base + c]);
        }
        vol += mesh_signed_volume(m).abs();
    }
    let snap = RevitVerifySnapshot {
        document: "TolDoc".to_string(),
        elements: vec![
            RevitElementSnapshot {
                sync_key: "wall/W1".to_string(),
                element_id: 701,
                kind: "wall".to_string(),
                has_geometry: true,
                solid_volume_mm3: Some(vol),
                vertices: verts,
                indices: idx,
                ..Default::default()
            },
            RevitElementSnapshot {
                sync_key: "win/open1".to_string(),
                element_id: 702,
                kind: "window".to_string(),
                has_geometry: false,
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    let strict_rep = verify_ir_against_revit(&ir, &snap, &VerifyOptions::default());
    assert!(!strict_rep.passed);
    assert_eq!(strict_rep.summary.skipped, 1);
    assert_eq!(strict_rep.skipped[0].reason, "opening_only_family");

    let loose_rep = verify_ir_against_revit(
        &ir,
        &snap,
        &VerifyOptions {
            bbox_tol_mm: 2.5,
            volume_tol_pct: 1.5,
            check_materials: false,
        },
    );
    assert!(loose_rep.passed, "loose_rep={:?}", loose_rep);
    assert_eq!(loose_rep.summary.matched_ok, 1);
    assert_eq!(loose_rep.summary.skipped, 1);
}

