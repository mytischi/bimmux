//! Wall sweep & wall reveal parsing and 3D solid extrusion / reveal subtraction (ARC-246).

use serde_json::Value;

use super::curves::fit_arc_2d;
use super::polygon::{clean_ring_2d, extruded_polygon_prism_with_holes};
use super::RawMesh;
use crate::v03::{HostWallInfo, WallOpeningBox};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WallSweepKind {
    Sweep,
    Reveal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WallSweepOrientation {
    Horizontal,
    Vertical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WallSweepSide {
    Exterior,
    Interior,
}

#[derive(Debug, Clone)]
pub struct WallSweepSpec {
    pub id: String,
    pub kind: WallSweepKind,
    pub orientation: WallSweepOrientation,
    pub side: WallSweepSide,
    pub elevation_mm: f64,
    pub offset_mm: f64,
    pub start_mm: Option<f64>,
    pub end_mm: Option<f64>,
    pub cuttable: bool,
    pub profile_uv: Vec<[f64; 2]>,
    pub material: Option<String>,
}

/// Exact 3D AABB subtraction (solid box minus void box -> up to 6 sub-boxes).
pub fn subtract_aabb_3d(s: [f64; 6], v: [f64; 6]) -> Vec<[f64; 6]> {
    let eps = 0.5; // 0.5 mm sliver filter
    let ix0 = s[0].max(v[0]);
    let ix1 = s[1].min(v[1]);
    let iy0 = s[2].max(v[2]);
    let iy1 = s[3].min(v[3]);
    let iz0 = s[4].max(v[4]);
    let iz1 = s[5].min(v[5]);
    if ix1 <= ix0 + eps || iy1 <= iy0 + eps || iz1 <= iz0 + eps {
        return vec![s];
    }
    let mut out = Vec::with_capacity(6);
    if ix0 > s[0] + eps {
        out.push([s[0], ix0, s[2], s[3], s[4], s[5]]);
    }
    if ix1 < s[1] - eps {
        out.push([ix1, s[1], s[2], s[3], s[4], s[5]]);
    }
    if iy0 > s[2] + eps {
        out.push([ix0, ix1, s[2], iy0, s[4], s[5]]);
    }
    if iy1 < s[3] - eps {
        out.push([ix0, ix1, iy1, s[3], s[4], s[5]]);
    }
    if iz0 > s[4] + eps {
        out.push([ix0, ix1, iy0, iy1, s[4], iz0]);
    }
    if iz1 < s[5] - eps {
        out.push([ix0, ix1, iy0, iy1, iz1, s[5]]);
    }
    out
}

fn parse_pt2_scaled(v: Option<&Value>, scale: f64) -> Option<[f64; 2]> {
    let arr = v?.as_array()?;
    if arr.len() < 2 {
        return None;
    }
    let x = arr[0].as_f64().filter(|n| n.is_finite())? * scale;
    let y = arr[1].as_f64().filter(|n| n.is_finite())? * scale;
    Some([x, y])
}

fn sample_sweep_profile_curves_2d(curves: &[Value], scale: f64) -> Vec<[f64; 2]> {
    let mut pts: Vec<[f64; 2]> = Vec::new();
    let push = |out: &mut Vec<[f64; 2]>, p: [f64; 2]| {
        if out
            .last()
            .is_some_and(|&prev| (prev[0] - p[0]).hypot(prev[1] - p[1]) < 1e-3)
        {
            return;
        }
        out.push(p);
    };
    for seg in curves {
        let ct = seg.get("type").and_then(Value::as_str).unwrap_or("");
        let (Some(s), Some(e)) = (
            parse_pt2_scaled(seg.get("start"), scale),
            parse_pt2_scaled(seg.get("end"), scale),
        ) else {
            continue;
        };
        if ct.eq_ignore_ascii_case("arc") {
            if let Some(m) = parse_pt2_scaled(seg.get("mid"), scale) {
                if let Some(arc) = fit_arc_2d(s, m, e) {
                    let steps = ((arc.sweep.abs().to_degrees() / 7.5).ceil() as usize).clamp(6, 36);
                    for k in 0..steps {
                        push(&mut pts, arc.point_at_t(k as f64 / steps as f64));
                    }
                    continue;
                }
            }
        }
        push(&mut pts, s);
    }
    clean_ring_2d(&pts, true)
}

/// Parse optional `sweeps` (or `wall_sweeps`) array from a `kind: "wall"` IR element.
pub fn parse_wall_sweeps(el: &Value, scale: f64) -> Vec<WallSweepSpec> {
    let Some(arr) = el
        .get("sweeps")
        .or_else(|| el.get("wall_sweeps"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.len());
    for (idx, sw) in arr.iter().enumerate() {
        let Some(obj) = sw.as_object() else {
            continue;
        };
        let kind = match obj
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("sweep")
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "reveal" => WallSweepKind::Reveal,
            _ => WallSweepKind::Sweep,
        };
        let orientation = match obj
            .get("orientation")
            .and_then(Value::as_str)
            .unwrap_or("horizontal")
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "vertical" => WallSweepOrientation::Vertical,
            _ => WallSweepOrientation::Horizontal,
        };
        let side = match obj
            .get("side")
            .and_then(Value::as_str)
            .unwrap_or("exterior")
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "interior" => WallSweepSide::Interior,
            _ => WallSweepSide::Exterior,
        };
        // Note: `*_mm` fields are already in millimeters regardless of scene unit scale,
        // matching `thickness_mm` across Scene IR.
        let elevation_mm = match orientation {
            WallSweepOrientation::Vertical => obj
                .get("distance_mm")
                .or_else(|| obj.get("elevation_mm"))
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite())
                .unwrap_or(0.0),
            WallSweepOrientation::Horizontal => obj
                .get("elevation_mm")
                .or_else(|| obj.get("distance_mm"))
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite())
                .unwrap_or(0.0),
        };
        let offset_mm = obj
            .get("offset_mm")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
            .unwrap_or(0.0);
        let start_mm = obj
            .get("start_mm")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite());
        let end_mm = obj
            .get("end_mm")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite());
        let cuttable = obj
            .get("cuttable")
            .and_then(Value::as_bool)
            .unwrap_or(true);

        // Prefer profile_curves (smooth arc tessellation) -> profile_polygon -> width_mm x height_mm.
        let mut profile_uv = obj
            .get("profile_curves")
            .and_then(Value::as_array)
            .map(|c| sample_sweep_profile_curves_2d(c, 1.0))
            .unwrap_or_default();
        if profile_uv.len() < 3 {
            if let Some(poly) = obj.get("profile_polygon").and_then(Value::as_array) {
                let raw: Vec<[f64; 2]> = poly
                    .iter()
                    .filter_map(|p| parse_pt2_scaled(Some(p), 1.0))
                    .collect();
                profile_uv = clean_ring_2d(&raw, true);
            }
        }
        if profile_uv.len() < 3 {
            let w = obj
                .get("width_mm")
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite() && *v > 0.5)
                .or_else(|| {
                    obj.get("width")
                        .and_then(Value::as_f64)
                        .filter(|v| v.is_finite() && *v > 0.0)
                        .map(|v| v * scale)
                });
            let h = obj
                .get("height_mm")
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite() && *v > 0.5)
                .or_else(|| {
                    obj.get("height")
                        .and_then(Value::as_f64)
                        .filter(|v| v.is_finite() && *v > 0.0)
                        .map(|v| v * scale)
                });
            if let (Some(w), Some(h)) = (w, h) {
                profile_uv = vec![[0.0, 0.0], [w, 0.0], [w, h], [0.0, h]];
            }
        }
        if profile_uv.len() < 3 {
            continue;
        }
        let id = obj
            .get("id")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| format!("sweep_{}", idx));
        let material = obj
            .get("material")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        out.push(WallSweepSpec {
            id,
            kind,
            orientation,
            side,
            elevation_mm,
            offset_mm,
            start_mm,
            end_mm,
            cuttable,
            profile_uv,
            material,
        });
    }
    out
}

