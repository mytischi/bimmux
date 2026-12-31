use super::*;
use serde_json::Value;
use std::collections::HashMap;

mod stair_ramp_railing_tests {
    use super::*;
    use crate::csg::{mesh_is_closed, mesh_signed_volume};
    use serde_json::json;

    #[test]
    fn stair_mesh_is_watertight_and_positive_volume() {
        let mut lvl_z = HashMap::new();
        lvl_z.insert("level 1".to_string(), 0.0);
        lvl_z.insert("level 2".to_string(), 3000.0);

        // Straight shorthand stair
        let stair = json!({
            "sync_key": "stair/main",
            "kind": "stair",
            "level": "Level 1",
            "top_level": "Level 2",
            "start": [0.0, 0.0, 0.0],
            "end": [4500.0, 0.0, 0.0],
            "width": 1200.0,
            "riser_count": 18,
            "waist_thickness": 150.0
        });
        let m = build_stair_mesh(&stair, 1.0, &lvl_z).expect("stair mesh");
        assert!(mesh_is_closed(&m), "stair mesh must be watertight");
        let vol = mesh_signed_volume(&m);
        assert!(vol > 1e8, "expected positive volume > 0.1 m3, got {}", vol);

        // Multi-run stair with landing
        let u_stair = json!({
            "sync_key": "stair/u",
            "kind": "stair",
            "level": "Level 1",
            "top_level": "Level 2",
            "width": 1200.0,
            "runs": [
                { "type": "straight", "start": [0.0, 600.0, 0.0], "end": [2500.0, 600.0, 0.0], "riser_count": 9 },
                { "type": "straight", "start": [2500.0, 2000.0, 0.0], "end": [0.0, 2000.0, 0.0], "riser_count": 9 }
            ],
            "landings": [{
                "elevation": 1500.0,
                "thickness": 180.0,
                "boundary": [
                    { "type": "line", "start": [2500.0, 0.0, 1500.0], "end": [3700.0, 0.0, 1500.0] },
                    { "type": "line", "start": [3700.0, 0.0, 1500.0], "end": [3700.0, 2600.0, 1500.0] },
                    { "type": "line", "start": [3700.0, 2600.0, 1500.0], "end": [2500.0, 2600.0, 1500.0] },
                    { "type": "line", "start": [2500.0, 2600.0, 1500.0], "end": [2500.0, 0.0, 1500.0] }
                ]
            }]
        });
        let um = build_stair_mesh(&u_stair, 1.0, &lvl_z).expect("u-stair mesh");
        assert!(mesh_is_closed(&um), "multi-run stair mesh must be watertight");
        assert!(mesh_signed_volume(&um) > 2e8);
    }

    #[test]
    fn ramp_mesh_curve_and_boundary_are_watertight() {
        let mut lvl_z = HashMap::new();
        lvl_z.insert("level 1".to_string(), 0.0);

        let ramp_curve = json!({
            "sync_key": "ramp/entry",
            "kind": "ramp",
            "level": "Level 1",
            "width": 1500.0,
            "thickness": 150.0,
            "height": 600.0,
            "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [7200.0, 0.0, 600.0] }
        });
        let rm = build_ramp_mesh(&ramp_curve, 1.0, &lvl_z).expect("ramp curve mesh");
        assert!(mesh_is_closed(&rm), "ramp curve mesh must be watertight");
        let expected_vol = 7200.0 * 1500.0 * 150.0;
        let got_vol = mesh_signed_volume(&rm);
        assert!(
            (got_vol - expected_vol).abs() / expected_vol < 0.02,
            "ramp volume mismatch: got {} vs {}",
            got_vol,
            expected_vol
        );

        let ramp_bnd = json!({
            "sync_key": "ramp/bnd",
            "kind": "ramp",
            "level": "Level 1",
            "thickness": 200.0,
            "height": 500.0,
            "boundary": [
                { "type": "line", "start": [0.0, 0.0, 0.0], "end": [6000.0, 0.0, 0.0] },
                { "type": "line", "start": [6000.0, 0.0, 0.0], "end": [6000.0, 1200.0, 0.0] },
                { "type": "line", "start": [6000.0, 1200.0, 0.0], "end": [0.0, 1200.0, 0.0] },
                { "type": "line", "start": [0.0, 1200.0, 0.0], "end": [0.0, 0.0, 0.0] }
            ],
            "slope_arrow": { "type": "line", "start": [0.0, 600.0, 0.0], "end": [6000.0, 600.0, 500.0] }
        });
        let rbm = build_ramp_mesh(&ramp_bnd, 1.0, &lvl_z).expect("ramp boundary mesh");
        assert!(mesh_is_closed(&rbm), "ramp boundary mesh must be watertight");
        assert!(mesh_signed_volume(&rbm) > 1e9);
    }

