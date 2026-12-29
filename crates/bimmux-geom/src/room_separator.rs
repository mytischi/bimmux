//! Room separation lines (`room_separator`): thin vertical preview strips in 3D and plan-cut views.
//!
//! Supports Scene/BIM IR v0.3/v0.4 `curve` (`line` / `arc` / `nurbs`) as well as direct top-level
//! `start` + `end` endpoints (2D or 3D), resolving vertical placement from `level` elevation and
//! optional `base_offset`.

use crate::primitives::{
    arc_wall_prism, box_prism_along_segment, fit_arc_2d, merge_raw_meshes, positive_f64, RawMesh,
};
use serde_json::Value;
use std::collections::HashMap;

/// Default strip width in mm (thin enough to read as a crisp boundary line in 3D and plan-cut).
pub const ROOM_SEPARATOR_THICKNESS_MM: f64 = 24.0;
/// Default strip height above floor level in mm when the element has no explicit `height`.
pub const ROOM_SEPARATOR_DEFAULT_HEIGHT_MM: f64 = 120.0;
const MIN_SEG_LEN_MM: f64 = 1.0;
const ARC_CHORD_TOL_MM: f64 = 5.0;

#[derive(Debug, Clone)]
enum ParsedSeparatorCurve {
    Line([f64; 3], [f64; 3]),
    Arc([f64; 3], [f64; 3], [f64; 3]),
    Polyline(Vec<[f64; 3]>),
}

/// Parse a 2D `[x, y]` or 3D `[x, y, z]` JSON point into mm, also reporting whether Z was explicit.
fn parse_pt_xy_or_xyz(v: &Value, scale: f64) -> Option<([f64; 3], bool)> {
    let arr = v.as_array()?;
    if arr.len() < 2 {
        return None;
    }
    let x = arr.first()?.as_f64()?;
    let y = arr.get(1)?.as_f64()?;
    if !x.is_finite() || !y.is_finite() {
        return None;
    }
    let (z, has_z) = match arr.get(2).and_then(Value::as_f64) {
        Some(zv) if zv.is_finite() => (zv * scale, true),
        _ => (0.0, false),
    };
    Some(([x * scale, y * scale, z], has_z))
}

fn resolve_separator_z_mm(
    el: &Value,
    scale: f64,
    level_z: &HashMap<String, f64>,
    raw_zs: &[(f64, bool)],
) -> f64 {
    let level = el.get("level").and_then(Value::as_str).unwrap_or("");
    let base_off = el
        .get("base_offset")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .unwrap_or(0.0)
        * scale;
    let lvl_z_opt = (!level.is_empty())
        .then(|| level_z.get(&level.to_lowercase()).copied())
        .flatten();

    if let Some(lvl_z) = lvl_z_opt {
        let target_z = lvl_z + base_off;
        let all_missing_or_zero_or_matching = raw_zs.iter().all(|&(z, has_z)| {
            !has_z || z.abs() < 1e-3 || (z - target_z).abs() < 1.0
        });
        if all_missing_or_zero_or_matching || base_off.abs() > 1e-3 {
            return target_z;
        }
    }

    raw_zs
        .first()
        .map(|&(z, _)| z + base_off)
        .unwrap_or(base_off)
}