fn prepare_reveal_profile_uv(raw: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let all_non_negative = raw.iter().all(|p| p[0] >= -1e-6);
    let mut pts: Vec<[f64; 2]> = raw
        .iter()
        .map(|&[u, v]| {
            let u_in = if all_non_negative { -u } else { u };
            // Nudge the wall-face-coincident boundary outward by +2.0 mm so BSP CSG cleanly pierces the face.
            let u_eff = if u_in >= -1e-3 { u_in + 2.0 } else { u_in };
            [u_eff, v]
        })
        .collect();
    // Re-orient CCW after mirroring u.
    pts = clean_ring_2d(&pts, true);
    pts
}

fn subtract_intervals_1d(base: (f64, f64), cuts: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let mut segs = vec![base];
    for &(c0, c1) in cuts {
        if c1 <= c0 + 1e-3 {
            continue;
        }
        let mut next = Vec::with_capacity(segs.len() + 1);
        for (a, b) in segs {
            if c1 <= a + 1e-3 || c0 >= b - 1e-3 {
                next.push((a, b));
            } else {
                if c0 > a + 1.0 {
                    next.push((a, c0));
                }
                if c1 < b - 1.0 {
                    next.push((c1, b));
                }
            }
        }
        segs = next;
    }
    segs
}

fn frame_det(ex: [f64; 3], ey: [f64; 3], ez: [f64; 3]) -> f64 {
    let cx = ex[1] * ey[2] - ex[2] * ey[1];
    let cy = ex[2] * ey[0] - ex[0] * ey[2];
    let cz = ex[0] * ey[1] - ex[1] * ey[0];
    cx * ez[0] + cy * ez[1] + cz * ez[2]
}