    #[test]
    fn railing_mesh_explicit_path_and_hosted_on_stair() {
        let mut lvl_z = HashMap::new();
        lvl_z.insert("level 1".to_string(), 0.0);
        lvl_z.insert("level 2".to_string(), 3000.0);

        let rail_path = json!({
            "sync_key": "rail/balcony",
            "kind": "railing",
            "level": "Level 1",
            "height": 1100.0,
            "thickness_mm": 50.0,
            "path": [
                { "type": "line", "start": [0.0, 0.0, 0.0], "end": [3600.0, 0.0, 0.0] }
            ]
        });
        let pm = build_railing_mesh(&rail_path, 1.0, &lvl_z, None).expect("railing path mesh");
        assert!(mesh_is_closed(&pm), "explicit path railing must be watertight");
        assert!(mesh_signed_volume(&pm) > 1e6);

        let stair = json!({
            "sync_key": "stair/main",
            "kind": "stair",
            "level": "Level 1",
            "top_level": "Level 2",
            "start": [0.0, 0.0, 0.0],
            "end": [4500.0, 0.0, 0.0],
            "width": 1200.0
        });
        let flights = extract_stair_or_ramp_flights(&stair, 1.0, &lvl_z);
        assert_eq!(flights.len(), 1);

        let hosted_rail = json!({
            "sync_key": "rail/stair_left",
            "kind": "railing",
            "level": "Level 1",
            "host_sync_key": "stair/main",
            "side": "left",
            "height": 1100.0
        });
        let hm = build_railing_mesh(&hosted_rail, 1.0, &lvl_z, Some(&flights))
            .expect("hosted railing mesh");
        assert!(mesh_is_closed(&hm), "hosted railing mesh must be watertight");
        assert!(mesh_signed_volume(&hm) > 1e6);
        let max_z = hm.0.iter().map(|v| v[2]).fold(f64::NEG_INFINITY, f64::max);
        assert!(
            (max_z - 4100.0).abs() < 5.0,
            "hosted railing should climb to 3000 + 1100 = 4100 mm, got {}",
            max_z
        );
    }

    #[test]
    fn arc161_stair_flight_body_omits_top_riser_and_matches_waist_volume() {
        let mut lvl_z = HashMap::new();
        lvl_z.insert("l1".to_string(), 0.0);

        // 11 risers @ 150 mm = 1650 mm full rise, 10 treads @ 300 mm = 3000 mm run length, waist 180 mm
        let stair = json!({
            "sync_key": "stair/s0",
            "kind": "stair",
            "level": "L1",
            "base_offset": 1650.0,
            "height": 1650.0,
            "width": 1150.0,
            "riser_count": 11,
            "tread_depth": 300.0,
            "waist_thickness": 180.0,
            "runs": [{
                "type": "straight",
                "start": [0.0, 2000.0, 1650.0],
                "end": [3000.0, 2000.0, 1650.0],
                "width": 1150.0,
                "riser_count": 11,
                "base_elevation": 1650.0
            }]
        });

        let m = build_stair_mesh(&stair, 1.0, &lvl_z).expect("stair mesh");
        assert!(mesh_is_closed(&m), "stair mesh must be watertight");
        let min_z = m.0.iter().map(|v| v[2]).fold(f64::INFINITY, f64::min);
        let max_z = m.0.iter().map(|v| v[2]).fold(f64::NEG_INFINITY, f64::max);
        assert!((min_z - 1650.0).abs() < 1e-6, "min_z={min_z}");
        // Top tread sits one riser (150 mm) below full rise (1650 + 1650 - 150 = 3150)
        assert!((max_z - 3150.0).abs() < 1e-6, "max_z={max_z}");

        // Exact analytical volume for 10 treads (300x150) over 180 mm waist, width 1150 mm
        let down = 180.0 * (1.0_f64 + 0.5 * 0.5).sqrt();
        let s_cross = down / 0.5;
        let expected_area = 300.0 * 150.0 * 55.0 - 0.5 * (3000.0 - s_cross) * (1500.0 - down);
        let expected_vol = expected_area * 1150.0;
        let got_vol = mesh_signed_volume(&m);
        assert!(
            (got_vol - expected_vol).abs() / expected_vol < 1e-4,
            "volume mismatch: got {got_vol} vs expected {expected_vol}"
        );

        // Hosted flight walk line still climbs the full rise (1650 -> 3300) for railings
        let flights = extract_stair_or_ramp_flights(&stair, 1.0, &lvl_z);
        assert_eq!(flights.len(), 1);
        assert!((flights[0].p0[2] - 1650.0).abs() < 1e-6);
        assert!((flights[0].p1[2] - 3300.0).abs() < 1e-6);
    }

