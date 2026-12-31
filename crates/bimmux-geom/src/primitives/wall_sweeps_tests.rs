//! Unit tests for ARC-246 (wall sweeps & reveals) and ARC-247 (profile_openings including arcs).

use crate::csg::{mesh_is_closed, mesh_signed_volume};
use crate::section::{clip_and_cap_mesh, SectionAxis, SectionCutPlane};
use crate::v03::IrV03Context;
use crate::wall_joins::build_plain_wall_meshes;
use serde_json::json;
use std::collections::HashMap;

fn meshes_bbox(meshes: &[crate::RawMesh]) -> [f64; 6] {
    let mut mn = [f64::INFINITY; 3];
    let mut mx = [f64::NEG_INFINITY; 3];
    for (vs, _) in meshes {
        for v in vs {
            for k in 0..3 {
                mn[k] = mn[k].min(v[k]);
                mx[k] = mx[k].max(v[k]);
            }
        }
    }
    [mn[0], mx[0], mn[1], mx[1], mn[2], mx[2]]
}

#[test]
fn arc246_horizontal_sweep_and_reveal_volume_and_bbox() {
    let doc = json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            {
                "sync_key": "wall/cornice",
                "kind": "wall",
                "level": "Level 1",
                "height": 3000.0,
                "thickness_mm": 200.0,
                "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [6000.0, 0.0, 0.0] },
                "sweeps": [
                    {
                        "id": "sw-cornice",
                        "kind": "sweep",
                        "orientation": "horizontal",
                        "side": "exterior",
                        "elevation_mm": 2700.0,
                        "offset_mm": 0.0,
                        "profile_polygon": [[0.0, 0.0], [150.0, 0.0], [150.0, 200.0], [0.0, 200.0]],
                        "material": "Stone_Cornice"
                    }
                ]
            },
            {
                "sync_key": "wall/reveal",
                "kind": "wall",
                "level": "Level 1",
                "height": 3000.0,
                "thickness_mm": 200.0,
                "curve": { "type": "line", "start": [0.0, 4000.0, 0.0], "end": [6000.0, 4000.0, 0.0] },
                "sweeps": [
                    {
                        "id": "rv-groove",
                        "kind": "reveal",
                        "orientation": "horizontal",
                        "side": "exterior",
                        "elevation_mm": 1200.0,
                        "width_mm": 40.0,
                        "height_mm": 60.0
                    }
                ]
            },
            {
                "sync_key": "wall/vertical_sweep",
                "kind": "wall",
                "level": "Level 1",
                "height": 3000.0,
                "thickness_mm": 200.0,
                "curve": { "type": "line", "start": [0.0, 8000.0, 0.0], "end": [6000.0, 8000.0, 0.0] },
                "sweeps": [
                    {
                        "id": "sw-pilaster",
                        "kind": "sweep",
                        "orientation": "vertical",
                        "side": "interior",
                        "distance_mm": 3000.0,
                        "profile_polygon": [[0.0, -100.0], [80.0, -100.0], [80.0, 100.0], [0.0, 100.0]]
                    }
                ]
            }
        ]
    });

    let mut level_z = HashMap::new();
    level_z.insert("level 1".to_string(), 0.0);
    let ctx = IrV03Context::from_doc(&doc, 1.0, &level_z);

    // 1. Horizontal cornice sweep: wall (6000*3000*200) + sweep (6000*150*200)
    let hw_sw = &ctx.host_walls["wall/cornice"];
    let m_sw = build_plain_wall_meshes("wall/cornice", hw_sw, &ctx);
    assert_eq!(m_sw.len(), 2, "expected wall mesh + sweep mesh");
    for m in &m_sw {
        assert!(mesh_is_closed(m), "mesh must be closed");
        assert!(mesh_signed_volume(m) > 0.0, "mesh must be outward oriented");
    }
    let wall_vol = 6000.0 * 3000.0 * 200.0;
    let sweep_vol = 6000.0 * 150.0 * 200.0;
    let total_vol: f64 = m_sw.iter().map(mesh_signed_volume).sum();
    assert!(
        (total_vol - (wall_vol + sweep_vol)).abs() / (wall_vol + sweep_vol) < 1e-5,
        "got {total_vol}, expected {}",
        wall_vol + sweep_vol
    );
    // Exterior face is at Y = +100 mm; cornice protrudes to Y = +250 mm
    let bb = meshes_bbox(&m_sw);
    assert!((bb[2] - (-100.0)).abs() < 1.0, "min_y={}", bb[2]);
    assert!((bb[3] - 250.0).abs() < 1.0, "max_y={}", bb[3]);

    // 2. Horizontal reveal: wall volume minus (6000 * 40 * 60)
    let hw_rv = &ctx.host_walls["wall/reveal"];
    let m_rv = build_plain_wall_meshes("wall/reveal", hw_rv, &ctx);
    assert_eq!(m_rv.len(), 1);
    assert!(mesh_is_closed(&m_rv[0]));
    let rv_vol = mesh_signed_volume(&m_rv[0]);
    let exp_rv = wall_vol - 6000.0 * 40.0 * 60.0;
    assert!(
        (rv_vol - exp_rv).abs() / exp_rv < 1e-4,
        "reveal volume got {rv_vol}, expected {exp_rv}"
    );

    // 3. Vertical interior sweep: protrudes on interior side (-Y => 8000 - 100 - 80 = 7820)
    let hw_v = &ctx.host_walls["wall/vertical_sweep"];
    let m_v = build_plain_wall_meshes("wall/vertical_sweep", hw_v, &ctx);
    assert_eq!(m_v.len(), 2);
    for m in &m_v {
        assert!(mesh_is_closed(m));
    }
    let v_bb = meshes_bbox(&m_v);
    assert!((v_bb[2] - 7820.0).abs() < 1.0, "interior pilaster min_y={}", v_bb[2]);
    let v_vol: f64 = m_v.iter().map(mesh_signed_volume).sum();
    let exp_v = wall_vol + 3000.0 * 200.0 * 80.0;
    assert!((v_vol - exp_v).abs() / exp_v < 1e-5);
}