fn map_extrusion_to_world(
    poly_2d: &[[f64; 2]],
    s0: f64,
    s1: f64,
    origin: [f64; 3],
    ex: [f64; 3],
    ey: [f64; 3],
    ez: [f64; 3],
) -> Option<RawMesh> {
    if (s1 - s0) <= 1.0 || poly_2d.len() < 3 {
        return None;
    }
    let (verts_local, mut tris) = extruded_polygon_prism_with_holes(poly_2d, &[], s0, s1)?;
    let verts: Vec<[f64; 3]> = verts_local
        .into_iter()
        .map(|[u, v, s]| {
            [
                origin[0] + u * ex[0] + v * ey[0] + s * ez[0],
                origin[1] + u * ex[1] + v * ey[1] + s * ez[1],
                origin[2] + u * ex[2] + v * ey[2] + s * ez[2],
            ]
        })
        .collect();
    if frame_det(ex, ey, ez) < 0.0 {
        for tri in &mut tris {
            tri.swap(1, 2);
        }
    }
    Some((verts, tris))
}

fn build_curved_horizontal_sweep_mesh(
    hw: &HostWallInfo,
    sweep: &WallSweepSpec,
    poly_uv: &[[f64; 2]],
    s0: f64,
    s1: f64,
    out_sign: f64,
) -> Option<RawMesh> {
    let arc = hw.arc?;
    if (s1 - s0) <= 1.0 || poly_uv.len() < 3 {
        return None;
    }
    let total_len = hw.len_mm.max(1e-6);
    let t0 = (s0 / total_len).clamp(0.0, 1.0);
    let t1 = (s1 / total_len).clamp(t0, 1.0);
    let span_deg = (arc.sweep * (t1 - t0)).abs().to_degrees();
    let segs = ((span_deg / 7.5).ceil() as usize).clamp(4, 48);
    let m = poly_uv.len();
    let face_d = hw.thickness_mm * 0.5 + sweep.offset_mm;

    let mut verts: Vec<[f64; 3]> = Vec::with_capacity((segs + 1) * m);
    for k in 0..=segs {
        let frac = k as f64 / segs as f64;
        let t = t0 + (t1 - t0) * frac;
        let ang = arc.start_ang + arc.sweep * t;
        let pt = [
            arc.center[0] + arc.radius * ang.cos(),
            arc.center[1] + arc.radius * ang.sin(),
        ];
        let sign = arc.sweep.signum();
        let tang = [-sign * ang.sin(), sign * ang.cos()];
        let left_n = [-tang[1], tang[0]];
        let out_n = [left_n[0] * out_sign, left_n[1] * out_sign];
        for &[u, v] in poly_uv {
            let d = face_d + u;
            verts.push([
                pt[0] + out_n[0] * d,
                pt[1] + out_n[1] * d,
                hw.p0[2] + sweep.elevation_mm + v,
            ]);
        }
    }

    let mut tris: Vec<[u32; 3]> = Vec::with_capacity(segs * m * 2 + 2 * m);
    // Side strips between consecutive cross-section rings
    for k in 0..segs {
        let base_a = (k * m) as u32;
        let base_b = ((k + 1) * m) as u32;
        for i in 0..m {
            let j = (i + 1) % m;
            let a0 = base_a + i as u32;
            let a1 = base_a + j as u32;
            let b0 = base_b + i as u32;
            let b1 = base_b + j as u32;
            tris.push([a0, a1, b1]);
            tris.push([a0, b1, b0]);
        }
    }

    // Triangulate start & end caps in 2D
    let (_, cap_tris) = super::triangulate_polygon_2d_with_holes(poly_uv, &[])?;
    let end_base = (segs * m) as u32;
    for [a, b, c] in cap_tris {
        // Start cap (reverse winding)
        tris.push([a, c, b]);
        // End cap
        tris.push([end_base + a, end_base + b, end_base + c]);
    }

    // Ensure positive outward signed volume
    let mut mesh = (verts, tris);
    if crate::csg::mesh_signed_volume(&mesh) < 0.0 {
        for tri in &mut mesh.1 {
            tri.swap(1, 2);
        }
    }
    Some(mesh)
}