    #[test]
    fn arc162_low_heights_are_not_silently_clamped_to_100mm() {
        let mut lvl_z = HashMap::new();
        lvl_z.insert("l1".to_string(), 0.0);

        // Walls below 10 mm and below 100 mm resolve to exact height
        let wall_5 = json!({ "kind": "wall", "level": "L1", "height": 5.0 });
        assert!(
            (resolve_constrained_height_mm(&wall_5, 0.0, &lvl_z, 1.0, 3000.0) - 5.0).abs() < 1e-6
        );
        let wall_14 = json!({ "kind": "wall", "level": "L1", "height": 14.2 });
        assert!(
            (resolve_constrained_height_mm(&wall_14, 3000.0, &lvl_z, 1.0, 3000.0) - 14.2).abs()
                < 1e-6
        );

        // Low single-step stair (< 100 mm) keeps its exact height
        let low_stair = json!({
            "sync_key": "stair/low",
            "kind": "stair",
            "level": "L1",
            "height": 60.0,
            "width": 1000.0,
            "riser_count": 1,
            "start": [0.0, 0.0, 0.0],
            "end": [300.0, 0.0, 0.0],
            "waist_thickness": 20.0
        });
        let sm = build_stair_mesh(&low_stair, 1.0, &lvl_z).expect("low stair mesh");
        let sm_max_z = sm.0.iter().map(|v| v[2]).fold(f64::NEG_INFINITY, f64::max);
        assert!((sm_max_z - 60.0).abs() < 1e-6, "sm_max_z={sm_max_z}");

        // Low railing (< 100 mm) keeps its exact height and stays watertight
        let low_rail = json!({
            "sync_key": "rail/low",
            "kind": "railing",
            "level": "L1",
            "height": 60.0,
            "thickness_mm": 40.0,
            "path": [{ "type": "line", "start": [0.0, 0.0, 0.0], "end": [2000.0, 0.0, 0.0] }]
        });
        let rm = build_railing_mesh(&low_rail, 1.0, &lvl_z, None).expect("low rail mesh");
        assert!(mesh_is_closed(&rm), "low railing mesh must be watertight");
        let rm_min_z = rm.0.iter().map(|v| v[2]).fold(f64::INFINITY, f64::min);
        let rm_max_z = rm.0.iter().map(|v| v[2]).fold(f64::NEG_INFINITY, f64::max);
        assert!((rm_min_z - 0.0).abs() < 1e-6, "rm_min_z={rm_min_z}");
        assert!((rm_max_z - 60.0).abs() < 1e-6, "rm_max_z={rm_max_z}");
    }

    #[test]
    fn arc159_explicit_column_dims_exceeding_2500mm_ignore_type_name() {
        let pylon = json!({
            "kind": "column",
            "type_name": "Pylon_400x400",
            "width_mm": 250.0,
            "depth_mm": 5000.0
        });
        let res = resolve_column_dims_with_source(&pylon, 1.0, None);
        assert_eq!(res.width_mm, 250.0);
        assert_eq!(res.depth_mm, 5000.0);
        assert!(!res.used_default);

        let very_long = json!({
            "kind": "column",
            "type_name": "UnrelatedName",
            "width_mm": 300.0,
            "depth_mm": 12000.0
        });
        assert_eq!(resolve_column_dims_mm(&very_long, 1.0, None), (300.0, 12000.0));

        let unknown = json!({
            "kind": "column",
            "type_name": "Pylon_0"
        });
        let res_u = resolve_column_dims_with_source(&unknown, 1.0, None);
        assert!(res_u.used_default);
        assert_eq!((res_u.width_mm, res_u.depth_mm), (400.0, 400.0));
    }

