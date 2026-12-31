//! Exact 3D extrusion roof solid mesh generator (ARC-250).
//!
//! Builds a watertight thickened shell solid from an open 3D profile curve chain
//! (lines and/or circular arcs) lying on a reference plane, swept along `normal`
//! from `extrusion_start` to `extrusion_end` with the roof's thickness (defaulting
//! to downward offset matching Revit `Document.Create.NewExtrusionRoof`).

use crate::bpv1::orient_closed_shells_outward;
use crate::primitives::{extruded_polygon_prism_with_holes, fit_arc_2d, parse_pt3, RawMesh};
use crate::roof::RoofGeomSummary;
use serde_json::Value;

const COORD_EPS: f64 = 1e-4;
const ARC_MAX_STEP_DEG: f64 = 5.0;
const MAX_MITER_RATIO: f64 = 4.0;

#[inline]
fn sub3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn normalize3(v: [f64; 3]) -> Option<[f64; 3]> {
    let len = dot3(v, v).sqrt();
    if !len.is_finite() || len < 1e-9 {
        return None;
    }
    Some([v[0] / len, v[1] / len, v[2] / len])
}

/// Returns `true` if the IR roof element defines an `extrusion` object with a non-empty `profile`.
pub fn roof_has_extrusion(el: &Value) -> bool {
    el.get("extrusion")
        .and_then(Value::as_object)
        .is_some_and(|ext| {
            ext.get("profile")
                .and_then(Value::as_array)
                .is_some_and(|a| !a.is_empty())
        })
}

struct ExtrusionFrame {
    origin: [f64; 3],
    u_axis: [f64; 3],
    v_axis: [f64; 3],
    normal: [f64; 3],
}

impl ExtrusionFrame {
    fn project_2d(&self, p: [f64; 3]) -> [f64; 2] {
        let d = sub3(p, self.origin);
        [dot3(d, self.u_axis), dot3(d, self.v_axis)]
    }

    fn unproject_3d(&self, u: f64, v: f64, w: f64) -> [f64; 3] {
        [
            self.origin[0] + u * self.u_axis[0] + v * self.v_axis[0] + w * self.normal[0],
            self.origin[1] + u * self.u_axis[1] + v * self.v_axis[1] + w * self.normal[1],
            self.origin[2] + u * self.u_axis[2] + v * self.v_axis[2] + w * self.normal[2],
        ]
    }
}

