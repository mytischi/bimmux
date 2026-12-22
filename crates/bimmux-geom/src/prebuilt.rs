//! Typed prebuilt multi-material mesh parts and precomputed scalar mesh summaries.
//!
//! Allows importers (especially IFC via `ifc-lite`) to pass tessellated multi-part geometry
//! (e.g. an `IfcWindow` with opaque white frame + transparent blue glass) directly to
//! `bimmux-geom` (`BPV1` & `ViewerScenePayload`), `bimmux-workspace` (metrics), and
//! `bimmux-clash` (TriMesh) without allocating millions of `serde_json::Value` nodes.

use crate::primitives::{parse_inline_mesh, RawMesh};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

/// One tessellated sub-part in millimeters with optional per-part RGBA color override (`[0..1]`).
#[derive(Debug, Clone)]
pub struct PrebuiltMeshPart {
    pub mesh: RawMesh,
    /// Optional explicit `[r, g, b, a]` in `0.0..=1.0` overriding the element's default color/opacity.
    pub color_rgba: Option<[f32; 4]>,
}

/// Precomputed scalar geometry stats for an element's combined parts (in meters).
/// Matches `bimmux-workspace::metrics::analyze_element_mesh_m` so metrics and metadata-only
/// scene compilation run in O(1) per element without re-parsing vertices.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct PrebuiltMeshSummary {
    pub bbox_min_m: [f64; 3],
    pub bbox_max_m: [f64; 3],
    pub surface_area_m2: f64,
    pub xy_footprint_m2: f64,
    pub upward_surface_area_m2: f64,
    pub vertical_area_m2: f64,
    pub closed_volume_m3: Option<f64>,
}

/// Complete typed geometry bundle for one BIM element (`sync_key`).
#[derive(Debug, Clone)]
pub struct PrebuiltElementGeom {
    pub parts: Vec<PrebuiltMeshPart>,
    pub summary: PrebuiltMeshSummary,
}

/// Map from element `sync_key` -> typed multi-material geometry & precomputed scalar summary.
pub type PrebuiltMeshMap = HashMap<String, PrebuiltElementGeom>;

/// Compute `PrebuiltMeshSummary` (in meters) from one or more millimeter `PrebuiltMeshPart`s.
pub fn summarize_parts_mm(parts: &[PrebuiltMeshPart]) -> Option<PrebuiltMeshSummary> {
    let mut x_min = f64::INFINITY;
    let mut x_max = f64::NEG_INFINITY;
    let mut y_min = f64::INFINITY;
    let mut y_max = f64::NEG_INFINITY;
    let mut z_min = f64::INFINITY;
    let mut z_max = f64::NEG_INFINITY;

    let mut surface_area = 0.0;
    let mut upward_proj_area = 0.0;
    let mut upward_surf_area = 0.0;
    let mut downward_proj_area = 0.0;
    let mut downward_surf_area = 0.0;
    let mut vertical_area = 0.0;
    let mut signed_vol = 0.0;
    let mut any_tri = false;
    let mut all_parts_closed = true;

    for part in parts {
        let (verts_mm, raw_tris) = &part.mesh;
        if verts_mm.len() < 3 || raw_tris.is_empty() {
            continue;
        }
        let n_v = verts_mm.len();
        let mut edge_counts: HashMap<(u32, u32), u32> = HashMap::with_capacity(raw_tris.len() * 2);
        let mut part_any_tri = false;

        for &[i0, i1, i2] in raw_tris {
            let (u0, u1, u2) = (i0 as usize, i1 as usize, i2 as usize);
            if u0 >= n_v || u1 >= n_v || u2 >= n_v || i0 == i1 || i1 == i2 || i0 == i2 {
                continue;
            }
            let a_mm = verts_mm[u0];
            let b_mm = verts_mm[u1];
            let c_mm = verts_mm[u2];
            if !a_mm[0].is_finite()
                || !a_mm[1].is_finite()
                || !a_mm[2].is_finite()
                || !b_mm[0].is_finite()
                || !b_mm[1].is_finite()
                || !b_mm[2].is_finite()
                || !c_mm[0].is_finite()
                || !c_mm[1].is_finite()
                || !c_mm[2].is_finite()
            {
                continue;
            }
            let a = [a_mm[0] * 0.001, a_mm[1] * 0.001, a_mm[2] * 0.001];
            let b = [b_mm[0] * 0.001, b_mm[1] * 0.001, b_mm[2] * 0.001];
            let c = [c_mm[0] * 0.001, c_mm[1] * 0.001, c_mm[2] * 0.001];
            for p in [a, b, c] {
                x_min = x_min.min(p[0]);
                x_max = x_max.max(p[0]);
                y_min = y_min.min(p[1]);
                y_max = y_max.max(p[1]);
                z_min = z_min.min(p[2]);
                z_max = z_max.max(p[2]);
            }

            any_tri = true;
            part_any_tri = true;

            let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
            let ac = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
            let cross = [
                ab[1] * ac[2] - ab[2] * ac[1],
                ab[2] * ac[0] - ab[0] * ac[2],
                ab[0] * ac[1] - ab[1] * ac[0],
            ];
            let n_len =
                (cross[0] * cross[0] + cross[1] * cross[1] + cross[2] * cross[2]).sqrt();
            let tri_area = 0.5 * n_len;
            surface_area += tri_area;
            if n_len > 1e-9 {
                let nz = cross[2] / n_len;
                if nz > 0.7 {
                    upward_proj_area += 0.5 * cross[2].abs();
                    upward_surf_area += tri_area;
                } else if nz < -0.7 {
                    downward_proj_area += 0.5 * cross[2].abs();
                    downward_surf_area += tri_area;
                } else if nz.abs() < 0.3 {
                    vertical_area += tri_area;
                }
            }

            let v_dot = a[0] * (b[1] * c[2] - b[2] * c[1])
                + a[1] * (b[2] * c[0] - b[0] * c[2])
                + a[2] * (b[0] * c[1] - b[1] * c[0]);
            signed_vol += v_dot / 6.0;

            for (u, v) in [(i0, i1), (i1, i2), (i2, i0)] {
                let key = if u < v { (u, v) } else { (v, u) };
                *edge_counts.entry(key).or_insert(0) += 1;
            }
        }

        if part_any_tri && !edge_counts.values().all(|&cnt| cnt % 2 == 0) {
            all_parts_closed = false;
        }
    }

    if !any_tri || !x_min.is_finite() {
        return None;
    }

    let closed_volume_m3 = if all_parts_closed && signed_vol.abs() > 1e-4 {
        Some(signed_vol.abs())
    } else {
        None
    };

    let (eff_xy_footprint, eff_upward_surf) =
        if all_parts_closed && signed_vol < 0.0 && downward_proj_area > 1e-6 {
            (downward_proj_area, downward_surf_area)
        } else if upward_proj_area > 1e-6 {
            (upward_proj_area, upward_surf_area)
        } else {
            (downward_proj_area, downward_surf_area)
        };

    Some(PrebuiltMeshSummary {
        bbox_min_m: [x_min, y_min, z_min],
        bbox_max_m: [x_max, y_max, z_max],
        surface_area_m2: surface_area,
        xy_footprint_m2: eff_xy_footprint,
        upward_surface_area_m2: eff_upward_surf,
        vertical_area_m2: vertical_area,
        closed_volume_m3,
    })
}