    #[test]
    fn arc184_ramp_solid_per_run_slope_arc_and_sketched_runs() {
        let mut lvl_z = HashMap::new();
        lvl_z.insert("l1".to_string(), 0.0);
        lvl_z.insert("l2".to_string(), 3600.0);

        // 1. Solid-to-base wedge ramp: base_z = 0, top = 500, length = 5000, width = 1200
        let solid_ramp = json!({
            "sync_key": "ramp/solid",
            "kind": "ramp",
            "level": "L1",
            "width": 1200.0,
            "thickness": 200.0,
            "solid": true,
            "height": 500.0,
            "slope": 0.1,
            "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [5000.0, 0.0, 500.0] }
        });
        let sm = build_ramp_mesh(&solid_ramp, 1.0, &lvl_z).expect("solid ramp mesh");
        assert!(mesh_is_closed(&sm), "solid ramp must be watertight");
        let min_z = sm.0.iter().map(|v| v[2]).fold(f64::INFINITY, f64::min);
        let max_z = sm.0.iter().map(|v| v[2]).fold(f64::NEG_INFINITY, f64::max);
        assert!((min_z - 0.0).abs() < 1e-6, "min_z={min_z}");
        assert!((max_z - 500.0).abs() < 1e-6, "max_z={max_z}");
        let expected_wedge_vol = 0.5 * 5000.0 * 500.0 * 1200.0;
        let got_wedge_vol = mesh_signed_volume(&sm);
        assert!(
            (got_wedge_vol - expected_wedge_vol).abs() / expected_wedge_vol < 1e-4,
            "wedge volume {got_wedge_vol} vs {expected_wedge_vol}"
        );

        // 2. Multi-run ramp with different per-run slopes must NOT override run Z with proportional split
        let multi_slope = json!({
            "sync_key": "ramp/multi",
            "kind": "ramp",
            "level": "L2",
            "width": 1500.0,
            "thickness": 200.0,
            "height": 780.0,
            "slope": 0.05,
            "runs": [
                {
                    "type": "straight",
                    "start": [0.0, 0.0, 3600.0],
                    "end": [6000.0, 0.0, 3900.0],
                    "width": 1500.0,
                    "base_elevation": 3600.0,
                    "height": 300.0,
                    "slope": 0.05
                },
                {
                    "type": "straight",
                    "start": [7500.0, 0.0, 3900.0],
                    "end": [13500.0, 0.0, 4380.0],
                    "width": 1500.0,
                    "base_elevation": 3900.0,
                    "height": 480.0,
                    "slope": 0.08
                }
            ]
        });
        let mm = build_ramp_mesh(&multi_slope, 1.0, &lvl_z).expect("multi-slope ramp");
        assert!(mesh_is_closed(&mm));
        let mm_max_z = mm.0.iter().map(|v| v[2]).fold(f64::NEG_INFINITY, f64::max);
        assert!((mm_max_z - 4380.0).abs() < 1e-3, "mm_max_z={mm_max_z}");

        // 3. Curved 90 deg arc ramp (both slab and solid-to-base)
        let r = 3000.0_f64;
        let mid_pt = [r * (1.0 - std::f64::consts::FRAC_1_SQRT_2), r * std::f64::consts::FRAC_1_SQRT_2, 117.8];
        let arc_slab = json!({
            "sync_key": "ramp/arc_slab",
            "kind": "ramp",
            "level": "L1",
            "width": 1200.0,
            "thickness": 200.0,
            "height": 235.6,
            "slope": 0.05,
            "curve": { "type": "arc", "start": [0.0, 0.0, 0.0], "mid": mid_pt, "end": [r, r, 235.6] }
        });
        let am = build_ramp_mesh(&arc_slab, 1.0, &lvl_z).expect("arc slab ramp");
        assert!(mesh_is_closed(&am), "curved slab ramp must be watertight");
        let expected_arc_vol = (std::f64::consts::FRAC_PI_2 * r) * 1200.0 * 200.0;
        let got_arc_vol = mesh_signed_volume(&am);
        assert!(
            (got_arc_vol - expected_arc_vol).abs() / expected_arc_vol < 0.01,
            "arc slab volume {got_arc_vol} vs {expected_arc_vol}"
        );

        let mut arc_solid = arc_slab.clone();
        arc_solid["solid"] = json!(true);
        let asm = build_ramp_mesh(&arc_solid, 1.0, &lvl_z).expect("arc solid ramp");
        assert!(mesh_is_closed(&asm), "curved solid ramp must be watertight");
        let asm_min_z = asm.0.iter().map(|v| v[2]).fold(f64::INFINITY, f64::min);
        assert!((asm_min_z - 0.0).abs() < 1e-6);

        // 4. Sketched run boundary (trapezoidal mitred flight)
        let sketched_run = json!({
            "sync_key": "ramp/sketched",
            "kind": "ramp",
            "level": "L1",
            "width": 1200.0,
            "thickness": 200.0,
            "height": 250.0,
            "runs": [{
                "type": "sketched",
                "start": [0.0, 0.0, 0.0],
                "end": [5000.0, 0.0, 250.0],
                "width": 1200.0,
                "base_elevation": 0.0,
                "height": 250.0,
                "boundary": [
                    { "type": "line", "start": [0.0, -600.0, 0.0], "end": [5600.0, -600.0, 0.0] },
                    { "type": "line", "start": [5600.0, -600.0, 0.0], "end": [4400.0, 600.0, 0.0] },
                    { "type": "line", "start": [4400.0, 600.0, 0.0], "end": [0.0, 600.0, 0.0] },
                    { "type": "line", "start": [0.0, 600.0, 0.0], "end": [0.0, -600.0, 0.0] }
                ]
            }]
        });
        let skm = build_ramp_mesh(&sketched_run, 1.0, &lvl_z).expect("sketched run ramp");
        assert!(mesh_is_closed(&skm), "sketched run ramp must be watertight");
        assert!(mesh_signed_volume(&skm) > 1e9);
    }
}