#[test]
fn arc247_profile_openings_rect_and_arched_volume_and_section() {
    // 6000 x 3000 x 200 mm wall with TWO inner opening loops:
    //  1) Rectangular opening: u in [800, 2000], z in [800, 2200] -> area = 1200 * 1400 = 1,680,000 mm^2
    //  2) Arched opening: rect u in [3400, 4600], z in [800, 1800] (1200*1000) + semicircle r=600 (0.5*pi*600^2)
    let doc = json!({
        "schema_version": "0.3",
        "units": "mm",
        "elements": [
            { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
            {
                "sync_key": "wall/punched",
                "kind": "wall",
                "level": "Level 1",
                "thickness_mm": 200.0,
                "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [6000.0, 0.0, 0.0] },
                "profile": [
                    { "type": "line", "start": [0.0, 0.0, 0.0], "end": [6000.0, 0.0, 0.0] },
                    { "type": "line", "start": [6000.0, 0.0, 0.0], "end": [6000.0, 0.0, 3000.0] },
                    { "type": "line", "start": [6000.0, 0.0, 3000.0], "end": [0.0, 0.0, 3000.0] },
                    { "type": "line", "start": [0.0, 0.0, 3000.0], "end": [0.0, 0.0, 0.0] }
                ],
                "profile_openings": [
                    [
                        { "type": "line", "start": [800.0, 0.0, 800.0], "end": [2000.0, 0.0, 800.0] },
                        { "type": "line", "start": [2000.0, 0.0, 800.0], "end": [2000.0, 0.0, 2200.0] },
                        { "type": "line", "start": [2000.0, 0.0, 2200.0], "end": [800.0, 0.0, 2200.0] },
                        { "type": "line", "start": [800.0, 0.0, 2200.0], "end": [800.0, 0.0, 800.0] }
                    ],
                    [
                        { "type": "line", "start": [3400.0, 0.0, 800.0], "end": [4600.0, 0.0, 800.0] },
                        { "type": "line", "start": [4600.0, 0.0, 800.0], "end": [4600.0, 0.0, 1800.0] },
                        { "type": "arc", "start": [4600.0, 0.0, 1800.0], "mid": [4000.0, 0.0, 2400.0], "end": [3400.0, 0.0, 1800.0] },
                        { "type": "line", "start": [3400.0, 0.0, 1800.0], "end": [3400.0, 0.0, 800.0] }
                    ]
                ]
            },
            {
                "sync_key": "wall/floor_arch",
                "kind": "wall",
                "level": "Level 1",
                "thickness_mm": 200.0,
                "curve": { "type": "line", "start": [0.0, 5000.0, 0.0], "end": [6000.0, 5000.0, 0.0] },
                "profile": [
                    { "type": "line", "start": [0.0, 5000.0, 0.0], "end": [6000.0, 5000.0, 0.0] },
                    { "type": "line", "start": [6000.0, 5000.0, 0.0], "end": [6000.0, 5000.0, 3000.0] },
                    { "type": "line", "start": [6000.0, 5000.0, 3000.0], "end": [0.0, 5000.0, 3000.0] },
                    { "type": "line", "start": [0.0, 5000.0, 3000.0], "end": [0.0, 5000.0, 0.0] }
                ],
                "profile_openings": [
                    [
                        { "type": "line", "start": [2400.0, 5000.0, 0.0], "end": [3600.0, 5000.0, 0.0] },
                        { "type": "line", "start": [3600.0, 5000.0, 0.0], "end": [3600.0, 5000.0, 1800.0] },
                        { "type": "arc", "start": [3600.0, 5000.0, 1800.0], "mid": [3000.0, 5000.0, 2400.0], "end": [2400.0, 5000.0, 1800.0] },
                        { "type": "line", "start": [2400.0, 5000.0, 1800.0], "end": [2400.0, 5000.0, 0.0] }
                    ]
                ]
            }
        ]
    });

    let mut level_z = HashMap::new();
    level_z.insert("level 1".to_string(), 0.0);
    let ctx = IrV03Context::from_doc(&doc, 1.0, &level_z);

    // 1. Two interior openings (rect + arched)
    let hw = &ctx.host_walls["wall/punched"];
    assert_eq!(hw.profile.as_ref().unwrap().openings_uv.len(), 2);
    let meshes = build_plain_wall_meshes("wall/punched", hw, &ctx);
    assert_eq!(meshes.len(), 1);
    assert!(mesh_is_closed(&meshes[0]), "punched wall must be watertight");

    let rect_area = 1200.0 * 1400.0;
    let arch_area = 1200.0 * 1000.0 + 0.5 * std::f64::consts::PI * 600.0 * 600.0;
    let expected_vol = (6000.0 * 3000.0 - rect_area - arch_area) * 200.0;
    let actual_vol = mesh_signed_volume(&meshes[0]);
    assert!(
        (actual_vol - expected_vol).abs() / expected_vol < 0.005,
        "punched wall volume got {actual_vol}, expected {expected_vol}"
    );

    // Horizontal section cut at Z=1500 mm (passes through both openings -> 3 solid wall piers!)
    let plane = SectionCutPlane {
        axis: SectionAxis::Z,
        coord_mm: 1500.0,
        look_sign: 1.0,
    };
    let clipped = clip_and_cap_mesh(&meshes[0], plane);
    let cap = clipped.cap.expect("section cut at Z=1500 mm must produce a cap");
    // Cap area at Z=1500 mm should equal (6000 - 1200 - 1200) * 200 = 720,000 mm^2
    let mut cap_area = 0.0;
    for &[i0, i1, i2] in &cap.1 {
        let a = cap.0[i0 as usize];
        let b = cap.0[i1 as usize];
        let c = cap.0[i2 as usize];
        let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let ac = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
        let cx = ab[1] * ac[2] - ab[2] * ac[1];
        let cy = ab[2] * ac[0] - ab[0] * ac[2];
        let cz = ab[0] * ac[1] - ab[1] * ac[0];
        cap_area += 0.5 * (cx * cx + cy * cy + cz * cz).sqrt();
    }
    let exp_cap_area = (6000.0 - 1200.0 - 1200.0) * 200.0;
    assert!(
        (cap_area - exp_cap_area).abs() / exp_cap_area < 0.01,
        "section cap area got {cap_area}, expected {exp_cap_area}"
    );

    // 2. Floor-touching arched opening (exercises CSG boundary-touching polygon cut path)
    let hw_fa = &ctx.host_walls["wall/floor_arch"];
    let m_fa = build_plain_wall_meshes("wall/floor_arch", hw_fa, &ctx);
    assert_eq!(m_fa.len(), 1);
    assert!(mesh_is_closed(&m_fa[0]));
    let fa_open_area = 1200.0 * 1800.0 + 0.5 * std::f64::consts::PI * 600.0 * 600.0;
    let exp_fa_vol = (6000.0 * 3000.0 - fa_open_area) * 200.0;
    let act_fa_vol = mesh_signed_volume(&m_fa[0]);
    assert!(
        (act_fa_vol - exp_fa_vol).abs() / exp_fa_vol < 0.005,
        "floor-touching arch wall volume got {act_fa_vol}, expected {exp_fa_vol}"
    );
}