fn parse_extrusion_frame(ext: &serde_json::Map<String, Value>, scale: f64) -> Option<ExtrusionFrame> {
    let origin = parse_pt3(ext.get("origin")?, scale)?;
    let normal = normalize3(parse_pt3(ext.get("normal")?, 1.0)?)?;

    // Prefer world +Z as vertical profile axis `v_axis` orthogonalized against `normal`.
    let up_seed = if normal[2].abs() < 0.999 {
        [0.0, 0.0, 1.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let vn = dot3(up_seed, normal);
    let v_axis = normalize3([
        up_seed[0] - normal[0] * vn,
        up_seed[1] - normal[1] * vn,
        up_seed[2] - normal[2] * vn,
    ])?;

    let u_axis = ext
        .get("u_axis")
        .and_then(|v| parse_pt3(v, 1.0))
        .and_then(|raw_u| {
            let un = dot3(raw_u, normal);
            let uv = dot3(raw_u, v_axis);
            normalize3([
                raw_u[0] - normal[0] * un - v_axis[0] * uv,
                raw_u[1] - normal[1] * un - v_axis[1] * uv,
                raw_u[2] - normal[2] * un - v_axis[2] * uv,
            ])
        })
        .or_else(|| normalize3(cross3(normal, v_axis)))?;

    Some(ExtrusionFrame {
        origin,
        u_axis,
        v_axis,
        normal,
    })
}

struct SampledProfile2d {
    pts: Vec<[f64; 2]>,
    start_tangent: Option<[f64; 2]>,
    end_tangent: Option<[f64; 2]>,
}

fn sample_profile_curves_2d(
    profile: &[Value],
    frame: &ExtrusionFrame,
    scale: f64,
) -> SampledProfile2d {
    let mut pts: Vec<[f64; 2]> = Vec::new();
    let mut start_tangent: Option<[f64; 2]> = None;
    let mut end_tangent: Option<[f64; 2]> = None;
    let push_pt = |pts: &mut Vec<[f64; 2]>, p: [f64; 2]| {
        if !p[0].is_finite() || !p[1].is_finite() {
            return;
        }
        if pts
            .last()
            .is_some_and(|&last| (p[0] - last[0]).hypot(p[1] - last[1]) < COORD_EPS)
        {
            return;
        }
        pts.push(p);
    };

    for seg in profile {
        let Some(obj) = seg.as_object() else {
            continue;
        };
        let ctype = obj
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("line")
            .to_ascii_lowercase();
        match ctype.as_str() {
            "arc" => {
                let (Some(s), Some(m), Some(e)) = (
                    obj.get("start").and_then(|v| parse_pt3(v, scale)),
                    obj.get("mid").and_then(|v| parse_pt3(v, scale)),
                    obj.get("end").and_then(|v| parse_pt3(v, scale)),
                ) else {
                    continue;
                };
                let s2 = frame.project_2d(s);
                let m2 = frame.project_2d(m);
                let e2 = frame.project_2d(e);
                if let Some(arc) = fit_arc_2d(s2, m2, e2) {
                    let sign = arc.sweep.signum();
                    let a0 = arc.start_ang;
                    let a1 = arc.start_ang + arc.sweep;
                    let t0 = [-sign * a0.sin(), sign * a0.cos()];
                    let t1 = [-sign * a1.sin(), sign * a1.cos()];
                    if pts.is_empty() && start_tangent.is_none() {
                        start_tangent = Some(t0);
                    }
                    end_tangent = Some(t1);
                    let steps = ((arc.sweep.abs().to_degrees() / ARC_MAX_STEP_DEG).ceil() as usize)
                        .clamp(8, 64);
                    for step in 0..=steps {
                        push_pt(&mut pts, arc.point_at_t(step as f64 / steps as f64));
                    }
                } else {
                    push_pt(&mut pts, s2);
                    push_pt(&mut pts, m2);
                    push_pt(&mut pts, e2);
                    end_tangent = None;
                }
            }
            "nurbs" => {
                if let Some(cps) = obj.get("control_points").and_then(Value::as_array) {
                    for cp in cps {
                        if let Some(p) = parse_pt3(cp, scale) {
                            push_pt(&mut pts, frame.project_2d(p));
                        }
                    }
                    end_tangent = None;
                }
            }
            _ => {
                let (Some(s), Some(e)) = (
                    obj.get("start").and_then(|v| parse_pt3(v, scale)),
                    obj.get("end").and_then(|v| parse_pt3(v, scale)),
                ) else {
                    continue;
                };
                let s2 = frame.project_2d(s);
                let e2 = frame.project_2d(e);
                let len = (e2[0] - s2[0]).hypot(e2[1] - s2[1]);
                let line_t = (len >= COORD_EPS).then(|| [(e2[0] - s2[0]) / len, (e2[1] - s2[1]) / len]);
                if pts.is_empty() && start_tangent.is_none() {
                    start_tangent = line_t;
                }
                end_tangent = line_t;
                push_pt(&mut pts, s2);
                push_pt(&mut pts, e2);
            }
        }
    }

    SampledProfile2d {
        pts,
        start_tangent,
        end_tangent,
    }
}

/// Thicken an open 2D profile polyline into a closed cross-section polygon by `thickness_mm`.
/// When `thickness_up == false` (default, matching Revit `NewExtrusionRoof`), the polyline
/// represents the top surface and is offset downward (toward `-v`).
fn thicken_open_profile_2d(
    sampled: &SampledProfile2d,
    thickness_mm: f64,
    thickness_up: bool,
) -> Option<Vec<[f64; 2]>> {
    if sampled.pts.len() < 2 || !thickness_mm.is_finite() || thickness_mm <= COORD_EPS {
        return None;
    }

    let mut poly = sampled.pts.clone();
    let mut start_t = sampled.start_tangent;
    let mut end_t = sampled.end_tangent;
    let du_total = poly[poly.len() - 1][0] - poly[0][0];
    if du_total < -1e-6 {
        poly.reverse();
        let new_start = end_t.map(|t| [-t[0], -t[1]]);
        let new_end = start_t.map(|t| [-t[0], -t[1]]);
        start_t = new_start;
        end_t = new_end;
    }

    let mut cleaned: Vec<[f64; 2]> = Vec::with_capacity(poly.len());
    for p in poly {
        if cleaned
            .last()
            .is_none_or(|&last| (p[0] - last[0]).hypot(p[1] - last[1]) >= COORD_EPS)
        {
            cleaned.push(p);
        }
    }
    if cleaned.len() < 2 {
        return None;
    }
    let poly = cleaned;

    let seg_count = poly.len() - 1;
    let mut normals: Vec<[f64; 2]> = Vec::with_capacity(seg_count);
    let side = if thickness_up { -1.0 } else { 1.0 };
    let normal_from_tangent = |t: [f64; 2]| [side * t[1], -side * t[0]];

    for i in 0..seg_count {
        let dx = poly[i + 1][0] - poly[i][0];
        let dy = poly[i + 1][1] - poly[i][1];
        let len = dx.hypot(dy);
        normals.push(normal_from_tangent([dx / len, dy / len]));
    }

    let k = poly.len() - 1;
    let start_n = start_t.map(normal_from_tangent).unwrap_or(normals[0]);
    let end_n = end_t.map(normal_from_tangent).unwrap_or(normals[k - 1]);

    let mut offset_pts: Vec<[f64; 2]> = Vec::with_capacity(poly.len() + 4);
    offset_pts.push([
        poly[0][0] + thickness_mm * start_n[0],
        poly[0][1] + thickness_mm * start_n[1],
    ]);

    for i in 1..k {
        let n0 = normals[i - 1];
        let n1 = normals[i];
        let dot = n0[0] * n1[0] + n0[1] * n1[1];
        let denom = 1.0 + dot;
        let p = poly[i];
        if denom > 1e-4 {
            let bx = n0[0] + n1[0];
            let by = n0[1] + n1[1];
            let scale = thickness_mm / denom;
            let miter_len = (bx * scale).hypot(by * scale);
            if miter_len <= thickness_mm * MAX_MITER_RATIO {
                offset_pts.push([p[0] + bx * scale, p[1] + by * scale]);
            } else {
                offset_pts.push([p[0] + thickness_mm * n0[0], p[1] + thickness_mm * n0[1]]);
                offset_pts.push([p[0] + thickness_mm * n1[0], p[1] + thickness_mm * n1[1]]);
            }
        } else {
            offset_pts.push([p[0] + thickness_mm * n0[0], p[1] + thickness_mm * n0[1]]);
            offset_pts.push([p[0] + thickness_mm * n1[0], p[1] + thickness_mm * n1[1]]);
        }
    }

    offset_pts.push([
        poly[k][0] + thickness_mm * end_n[0],
        poly[k][1] + thickness_mm * end_n[1],
    ]);

    let mut section = Vec::with_capacity(poly.len() + offset_pts.len());
    section.extend_from_slice(&poly);
    section.extend(offset_pts.into_iter().rev());
    Some(section)
}

/// Build a closed outward-oriented 3D mesh for a Scene IR extrusion roof element.
pub fn build_extrusion_roof_mesh_from_ir(
    el: &Value,
    scale: f64,
    thickness_mm: f64,
) -> Option<RawMesh> {
    let ext = el.get("extrusion").and_then(Value::as_object)?;
    let profile = ext.get("profile").and_then(Value::as_array)?;
    if profile.is_empty() || !thickness_mm.is_finite() || thickness_mm <= COORD_EPS {
        return None;
    }

    let frame = parse_extrusion_frame(ext, scale)?;
    let start_w = ext.get("extrusion_start").and_then(Value::as_f64)? * scale;
    let end_w = ext.get("extrusion_end").and_then(Value::as_f64)? * scale;
    if !start_w.is_finite() || !end_w.is_finite() || (end_w - start_w).abs() < 1e-3 {
        return None;
    }

    let thickness_up = ext
        .get("thickness_side")
        .and_then(Value::as_str)
        .is_some_and(|s| s.eq_ignore_ascii_case("up"));

    let sampled_2d = sample_profile_curves_2d(profile, &frame, scale);
    let section_2d = thicken_open_profile_2d(&sampled_2d, thickness_mm, thickness_up)?;

    let (w0, w1) = if start_w <= end_w {
        (start_w, end_w)
    } else {
        (end_w, start_w)
    };
    let (local_verts, tris) = extruded_polygon_prism_with_holes(&section_2d, &[], w0, w1)?;
    let world_verts: Vec<[f64; 3]> = local_verts
        .into_iter()
        .map(|[u, v, w]| frame.unproject_3d(u, v, w))
        .collect();
    let mut mesh = (world_verts, tris);
    orient_closed_shells_outward(&mut mesh);
    Some(mesh)
}

/// Summarize vertical elevation range for an extrusion roof element.
pub fn summarize_extrusion_roof_geom(
    el: &Value,
    scale: f64,
    thickness_mm: f64,
) -> Option<RoofGeomSummary> {
    let mesh = build_extrusion_roof_mesh_from_ir(el, scale, thickness_mm)?;
    let max_top_z_mm = mesh
        .0
        .iter()
        .map(|v| v[2])
        .fold(f64::NEG_INFINITY, f64::max);
    let min_z_mm = mesh.0.iter().map(|v| v[2]).fold(f64::INFINITY, f64::min);
    if !max_top_z_mm.is_finite() || !min_z_mm.is_finite() {
        return None;
    }
    Some(RoofGeomSummary {
        max_underside_z_mm: (max_top_z_mm - thickness_mm).max(min_z_mm),
        max_top_z_mm,
        primary_slope_deg: None,
        has_gable_edges: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::csg::{mesh_is_closed, mesh_signed_volume};
    use serde_json::json;

    #[test]
    fn barrel_vault_arc_extrusion_roof_30mm_is_watertight_with_exact_volume_and_bbox() {
        // Semicircular barrel vault of outer radius R = 3000 mm, centered at (3000, 0, 3000),
        // extruded along +Y from 0 to 8000 mm, shell thickness = 30 mm.
        let r = 3000.0_f64;
        let t = 30.0_f64;
        let len = 8000.0_f64;
        let el = json!({
            "sync_key": "roof/vault_01",
            "kind": "roof",
            "level": "Level 1",
            "thickness_mm": t,
            "extrusion": {
                "origin": [0.0, 0.0, 3000.0],
                "u_axis": [1.0, 0.0, 0.0],
                "normal": [0.0, 1.0, 0.0],
                "extrusion_start": 0.0,
                "extrusion_end": len,
                "profile": [
                    {
                        "type": "arc",
                        "start": [0.0, 0.0, 3000.0],
                        "mid": [3000.0, 0.0, 6000.0],
                        "end": [6000.0, 0.0, 3000.0]
                    }
                ]
            }
        });

        let mesh = build_extrusion_roof_mesh_from_ir(&el, 1.0, t).expect("barrel vault mesh");
        assert!(mesh_is_closed(&mesh), "barrel vault extrusion roof must be watertight");

        let min_x = mesh.0.iter().map(|v| v[0]).fold(f64::INFINITY, f64::min);
        let max_x = mesh.0.iter().map(|v| v[0]).fold(f64::NEG_INFINITY, f64::max);
        let min_y = mesh.0.iter().map(|v| v[1]).fold(f64::INFINITY, f64::min);
        let max_y = mesh.0.iter().map(|v| v[1]).fold(f64::NEG_INFINITY, f64::max);
        let min_z = mesh.0.iter().map(|v| v[2]).fold(f64::INFINITY, f64::min);
        let max_z = mesh.0.iter().map(|v| v[2]).fold(f64::NEG_INFINITY, f64::max);
        assert!((min_x - 0.0).abs() < 1.0, "min_x={min_x}");
        assert!((max_x - 6000.0).abs() < 1.0, "max_x={max_x}");
        assert!((min_y - 0.0).abs() < 0.1, "min_y={min_y}");
        assert!((max_y - len).abs() < 0.1, "max_y={max_y}");
        assert!((min_z - 3000.0).abs() < 1.0, "min_z={min_z}");
        assert!((max_z - 6000.0).abs() < 1.0, "max_z={max_z}");

        // Exact annular semicircle volume: (pi/2) * (R^2 - (R - t)^2) * len
        let expected_vol = 0.5 * std::f64::consts::PI * (r * r - (r - t) * (r - t)) * len;
        let vol = mesh_signed_volume(&mesh);
        assert!(
            (vol - expected_vol).abs() / expected_vol < 5e-3,
            "barrel vault vol={vol} expected={expected_vol}"
        );
    }

    #[test]
    fn gable_polyline_extrusion_roof_rotated_plane_and_negative_range_exact_volume() {
        // Symmetric 45-deg pitched gable profile along a 90-deg rotated reference plane (u = +Y, normal = -X)
        // with extrusion_start = -2000, extrusion_end = -10000 (depth 8000 mm).
        let t = 200.0_f64;
        let el = json!({
            "sync_key": "roof/gable_ext",
            "kind": "roof",
            "level": "Level 1",
            "extrusion": {
                "origin": [0.0, 0.0, 3000.0],
                "u_axis": [0.0, 1.0, 0.0],
                "normal": [-1.0, 0.0, 0.0],
                "extrusion_start": -2000.0,
                "extrusion_end": -10000.0,
                "profile": [
                    { "type": "line", "start": [0.0, 0.0, 3000.0], "end": [0.0, 3000.0, 6000.0] },
                    { "type": "line", "start": [0.0, 3000.0, 6000.0], "end": [0.0, 6000.0, 3000.0] }
                ]
            }
        });

        let mesh = build_extrusion_roof_mesh_from_ir(&el, 1.0, t).expect("gable extrusion mesh");
        assert!(mesh_is_closed(&mesh), "gable extrusion roof must be watertight");

        // Along normal = (-1, 0, 0), w in [-10000, -2000] maps to X in [+2000, +10000].
        let min_x = mesh.0.iter().map(|v| v[0]).fold(f64::INFINITY, f64::min);
        let max_x = mesh.0.iter().map(|v| v[0]).fold(f64::NEG_INFINITY, f64::max);
        assert!((min_x - 2000.0).abs() < 0.1, "min_x={min_x}");
        assert!((max_x - 10000.0).abs() < 0.1, "max_x={max_x}");

        // Exact cross-section area of two 45-deg legs of length L = 3000*sqrt(2) with inward 90-deg miter:
        // Each leg is a trapezoid with outer length L and inner length (L - t) -> area = 2 * t * (L - t/2).
        let leg = 3000.0 * 2.0_f64.sqrt();
        let expected_area = 2.0 * t * (leg - 0.5 * t);
        let expected_vol = expected_area * 8000.0;
        let vol = mesh_signed_volume(&mesh);
        assert!(
            (vol - expected_vol).abs() / expected_vol < 1e-4,
            "gable extrusion vol={vol} expected={expected_vol}"
        );
    }
}