mod wall_profile_tests {
    use super::*;
    use crate::bpv1::{pack_ir_to_bpv1, PackOptions};
    use crate::csg::{mesh_is_closed, mesh_signed_volume};
    use crate::scene::{ir_to_viewer_scene, SceneOptions};
    use crate::v03::IrV03Context;
    use crate::wall_joins::build_plain_wall_meshes;
    use serde_json::json;

    fn gable_profile_ccw() -> Value {
        json!([
            { "type": "line", "start": [0.0, 0.0, 0.0], "end": [6000.0, 0.0, 0.0] },
            { "type": "line", "start": [6000.0, 0.0, 0.0], "end": [3000.0, 0.0, 3000.0] },
            { "type": "line", "start": [3000.0, 0.0, 3000.0], "end": [0.0, 0.0, 0.0] }
        ])
    }

    fn gable_profile_cw() -> Value {
        json!([
            { "type": "line", "start": [0.0, 0.0, 0.0], "end": [3000.0, 0.0, 3000.0] },
            { "type": "line", "start": [3000.0, 0.0, 3000.0], "end": [6000.0, 0.0, 0.0] },
            { "type": "line", "start": [6000.0, 0.0, 0.0], "end": [0.0, 0.0, 0.0] }
        ])
    }

    #[test]
    fn arc225_gable_wall_axis_aligned_volume_and_profile_precedence_over_curve() {
        let expected_vol = 0.5 * 6000.0 * 3000.0 * 200.0;

        for (label, profile_val, with_curve) in [
            ("ccw_profile_only", gable_profile_ccw(), false),
            ("cw_profile_only", gable_profile_cw(), false),
            ("ccw_profile_and_curve", gable_profile_ccw(), true),
            ("cw_profile_and_curve", gable_profile_cw(), true),
        ] {
            let mut wall = json!({
                "sync_key": "wall/gable",
                "kind": "wall",
                "level": "Level 1",
                "thickness_mm": 200.0,
                "height": 3000.0,
                "profile": profile_val
            });
            if with_curve {
                wall["curve"] = json!({
                    "type": "line",
                    "start": [0.0, 0.0, 0.0],
                    "end": [6000.0, 0.0, 0.0]
                });
            }
            let doc = json!({
                "schema_version": "0.4",
                "units": "mm",
                "elements": [
                    { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
                    wall
                ]
            });

            let mut lvl_z = HashMap::new();
            lvl_z.insert("level 1".to_string(), 0.0);
            let ctx = IrV03Context::from_doc(&doc, 1.0, &lvl_z);
            let hw = ctx.host_walls.get("wall/gable").expect("host wall present");
            assert!(hw.profile.is_some(), "{label}: profile must be populated");

            let meshes = build_plain_wall_meshes("wall/gable", hw, &ctx);
            assert_eq!(meshes.len(), 1, "{label}: expected 1 mesh");
            assert!(mesh_is_closed(&meshes[0]), "{label}: mesh must be closed");
            let vol = mesh_signed_volume(&meshes[0]);
            assert!(
                (vol - expected_vol).abs() / expected_vol < 1e-6,
                "{label}: vol={vol} expected={expected_vol}"
            );

            // Check tight AABB: X in [0, 6000], Y in [-100, 100], Z in [0, 3000]
            let mut mn = [f64::INFINITY; 3];
            let mut mx = [f64::NEG_INFINITY; 3];
            for v in &meshes[0].0 {
                for k in 0..3 {
                    mn[k] = mn[k].min(v[k]);
                    mx[k] = mx[k].max(v[k]);
                }
            }
            assert!((mn[0] - 0.0).abs() < 1e-3 && (mx[0] - 6000.0).abs() < 1e-3);
            assert!((mn[1] - (-100.0)).abs() < 1e-3 && (mx[1] - 100.0).abs() < 1e-3);
            assert!((mn[2] - 0.0).abs() < 1e-3 && (mx[2] - 3000.0).abs() < 1e-3);

            // Verify BPV1 pack + ViewerScenePayload also emit the exact triangular gable mesh
            let (bpv1_bytes, stats) = pack_ir_to_bpv1(&doc, &PackOptions::default()).expect("bpv1");
            assert!(!bpv1_bytes.is_empty());
            assert_eq!(stats.elements, 1);

            let scene = ir_to_viewer_scene(&doc, None, None, &SceneOptions::default());
            let els = scene["elements"].as_array().expect("scene elements");
            let w_el = els
                .iter()
                .find(|e| e["sync_key"] == "wall/gable")
                .expect("wall in viewer scene");
            let m0 = &w_el["meshes"].as_array().expect("meshes")[0];
            let flat_v = m0["vertices"].as_array().expect("verts");
            let flat_i = m0["indices"].as_array().expect("indices");
            let verts_mm: Vec<[f64; 3]> = flat_v
                .as_chunks::<3>()
                .0
                .iter()
                .map(|c| {
                    [
                        c[0].as_f64().unwrap_or(0.0) * 1000.0,
                        c[1].as_f64().unwrap_or(0.0) * 1000.0,
                        c[2].as_f64().unwrap_or(0.0) * 1000.0,
                    ]
                })
                .collect();
            let tris: Vec<[u32; 3]> = flat_i
                .as_chunks::<3>()
                .0
                .iter()
                .map(|c| {
                    [
                        c[0].as_u64().unwrap_or(0) as u32,
                        c[1].as_u64().unwrap_or(0) as u32,
                        c[2].as_u64().unwrap_or(0) as u32,
                    ]
                })
                .collect();
            let scene_vol = mesh_signed_volume(&(verts_mm, tris));
            assert!(
                (scene_vol - expected_vol).abs() / expected_vol < 1e-4,
                "{label}: viewer scene vol={scene_vol} expected={expected_vol}"
            );
            assert_eq!(w_el["dimensions"]["length_mm"], json!(6000.0));
            assert_eq!(w_el["dimensions"]["height_mm"], json!(3000.0));
        }
    }

    #[test]
    fn arc225_rotated_37_deg_gable_wall_exact_volume_and_tight_bounds() {
        let angle = 37.0_f64.to_radians();
        let (sin_a, cos_a) = angle.sin_cos();
        let rot = |u: f64, z: f64| -> [f64; 3] { [1000.0 + u * cos_a, 2000.0 + u * sin_a, z] };

        let p0 = rot(0.0, 0.0);
        let p1 = rot(6000.0, 0.0);
        let apex = rot(3000.0, 3000.0);

        let prof_segs = vec![
            json!({ "type": "line", "start": p0, "end": p1 }),
            json!({ "type": "line", "start": p1, "end": apex }),
            json!({ "type": "line", "start": apex, "end": p0 }),
        ];

        let prof = parse_wall_profile_2d(&prof_segs, None, 1.0).expect("parsed rotated profile");
        let mesh = extrude_wall_profile_mesh(&prof, 200.0, &[]).expect("extruded rotated mesh");
        assert!(mesh_is_closed(&mesh), "rotated gable mesh must be closed");

        let expected_vol = 0.5 * 6000.0 * 3000.0 * 200.0;
        let vol = mesh_signed_volume(&mesh);
        assert!(
            (vol - expected_vol).abs() / expected_vol < 1e-6,
            "rotated vol={vol} expected={expected_vol}"
        );

        // Verify tight rotated geometry: every vertex must lie within ±100 mm perpendicular to wall plane
        // (an axis_box would bloat perpendicular thickness to thousands of mm!).
        let wall_normal_xy = [-sin_a, cos_a];
        let mut max_perp = 0.0_f64;
        for v in &mesh.0 {
            let perp = ((v[0] - 1000.0) * wall_normal_xy[0] + (v[1] - 2000.0) * wall_normal_xy[1]).abs();
            max_perp = max_perp.max(perp);
            // Also verify no vertex exists above the triangular gable roof slope!
            let along = (v[0] - 1000.0) * cos_a + (v[1] - 2000.0) * sin_a;
            let slope_z = 3000.0 - (along - 3000.0).abs();
            assert!(
                v[2] <= slope_z + 1e-3,
                "vertex {:?} exceeds gable slope_z={slope_z}",
                v
            );
        }
        assert!(
            (max_perp - 100.0).abs() < 1e-3,
            "max perpendicular offset must be 100 mm, got {max_perp}"
        );
    }

    #[test]
    fn arc225_gable_wall_with_hosted_window_door_and_neighbor_join_guard() {
        let doc = json!({
            "schema_version": "0.4",
            "units": "mm",
            "elements": [
                { "sync_key": "lvl/1", "kind": "level", "name": "Level 1", "elevation": 0.0 },
                {
                    "sync_key": "wall/gable_win",
                    "kind": "wall",
                    "level": "Level 1",
                    "thickness_mm": 200.0,
                    "join_ends": true,
                    "profile": gable_profile_ccw(),
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [6000.0, 0.0, 0.0] }
                },
                // Orthogonal wall with join_ends=true meeting at [0,0,0]: must NOT corrupt the gable profile wall!
                {
                    "sync_key": "wall/orth",
                    "kind": "wall",
                    "level": "Level 1",
                    "thickness_mm": 200.0,
                    "height": 3000.0,
                    "join_ends": true,
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [0.0, 4000.0, 0.0] }
                },
                // Strictly interior 1200x1000 window opening centered in the gable triangle
                {
                    "sync_key": "op/win_1",
                    "kind": "opening",
                    "host_sync_key": "wall/gable_win",
                    "boundary": [
                        { "type": "line", "start": [2400.0, 0.0, 600.0], "end": [3600.0, 0.0, 600.0] },
                        { "type": "line", "start": [3600.0, 0.0, 600.0], "end": [3600.0, 0.0, 1600.0] },
                        { "type": "line", "start": [3600.0, 0.0, 1600.0], "end": [2400.0, 0.0, 1600.0] },
                        { "type": "line", "start": [2400.0, 0.0, 1600.0], "end": [2400.0, 0.0, 600.0] }
                    ]
                },
                // Second gable wall with a floor-touching hosted door (sill_height = 0)
                {
                    "sync_key": "wall/gable_door",
                    "kind": "wall",
                    "level": "Level 1",
                    "thickness_mm": 200.0,
                    "profile": [
                        { "type": "line", "start": [10000.0, 0.0, 0.0], "end": [16000.0, 0.0, 0.0] },
                        { "type": "line", "start": [16000.0, 0.0, 0.0], "end": [13000.0, 0.0, 3000.0] },
                        { "type": "line", "start": [13000.0, 0.0, 3000.0], "end": [10000.0, 0.0, 0.0] }
                    ]
                },
                {
                    "sync_key": "door/d1",
                    "kind": "door",
                    "host_sync_key": "wall/gable_door",
                    "level": "Level 1",
                    "location": [13000.0, 0.0, 0.0],
                    "sill_height": 0.0,
                    "width_mm": 1000.0,
                    "height_mm": 2000.0
                }
            ]
        });