fn parse_separator_curve(
    el: &Value,
    scale: f64,
    level_z: &HashMap<String, f64>,
) -> Option<ParsedSeparatorCurve> {
    if let Some(curve) = el.get("curve").and_then(Value::as_object) {
        let ctype = curve
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("line")
            .trim()
            .to_ascii_lowercase();
        match ctype.as_str() {
            "arc" => {
                let (mut p0, hz0) = parse_pt_xy_or_xyz(curve.get("start")?, scale)?;
                let (mut pm, hzm) = parse_pt_xy_or_xyz(curve.get("mid")?, scale)?;
                let (mut p1, hz1) = parse_pt_xy_or_xyz(curve.get("end")?, scale)?;
                let z = resolve_separator_z_mm(
                    el,
                    scale,
                    level_z,
                    &[(p0[2], hz0), (pm[2], hzm), (p1[2], hz1)],
                );
                p0[2] = z;
                pm[2] = z;
                p1[2] = z;
                if (p1[0] - p0[0]).hypot(p1[1] - p0[1]) < MIN_SEG_LEN_MM
                    && (pm[0] - p0[0]).hypot(pm[1] - p0[1]) < MIN_SEG_LEN_MM
                {
                    return None;
                }
                return Some(ParsedSeparatorCurve::Arc(p0, pm, p1));
            }
            "nurbs" => {
                let cps = curve.get("control_points")?.as_array()?;
                let parsed: Vec<([f64; 3], bool)> = cps
                    .iter()
                    .filter_map(|p| parse_pt_xy_or_xyz(p, scale))
                    .collect();
                if parsed.len() < 2 {
                    return None;
                }
                let raw_zs: Vec<(f64, bool)> = parsed.iter().map(|(p, hz)| (p[2], *hz)).collect();
                let z = resolve_separator_z_mm(el, scale, level_z, &raw_zs);
                let mut pts = Vec::with_capacity(parsed.len());
                for (mut p, _) in parsed {
                    p[2] = z;
                    if pts
                        .last()
                        .is_none_or(|prev: &[f64; 3]| (p[0] - prev[0]).hypot(p[1] - prev[1]) >= MIN_SEG_LEN_MM)
                    {
                        pts.push(p);
                    }
                }
                if pts.len() < 2 {
                    return None;
                }
                return Some(ParsedSeparatorCurve::Polyline(pts));
            }
            _ => {
                let (mut p0, hz0) = parse_pt_xy_or_xyz(curve.get("start")?, scale)?;
                let (mut p1, hz1) = parse_pt_xy_or_xyz(curve.get("end")?, scale)?;
                if (p1[0] - p0[0]).hypot(p1[1] - p0[1]) < MIN_SEG_LEN_MM {
                    return None;
                }
                let z = resolve_separator_z_mm(el, scale, level_z, &[(p0[2], hz0), (p1[2], hz1)]);
                p0[2] = z;
                p1[2] = z;
                return Some(ParsedSeparatorCurve::Line(p0, p1));
            }
        }
    }

    // Fallback: direct top-level `start` + `end` fields (2D or 3D)
    let (mut p0, hz0) = parse_pt_xy_or_xyz(el.get("start")?, scale)?;
    let (mut p1, hz1) = parse_pt_xy_or_xyz(el.get("end")?, scale)?;
    if (p1[0] - p0[0]).hypot(p1[1] - p0[1]) < MIN_SEG_LEN_MM {
        return None;
    }
    let z = resolve_separator_z_mm(el, scale, level_z, &[(p0[2], hz0), (p1[2], hz1)]);
    p0[2] = z;
    p1[2] = z;
    Some(ParsedSeparatorCurve::Line(p0, p1))
}

/// Preview strip height in mm.
pub fn room_separator_height_mm(el: &Value, scale: f64) -> f64 {
    positive_f64(el.get("height"))
        .map(|h| (h * scale).clamp(20.0, 4000.0))
        .unwrap_or(ROOM_SEPARATOR_DEFAULT_HEIGHT_MM)
}

/// Build a closed thin vertical preview strip mesh in mm for a `room_separator` element.
pub fn build_room_separator_mesh(
    el: &Value,
    scale: f64,
    level_z: &HashMap<String, f64>,
) -> Option<RawMesh> {
    let parsed = parse_separator_curve(el, scale, level_z)?;
    let height_mm = room_separator_height_mm(el, scale);
    match parsed {
        ParsedSeparatorCurve::Line(p0, p1) => {
            box_prism_along_segment(p0, p1, ROOM_SEPARATOR_THICKNESS_MM, 0.0, height_mm)
        }
        ParsedSeparatorCurve::Arc(p0, pm, p1) => {
            arc_wall_prism(p0, pm, p1, ROOM_SEPARATOR_THICKNESS_MM, 0.0, height_mm)
        }
        ParsedSeparatorCurve::Polyline(pts) => {
            let mut seg_meshes = Vec::new();
            for w in pts.windows(2) {
                if let Some(m) =
                    box_prism_along_segment(w[0], w[1], ROOM_SEPARATOR_THICKNESS_MM, 0.0, height_mm)
                {
                    seg_meshes.push(m);
                }
            }
            merge_raw_meshes(seg_meshes)
        }
    }
}

/// 3D line segment in model millimeters `(start, end)`.
pub type Segment3 = ([f64; 3], [f64; 3]);