fn build_single_sweep_meshes(
    hw: &HostWallInfo,
    sweep: &WallSweepSpec,
    openings: &[WallOpeningBox],
) -> Vec<RawMesh> {
    let ext_sign = if hw.flipped { -1.0 } else { 1.0 };
    let side_sign = match sweep.side {
        WallSweepSide::Exterior => 1.0,
        WallSweepSide::Interior => -1.0,
    };
    let out_sign = ext_sign * side_sign;
    let out_n = [
        hw.left_normal_xy[0] * out_sign,
        hw.left_normal_xy[1] * out_sign,
        0.0,
    ];
    let tang = [hw.dir_xy[0], hw.dir_xy[1], 0.0];
    let z_ax = [0.0, 0.0, 1.0];
    let face_d = hw.thickness_mm * 0.5 + sweep.offset_mm;

    let poly_uv = match sweep.kind {
        WallSweepKind::Sweep => sweep.profile_uv.clone(),
        WallSweepKind::Reveal => prepare_reveal_profile_uv(&sweep.profile_uv),
    };
    if poly_uv.len() < 3 {
        return Vec::new();
    }

    match sweep.orientation {
        WallSweepOrientation::Horizontal => {
            let s0 = sweep.start_mm.unwrap_or(0.0).clamp(0.0, hw.len_mm);
            let s1 = sweep.end_mm.unwrap_or(hw.len_mm).clamp(s0, hw.len_mm);
            if s1 - s0 <= 1.0 {
                return Vec::new();
            }

            let mut v_min = f64::INFINITY;
            let mut v_max = f64::NEG_INFINITY;
            for &[_, v] in &poly_uv {
                v_min = v_min.min(v);
                v_max = v_max.max(v);
            }
            let z_lo = sweep.elevation_mm + v_min;
            let z_hi = sweep.elevation_mm + v_max;

            let spans: Vec<(f64, f64)> = if sweep.cuttable && !openings.is_empty() {
                let cuts: Vec<(f64, f64)> = openings
                    .iter()
                    .filter(|op| op.z_max > z_lo + 1.0 && op.z_min < z_hi - 1.0)
                    .map(|op| (op.u_min, op.u_max))
                    .collect();
                subtract_intervals_1d((s0, s1), &cuts)
            } else {
                vec![(s0, s1)]
            };

            let mut out = Vec::with_capacity(spans.len());
            if hw.arc.is_some() {
                for (a, b) in spans {
                    if let Some(m) =
                        build_curved_horizontal_sweep_mesh(hw, sweep, &poly_uv, a, b, out_sign)
                    {
                        out.push(m);
                    }
                }
            } else {
                let origin = [
                    hw.p0[0] + out_n[0] * face_d,
                    hw.p0[1] + out_n[1] * face_d,
                    hw.p0[2] + sweep.elevation_mm,
                ];
                for (a, b) in spans {
                    if let Some(m) =
                        map_extrusion_to_world(&poly_uv, a, b, origin, out_n, z_ax, tang)
                    {
                        out.push(m);
                    }
                }
            }
            out
        }
        WallSweepOrientation::Vertical => {
            if hw.arc.is_some() {
                return Vec::new();
            }
            let z0 = sweep.start_mm.unwrap_or(0.0).clamp(0.0, hw.height_mm);
            let z1 = sweep.end_mm.unwrap_or(hw.height_mm).clamp(z0, hw.height_mm);
            if z1 - z0 <= 1.0 {
                return Vec::new();
            }
            let origin = [
                hw.p0[0] + tang[0] * sweep.elevation_mm + out_n[0] * face_d,
                hw.p0[1] + tang[1] * sweep.elevation_mm + out_n[1] * face_d,
                hw.p0[2],
            ];
            map_extrusion_to_world(&poly_uv, z0, z1, origin, out_n, tang, z_ax)
                .into_iter()
                .collect()
        }
    }
}