        let mut lvl_z = HashMap::new();
        lvl_z.insert("level 1".to_string(), 0.0);
        let ctx = IrV03Context::from_doc(&doc, 1.0, &lvl_z);

        // 1. Gable with interior window opening
        let hw_win = &ctx.host_walls["wall/gable_win"];
        let meshes_win = build_plain_wall_meshes("wall/gable_win", hw_win, &ctx);
        assert_eq!(meshes_win.len(), 1);
        assert!(mesh_is_closed(&meshes_win[0]));
        let vol_win = mesh_signed_volume(&meshes_win[0]);
        let exp_win = (0.5 * 6000.0 * 3000.0 - 1200.0 * 1000.0) * 200.0;
        assert!(
            (vol_win - exp_win).abs() / exp_win < 1e-6,
            "gable+window vol={vol_win} expected={exp_win}"
        );
        // Must not be extended past x=0 by wall_joins
        let min_x = meshes_win[0]
            .0
            .iter()
            .map(|v| v[0])
            .fold(f64::INFINITY, f64::min);
        assert!((min_x - 0.0).abs() < 1e-3, "profile wall extended to min_x={min_x}");

        // 2. Gable with floor-touching door opening (CSG boundary-cut path)
        let hw_door = &ctx.host_walls["wall/gable_door"];
        let meshes_door = build_plain_wall_meshes("wall/gable_door", hw_door, &ctx);
        assert_eq!(meshes_door.len(), 1);
        assert!(mesh_is_closed(&meshes_door[0]));
        let vol_door = mesh_signed_volume(&meshes_door[0]);
        let exp_door = (0.5 * 6000.0 * 3000.0 - 1000.0 * 2000.0) * 200.0;
        assert!(
            (vol_door - exp_door).abs() / exp_door < 1e-4,
            "gable+door vol={vol_door} expected={exp_door}"
        );
    }

    #[test]
    fn arc225_concave_stepped_and_arched_nurbs_wall_profiles() {
        // 1. Concave L-shaped stepped wall profile: 4000x3000 minus upper-right 2000x1500 notch
        let stepped = vec![
            json!({ "type": "line", "start": [0.0, 0.0, 0.0], "end": [4000.0, 0.0, 0.0] }),
            json!({ "type": "line", "start": [4000.0, 0.0, 0.0], "end": [4000.0, 0.0, 1500.0] }),
            json!({ "type": "line", "start": [4000.0, 0.0, 1500.0], "end": [2000.0, 0.0, 1500.0] }),
            json!({ "type": "line", "start": [2000.0, 0.0, 1500.0], "end": [2000.0, 0.0, 3000.0] }),
            json!({ "type": "line", "start": [2000.0, 0.0, 3000.0], "end": [0.0, 0.0, 3000.0] }),
            json!({ "type": "line", "start": [0.0, 0.0, 3000.0], "end": [0.0, 0.0, 0.0] }),
        ];
        let prof_s = parse_wall_profile_2d(&stepped, None, 1.0).expect("stepped profile");
        let mesh_s = extrude_wall_profile_mesh(&prof_s, 250.0, &[]).expect("stepped mesh");
        assert!(mesh_is_closed(&mesh_s));
        let exp_s = (4000.0 * 3000.0 - 2000.0 * 1500.0) * 250.0;
        let vol_s = mesh_signed_volume(&mesh_s);
        assert!(
            (vol_s - exp_s).abs() / exp_s < 1e-6,
            "stepped vol={vol_s} exp={exp_s}"
        );

        // 2. Arched-top wall profile: 2000x2000 base + semicircular arch of radius 1000
        let arched = vec![
            json!({ "type": "line", "start": [0.0, 0.0, 0.0], "end": [2000.0, 0.0, 0.0] }),
            json!({ "type": "line", "start": [2000.0, 0.0, 0.0], "end": [2000.0, 0.0, 2000.0] }),
            json!({ "type": "arc", "start": [2000.0, 0.0, 2000.0], "mid": [1000.0, 0.0, 3000.0], "end": [0.0, 0.0, 2000.0] }),
            json!({ "type": "line", "start": [0.0, 0.0, 2000.0], "end": [0.0, 0.0, 0.0] }),
        ];
        let prof_a = parse_wall_profile_2d(&arched, None, 1.0).expect("arched profile");
        let mesh_a = extrude_wall_profile_mesh(&prof_a, 200.0, &[]).expect("arched mesh");
        assert!(mesh_is_closed(&mesh_a));
        let exp_a = (2000.0 * 2000.0 + 0.5 * std::f64::consts::PI * 1000.0 * 1000.0) * 200.0;
        let vol_a = mesh_signed_volume(&mesh_a);
        assert!(
            (vol_a - exp_a).abs() / exp_a < 0.01,
            "arched vol={vol_a} exp={exp_a}"
        );

        // 3. Parabolic quadratic NURBS-top wall profile: z(x) = 2000 + 4*1000*(t*(1-t)) over x in [0, 4000]
        // Quadratic Bezier with control points (0,0,2000), (2000,0,4000), (4000,0,2000):
        // area under parabola above z=2000 is (2/3) * 4000 * 1000 (apex at z=3000)
        let nurbs_top = vec![
            json!({ "type": "line", "start": [0.0, 0.0, 0.0], "end": [4000.0, 0.0, 0.0] }),
            json!({ "type": "line", "start": [4000.0, 0.0, 0.0], "end": [4000.0, 0.0, 2000.0] }),
            json!({
                "type": "nurbs",
                "degree": 2,
                "control_points": [[4000.0, 0.0, 2000.0], [2000.0, 0.0, 4000.0], [0.0, 0.0, 2000.0]],
                "knots": [0.0, 0.0, 0.0, 1.0, 1.0, 1.0]
            }),
            json!({ "type": "line", "start": [0.0, 0.0, 2000.0], "end": [0.0, 0.0, 0.0] }),
        ];
        let prof_n = parse_wall_profile_2d(&nurbs_top, None, 1.0).expect("nurbs profile");
        let mesh_n = extrude_wall_profile_mesh(&prof_n, 200.0, &[]).expect("nurbs mesh");
        assert!(mesh_is_closed(&mesh_n));
        let exp_n = (4000.0 * 2000.0 + (2.0 / 3.0) * 4000.0 * 1000.0) * 200.0;
        let vol_n = mesh_signed_volume(&mesh_n);
        assert!(
            (vol_n - exp_n).abs() / exp_n < 0.01,
            "nurbs vol={vol_n} exp={exp_n}"
        );
    }
}