/// Centerline segments in mm (at the strip top elevation so plan-cut lines stay above floor slabs)
/// plus total horizontal length in mm.
pub fn room_separator_centerline_segments_mm(
    el: &Value,
    scale: f64,
    level_z: &HashMap<String, f64>,
) -> (Vec<Segment3>, Option<f64>) {
    let Some(parsed) = parse_separator_curve(el, scale, level_z) else {
        return (Vec::new(), None);
    };
    let z_lift = 10.0;
    match parsed {
        ParsedSeparatorCurve::Line(p0, p1) => {
            let len = (p1[0] - p0[0]).hypot(p1[1] - p0[1]);
            (
                vec![([p0[0], p0[1], p0[2] + z_lift], [p1[0], p1[1], p1[2] + z_lift])],
                Some(len),
            )
        }
        ParsedSeparatorCurve::Arc(p0, pm, p1) => {
            let Some(arc) = fit_arc_2d([p0[0], p0[1]], [pm[0], pm[1]], [p1[0], p1[1]]) else {
                let len = (p1[0] - p0[0]).hypot(p1[1] - p0[1]);
                return (
                    vec![([p0[0], p0[1], p0[2] + z_lift], [p1[0], p1[1], p1[2] + z_lift])],
                    Some(len),
                );
            };
            let step = 2.0 * (1.0 - (ARC_CHORD_TOL_MM / arc.radius).min(1.0)).acos();
            let n = if step.is_finite() && step > 1e-6 {
                (arc.sweep.abs() / step).ceil().clamp(6.0, 128.0) as usize
            } else {
                12
            };
            let z = p0[2] + z_lift;
            let mut segs = Vec::with_capacity(n);
            let mut prev = [p0[0], p0[1], z];
            for i in 1..=n {
                let cur = if i == n {
                    [p1[0], p1[1], z]
                } else {
                    let pt = arc.point_at_t(i as f64 / n as f64);
                    [pt[0], pt[1], z]
                };
                segs.push((prev, cur));
                prev = cur;
            }
            (segs, Some(arc.arc_length()))
        }
        ParsedSeparatorCurve::Polyline(pts) => {
            let mut segs = Vec::with_capacity(pts.len().saturating_sub(1));
            let mut total_len = 0.0;
            for w in pts.windows(2) {
                total_len += (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1]);
                segs.push((
                    [w[0][0], w[0][1], w[0][2] + z_lift],
                    [w[1][0], w[1][1], w[1][2] + z_lift],
                ));
            }
            (segs, (total_len > 0.0).then_some(total_len))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bpv1::{pack_ir_to_bpv1, PackOptions};
    use crate::csg::mesh_is_closed;
    use crate::scene::{ir_to_viewer_scene, SceneOptions};
    use crate::section::SectionCutPlane;
    use serde_json::json;

    #[test]
    fn builds_closed_strip_from_curve_line_and_level_elevation() {
        let mut lvl_z = HashMap::new();
        lvl_z.insert("level 2".to_string(), 3200.0);

        let el = json!({
            "sync_key": "rs/l2_lobby",
            "kind": "room_separator",
            "level": "Level 2",
            "curve": {
                "type": "line",
                "start": [0.0, 0.0, 0.0],
                "end": [4000.0, 0.0, 0.0]
            }
        });
        let mesh = build_room_separator_mesh(&el, 1.0, &lvl_z).expect("room_separator strip");
        assert!(mesh_is_closed(&mesh), "room_separator strip must be watertight");
        let min_z = mesh.0.iter().map(|v| v[2]).fold(f64::INFINITY, f64::min);
        let max_z = mesh.0.iter().map(|v| v[2]).fold(f64::NEG_INFINITY, f64::max);
        assert!((min_z - 3200.0).abs() < 1e-6, "min_z={min_z}");
        assert!(
            (max_z - (3200.0 + ROOM_SEPARATOR_DEFAULT_HEIGHT_MM)).abs() < 1e-6,
            "max_z={max_z}"
        );
    }

    #[test]
    fn builds_strip_from_top_level_start_end_2d_and_meter_units() {
        let mut lvl_z = HashMap::new();
        lvl_z.insert("l1".to_string(), 500.0);

        let el = json!({
            "sync_key": "rs/direct_2d",
            "kind": "room_separator",
            "level": "L1",
            "start": [1.0, 2.0],
            "end": [5.0, 2.0]
        });
        let mesh = build_room_separator_mesh(&el, 1000.0, &lvl_z).expect("2D start+end strip");
        assert!(mesh_is_closed(&mesh));
        let min_x = mesh.0.iter().map(|v| v[0]).fold(f64::INFINITY, f64::min);
        let max_x = mesh.0.iter().map(|v| v[0]).fold(f64::NEG_INFINITY, f64::max);
        let min_z = mesh.0.iter().map(|v| v[2]).fold(f64::INFINITY, f64::min);
        assert!((min_x - 1000.0).abs() < 1e-6);
        assert!((max_x - 5000.0).abs() < 1e-6);
        assert!((min_z - 500.0).abs() < 1e-6);
    }

    #[test]
    fn builds_curved_arc_room_separator_and_skips_degenerate_segment() {
        let lvl_z = HashMap::new();
        let arc_el = json!({
            "sync_key": "rs/arc",
            "kind": "room_separator",
            "curve": {
                "type": "arc",
                "start": [0.0, 0.0, 0.0],
                "mid": [1000.0, 1000.0, 0.0],
                "end": [2000.0, 0.0, 0.0]
            }
        });
        let mesh = build_room_separator_mesh(&arc_el, 1.0, &lvl_z).expect("arc strip");
        assert!(mesh_is_closed(&mesh));
        let (segs, len) = room_separator_centerline_segments_mm(&arc_el, 1.0, &lvl_z);
        assert!(segs.len() >= 6);
        let expected_len = std::f64::consts::PI * 1000.0;
        assert!((len.expect("arc length") - expected_len).abs() < 5.0);

        let deg_el = json!({
            "sync_key": "rs/zero",
            "kind": "room_separator",
            "start": [100.0, 100.0],
            "end": [100.0, 100.0]
        });
        assert!(build_room_separator_mesh(&deg_el, 1.0, &lvl_z).is_none());
    }

    #[test]
    fn scene_and_bpv1_render_room_separator_in_3d_and_plan_cut() {
        let doc = json!({
            "schema_version": "0.4",
            "units": "mm",
            "elements": [
                { "kind": "level", "sync_key": "lvl/1", "name": "Level 1", "elevation": 0.0 },
                { "kind": "level", "sync_key": "lvl/2", "name": "Level 2", "elevation": 3000.0 },
                {
                    "kind": "room_separator",
                    "sync_key": "rs/l1",
                    "level": "Level 1",
                    "curve": { "type": "line", "start": [0.0, 2000.0, 0.0], "end": [5000.0, 2000.0, 0.0] }
                },
                {
                    "kind": "room_separator",
                    "sync_key": "rs/l2",
                    "level": "Level 2",
                    "start": [0.0, 2000.0],
                    "end": [5000.0, 2000.0]
                }
            ]
        });

        let (_bpv1, stats) = pack_ir_to_bpv1(&doc, &PackOptions::default()).expect("pack bpv1");
        assert_eq!(stats.elements, 2);
        assert!(stats.triangles >= 24);

        let scene_3d = ir_to_viewer_scene(&doc, None, None, &SceneOptions::default());
        let els_3d = scene_3d["elements"].as_array().expect("elements");
        let rs1 = els_3d
            .iter()
            .find(|e| e["sync_key"] == "rs/l1")
            .expect("rs/l1 in scene");
        assert!(!rs1["meshes"].as_array().expect("meshes").is_empty());
        assert_eq!(rs1["lines"].as_array().expect("lines").len(), 1);
        assert_eq!(rs1["dimensions"]["length_mm"], 5000.0);

        // Horizontal plan cut at z=1500 mm keeps Level 1 separator visible and clips Level 2 above it.
        let scene_plan = ir_to_viewer_scene(
            &doc,
            None,
            None,
            &SceneOptions {
                section_plane: Some(SectionCutPlane::plan_cut(1500.0)),
                ..Default::default()
            },
        );
        let els_plan = scene_plan["elements"].as_array().expect("elements");
        let rs1_plan = els_plan
            .iter()
            .find(|e| e["sync_key"] == "rs/l1")
            .expect("rs/l1 in plan");
        let rs2_plan = els_plan
            .iter()
            .find(|e| e["sync_key"] == "rs/l2")
            .expect("rs/l2 in plan");
        assert!(!rs1_plan["meshes"].as_array().expect("meshes").is_empty());
        assert_eq!(rs1_plan["lines"].as_array().expect("lines").len(), 1);
        assert!(rs2_plan["meshes"].as_array().expect("meshes").is_empty());
        assert!(rs2_plan["lines"].as_array().expect("lines").is_empty());
    }
}