fn mesh_aabb(mesh: &RawMesh) -> Option<[f64; 6]> {
    let mut mn = [f64::INFINITY; 3];
    let mut mx = [f64::NEG_INFINITY; 3];
    if mesh.0.is_empty() {
        return None;
    }
    for v in &mesh.0 {
        for k in 0..3 {
            mn[k] = mn[k].min(v[k]);
            mx[k] = mx[k].max(v[k]);
        }
    }
    Some([mn[0], mx[0], mn[1], mx[1], mn[2], mx[2]])
}

fn aabbs_overlap(a: [f64; 6], b: [f64; 6]) -> bool {
    a[0] <= b[1] + 1.0
        && b[0] <= a[1] + 1.0
        && a[2] <= b[3] + 1.0
        && b[2] <= a[3] + 1.0
        && a[4] <= b[5] + 1.0
        && b[4] <= a[5] + 1.0
}

/// Apply all `wall.sweeps` to the wall body meshes:
/// - `Reveal` entries are subtracted cleanly from intersecting wall meshes via 3D BSP CSG.
/// - `Sweep` entries are extruded as outward-oriented solid meshes and appended.
pub fn apply_wall_sweeps_to_meshes(
    mut wall_meshes: Vec<RawMesh>,
    hw: &HostWallInfo,
    openings: &[WallOpeningBox],
) -> Vec<RawMesh> {
    if hw.sweeps.is_empty() {
        return wall_meshes;
    }

    // 1. Subtract all reveals from the wall body first
    for sweep in hw.sweeps.iter().filter(|s| s.kind == WallSweepKind::Reveal) {
        let voids = build_single_sweep_meshes(hw, sweep, openings);
        for void_mesh in &voids {
            let Some(v_bb) = mesh_aabb(void_mesh) else {
                continue;
            };
            let mut next = Vec::with_capacity(wall_meshes.len());
            for body in wall_meshes {
                let overlaps = mesh_aabb(&body).is_some_and(|b_bb| aabbs_overlap(b_bb, v_bb));
                if overlaps {
                    if let Some(cut) = crate::csg::subtract_mesh(&body, void_mesh) {
                        next.push(cut);
                    }
                } else {
                    next.push(body);
                }
            }
            wall_meshes = next;
        }
    }

    // 2. Append protruding sweep solids
    for sweep in hw.sweeps.iter().filter(|s| s.kind == WallSweepKind::Sweep) {
        wall_meshes.extend(build_single_sweep_meshes(hw, sweep, openings));
    }

    wall_meshes
}