/// Merge multiple `PrebuiltMeshPart`s into one `RawMesh` (in mm) for clash `TriMesh` construction.
pub fn merge_parts_to_raw_mesh(parts: &[PrebuiltMeshPart]) -> Option<RawMesh> {
    if parts.is_empty() {
        return None;
    }
    if parts.len() == 1 {
        let (v, t) = &parts[0].mesh;
        if v.len() < 3 || t.is_empty() {
            return None;
        }
        return Some((v.clone(), t.clone()));
    }
    let total_v: usize = parts.iter().map(|p| p.mesh.0.len()).sum();
    let total_t: usize = parts.iter().map(|p| p.mesh.1.len()).sum();
    if total_v < 3 || total_t == 0 {
        return None;
    }
    let mut verts = Vec::with_capacity(total_v);
    let mut tris = Vec::with_capacity(total_t);
    for p in parts {
        let base = verts.len() as u32;
        verts.extend_from_slice(&p.mesh.0);
        for &[a, b, c] in &p.mesh.1 {
            tris.push([a + base, b + base, c + base]);
        }
    }
    Some((verts, tris))
}

/// Parse optional JSON `"mesh_parts": [{ "vertices": [...], "faces": [...], "color_rgb": [r,g,b], "opacity": a }]`
/// from a serialized IR element into typed `PrebuiltMeshPart`s in millimeters.
pub fn parse_inline_mesh_parts(el: &Value, scale: f64) -> Option<Vec<PrebuiltMeshPart>> {
    let arr = el.get("mesh_parts").and_then(Value::as_array)?;
    if arr.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(mesh) = parse_inline_mesh(item, scale) else {
            continue;
        };
        let color_rgba = item
            .get("color_rgb")
            .and_then(Value::as_array)
            .filter(|a| a.len() >= 3)
            .map(|a| {
                let r = a[0].as_u64().unwrap_or(180).min(255) as f32 / 255.0;
                let g = a[1].as_u64().unwrap_or(180).min(255) as f32 / 255.0;
                let b = a[2].as_u64().unwrap_or(180).min(255) as f32 / 255.0;
                let op = item
                    .get("opacity")
                    .and_then(Value::as_f64)
                    .map(|v| (v as f32).clamp(0.05, 1.0))
                    .unwrap_or(1.0);
                [r, g, b, op]
            });
        out.push(PrebuiltMeshPart { mesh, color_rgba });
    }
    (!out.is_empty()).then_some(out)
}
