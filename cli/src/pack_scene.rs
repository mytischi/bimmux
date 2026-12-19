//! Multithreaded Rust binary scene compiler (`bimmux pack-scene`) -> `BPV1` format.
//!
//! Compiles Scene/BIM IR v0.1/v0.2 JSON into a 4-byte-aligned binary buffer
//! directly sliceable as zero-copy `Float32Array` / `Uint32Array` in browsers
//! (compatible with both `@ifc-lite/renderer/core` `MeshData[]` and Three.js).

use crate::clash::geometry::{
    axis_box, box_prism_along_segment, extract_curve_loop_xy, extruded_polygon_prism_with_holes,
    non_neg_f64, oriented_prism_along_segment_3d, parse_curve_endpoints, parse_inline_mesh,
    parse_pt3, positive_f64, resolve_beam_dims_mm, resolve_column_dims_mm, resolve_slab_thickness_mm,
    resolve_wall_thickness_mm, RawMesh,
};
use crate::clash::geometry_defaults;
use crate::cli_args::PackSceneArgs;
use crate::errors::{CliError, EXIT_INTERNAL, EXIT_VALIDATION_OR_DIFF as EXIT_INPUT_ERROR};
use crate::pack_scene_v03::{
    build_family_instance_v03_parts, build_wall_with_openings_meshes, IrV03Context,
};
use rayon::prelude::*;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::io::{self, IsTerminal, Read, Write};
use std::time::Instant;

pub const BPV1_MAGIC: &[u8; 4] = b"BPV1";
pub const BPV1_VERSION: u32 = 1;
pub const BPV1_HEADER_BYTES: usize = 104;
pub const BPV1_MESH_DESC_BYTES: usize = 44;

const FLAG_HAS_NORMALS: u32 = 1 << 0;
const FLAG_ORIGIN_REBASED: u32 = 1 << 1;
const FLAG_Y_UP: u32 = 1 << 2;

const ROLE_SOLID: u32 = 0;
const ROLE_INSULATION: u32 = 1;

const AUTO_REBASE_THRESHOLD_M: f64 = 500.0;

#[derive(Debug, Clone)]
pub struct PackOptions {
    pub y_up: bool,
    pub crease_deg: f32,
    pub no_rebase: bool,
    pub force_rebase: bool,
}

impl Default for PackOptions {
    fn default() -> Self {
        Self {
            y_up: false,
            crease_deg: 32.0,
            no_rebase: false,
            force_rebase: false,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct PackStats {
    pub elements: usize,
    pub meshes: usize,
    pub vertices: usize,
    pub triangles: usize,
    pub bytes: usize,
    pub origin_m: [f64; 3],
    pub origin_rebased: bool,
    pub up_axis: &'static str,
    pub elapsed_ms: f64,
}

#[derive(Debug, Clone, Serialize)]
struct PackedEntityMeta {
    express_id: u32,
    sync_key: String,
    kind: String,
    discipline: String,
    level: String,
    name: String,
    type_name: String,
    family_name: String,
    material: String,
    color_rgb: [u8; 3],
    opacity: f32,
    bbox_m: PackedBBox,
}

#[derive(Debug, Clone, Serialize)]
struct PackedBBox {
    min: [f64; 3],
    max: [f64; 3],
}

#[derive(Debug, Clone)]
struct ElementBuildOutput {
    sync_key: String,
    kind: String,
    discipline: String,
    level: String,
    name: String,
    type_name: String,
    family_name: String,
    material: String,
    color_rgb: [u8; 3],
    opacity: f32,
    /// One or more raw meshes in mm + (role_flags, color_rgba)
    parts: Vec<(RawMesh, u32, [f32; 4])>,
    aabb_min_m: [f64; 3],
    aabb_max_m: [f64; 3],
}

#[derive(Debug, Clone)]
struct PackedMeshChunk {
    express_id: u32,
    role_flags: u32,
    color_rgba: [f32; 4],
    positions: Vec<f32>,
    normals: Vec<f32>,
    indices: Vec<u32>,
}

fn kind_style(kind: &str) -> ([u8; 3], f32, &'static str) {
    match kind {
        "wall" => ([218, 222, 228], 1.0, "arch"),
        "floor" => ([110, 178, 212], 1.0, "arch"),
        "roof" => ([180, 128, 235], 1.0, "arch"),
        "ceiling" => ([203, 213, 225], 0.92, "arch"),
        "toposolid" => ([140, 168, 134], 1.0, "site"),
        "column" => ([148, 163, 184], 1.0, "struct"),
        "beam" => ([120, 144, 176], 1.0, "struct"),
        "door" => ([217, 155, 96], 0.96, "arch"),
        "window" => ([125, 200, 235], 0.42, "arch"),
        "pipe" => ([56, 189, 248], 1.0, "mep"),
        "duct" => ([52, 211, 153], 1.0, "mep"),
        "cable_tray" => ([251, 191, 36], 1.0, "mep"),
        "conduit" => ([249, 115, 22], 1.0, "mep"),
        "mep_equipment" => ([167, 139, 250], 0.95, "mep"),
        "direct_shape" | "component_family" => ([184, 192, 204], 1.0, "arch"),
        "family_instance" => ([180, 188, 198], 1.0, "arch"),
        _ => ([176, 184, 196], 1.0, "other"),
    }
}

fn infer_color_and_opacity(el: &Value, kind: &str) -> ([u8; 3], f32, &'static str) {
    let (mut rgb, mut opacity, discipline) = kind_style(kind);
    let hay = format!(
        "{} {} {} {}",
        el.get("type_name").and_then(Value::as_str).unwrap_or(""),
        el.get("family_name").and_then(Value::as_str).unwrap_or(""),
        el.get("name").and_then(Value::as_str).unwrap_or(""),
        el.get("sync_key").and_then(Value::as_str).unwrap_or("")
    )
    .to_lowercase();

    let has_token = |tok: &str| {
        hay.split(|c: char| !c.is_alphanumeric())
            .any(|w| w == tok)
    };
    if hay.contains("glass") || hay.contains("glaz") || hay.contains("стекл") {
        rgb = [132, 206, 238];
        opacity = 0.42;
    } else if has_token("tree")
        || has_token("trees")
        || has_token("plant")
        || has_token("planting")
        || has_token("foliage")
        || has_token("shrub")
        || has_token("hedge")
    {
        rgb = [148, 166, 138];
        opacity = 1.0;
    }

    if let Some(arr) = el.get("color_rgb").and_then(Value::as_array) {
        if arr.len() >= 3 {
            rgb = [
                arr[0].as_u64().unwrap_or(rgb[0] as u64).min(255) as u8,
                arr[1].as_u64().unwrap_or(rgb[1] as u64).min(255) as u8,
                arr[2].as_u64().unwrap_or(rgb[2] as u64).min(255) as u8,
            ];
        }
    }
    if let Some(op) = el.get("opacity").and_then(Value::as_f64) {
        opacity = (op as f32).clamp(0.05, 1.0);
    }
    (rgb, opacity, discipline)
}

/// Build a closed `segments`-sided cylinder in mm along segment `p0 -> p1`.
pub(crate) fn cylinder_along_segment_3d_pub(
    p0: [f64; 3],
    p1: [f64; 3],
    radius: f64,
    segments: usize,
) -> Option<RawMesh> {
    cylinder_along_segment_3d(p0, p1, radius, segments)
}

fn cylinder_along_segment_3d(
    p0: [f64; 3],
    p1: [f64; 3],
    radius: f64,
    segments: usize,
) -> Option<RawMesh> {
    let dx = p1[0] - p0[0];
    let dy = p1[1] - p0[1];
    let dz = p1[2] - p0[2];
    let len = (dx * dx + dy * dy + dz * dz).sqrt();
    if len < 1e-3 || radius <= 1e-3 || segments < 6 {
        return None;
    }
    let d = [dx / len, dy / len, dz / len];
    let ref_v = if d[2].abs() < 0.9 {
        [0.0, 0.0, 1.0]
    } else {
        [1.0, 0.0, 0.0]
    };
    // u = normalize(ref x d)
    let ux = ref_v[1] * d[2] - ref_v[2] * d[1];
    let uy = ref_v[2] * d[0] - ref_v[0] * d[2];
    let uz = ref_v[0] * d[1] - ref_v[1] * d[0];
    let u_len = (ux * ux + uy * uy + uz * uz).sqrt();
    if u_len < 1e-9 {
        return None;
    }
    let u = [ux / u_len, uy / u_len, uz / u_len];
    let v = [
        d[1] * u[2] - d[2] * u[1],
        d[2] * u[0] - d[0] * u[2],
        d[0] * u[1] - d[1] * u[0],
    ];

    let mut verts = Vec::with_capacity(segments * 2 + 2);
    for i in 0..segments {
        let ang = (std::f64::consts::TAU * i as f64) / segments as f64;
        let (sa, ca) = ang.sin_cos();
        let ox = (u[0] * ca + v[0] * sa) * radius;
        let oy = (u[1] * ca + v[1] * sa) * radius;
        let oz = (u[2] * ca + v[2] * sa) * radius;
        verts.push([p0[0] + ox, p0[1] + oy, p0[2] + oz]);
    }
    for i in 0..segments {
        let ang = (std::f64::consts::TAU * i as f64) / segments as f64;
        let (sa, ca) = ang.sin_cos();
        let ox = (u[0] * ca + v[0] * sa) * radius;
        let oy = (u[1] * ca + v[1] * sa) * radius;
        let oz = (u[2] * ca + v[2] * sa) * radius;
        verts.push([p1[0] + ox, p1[1] + oy, p1[2] + oz]);
    }
    let c0 = verts.len() as u32;
    verts.push(p0);
    let c1 = verts.len() as u32;
    verts.push(p1);

    let mut indices = Vec::with_capacity(segments * 4);
    for i in 0..segments {
        let j = (i + 1) % segments;
        let a0 = i as u32;
        let b0 = j as u32;
        let a1 = (segments + i) as u32;
        let b1 = (segments + j) as u32;
        indices.push([a0, b0, b1]);
        indices.push([a0, b1, a1]);
        indices.push([c0, b0, a0]);
        indices.push([c1, a1, b1]);
    }
    Some((verts, indices))
}

fn build_element_meshes(
    idx: usize,
    el: &Value,
    scale: f64,
    level_z: &HashMap<String, f64>,
    hosted_openings: &HashMap<String, Vec<Vec<[f64; 2]>>>,
    v03_ctx: &IrV03Context,
) -> Option<ElementBuildOutput> {
    let defs = geometry_defaults();
    let kind = el
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_lowercase();
    if kind == "level" || kind == "grid" || kind == "room" || kind == "area" || kind == "opening" {
        return None;
    }

    let sync_key = el
        .get("sync_key")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| format!("el_{}", idx));
    let name = el
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or(&sync_key)
        .to_string();
    let level = el
        .get("level")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let lvl_z = level_z.get(&level.to_lowercase()).copied().unwrap_or(0.0);
    let type_name = el
        .get("type_name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let family_name = el
        .get("family_name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let material = el
        .get("material")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    let (mut color_rgb, mut opacity, discipline) = infer_color_and_opacity(el, &kind);
    let mut effective_material = material.clone();
    if !effective_material.is_empty() {
        if let Some((mrgb, mop)) = v03_ctx.lookup_material(&effective_material) {
            if el.get("color_rgb").is_none() {
                color_rgb = mrgb;
            }
            if el.get("opacity").is_none() {
                opacity = mop;
            }
        }
    } else if let Some((_, Some(ext_mat))) = v03_ctx.lookup_system_type(&kind, &type_name) {
        effective_material = ext_mat.to_string();
        if let Some((mrgb, mop)) = v03_ctx.lookup_material(ext_mat) {
            if el.get("color_rgb").is_none() {
                color_rgb = mrgb;
            }
            if el.get("opacity").is_none() {
                opacity = mop;
            }
        }
    }
    let solid_rgba = [
        color_rgb[0] as f32 / 255.0,
        color_rgb[1] as f32 / 255.0,
        color_rgb[2] as f32 / 255.0,
        opacity,
    ];
    let insul_rgba = [
        (color_rgb[0].saturating_add(45)) as f32 / 255.0,
        (color_rgb[1].saturating_add(45)) as f32 / 255.0,
        (color_rgb[2].saturating_add(45)) as f32 / 255.0,
        opacity.min(0.30),
    ];

    let mut parts: Vec<(RawMesh, u32, [f32; 4])> = Vec::new();

    match kind.as_str() {
        "wall" => {
            let wall_thick = v03_ctx
                .lookup_system_type("wall", &type_name)
                .map(|(t, _)| t)
                .unwrap_or_else(|| resolve_wall_thickness_mm(el, scale, None));
            let sk_lower = sync_key.trim().to_lowercase();
            if let (Some(hw), Some(ops)) = (
                v03_ctx.host_walls.get(&sk_lower),
                v03_ctx.wall_openings.get(&sk_lower).filter(|o| !o.is_empty()),
            ) {
                for m in build_wall_with_openings_meshes(hw, ops) {
                    parts.push((m, ROLE_SOLID, solid_rgba));
                }
            } else if let Some(curve) = el.get("curve") {
                if let Some((mut p0, mut p1)) = parse_curve_endpoints(curve, scale) {
                    let base_off =
                        el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
                    let has_lvl =
                        !level.is_empty() && level_z.contains_key(&level.to_lowercase());
                    if has_lvl {
                        let target_z = lvl_z + base_off;
                        if (p0[2].abs() < 1e-3 && p1[2].abs() < 1e-3)
                            || ((p0[2] - target_z).abs() < 1.0 && (p1[2] - target_z).abs() < 1.0)
                            || base_off.abs() > 1e-3
                        {
                            p0[2] = target_z;
                            p1[2] = target_z;
                        }
                    } else {
                        p0[2] += base_off;
                        p1[2] += base_off;
                    }
                    let h = el
                        .get("height")
                        .and_then(Value::as_f64)
                        .map(|v| v * scale)
                        .or_else(|| {
                            let top_lvl = el.get("top_level").and_then(Value::as_str)?;
                            let tz = level_z.get(&top_lvl.to_lowercase()).copied()?;
                            let top_off = el
                                .get("top_offset")
                                .and_then(Value::as_f64)
                                .unwrap_or(0.0)
                                * scale;
                            let dh = (tz + top_off) - p0[2];
                            if dh > 10.0 {
                                Some(dh)
                            } else {
                                None
                            }
                        })
                        .unwrap_or(defs.wall_default_height_mm);
                    if let Some(m) = box_prism_along_segment(p0, p1, wall_thick, 0.0, h) {
                        parts.push((m, ROLE_SOLID, solid_rgba));
                    }
                }
            } else if let Some(prof) = el.get("profile").and_then(Value::as_array) {
                let mut pts = Vec::new();
                for seg in prof {
                    if let Some((s, e)) = parse_curve_endpoints(seg, scale) {
                        pts.push(s);
                        pts.push(e);
                    }
                }
                if pts.len() >= 3 {
                    let mut mn = [f64::INFINITY; 3];
                    let mut mx = [f64::NEG_INFINITY; 3];
                    for p in &pts {
                        for k in 0..3 {
                            mn[k] = mn[k].min(p[k]);
                            mx[k] = mx[k].max(p[k]);
                        }
                    }
                    let half_t = wall_thick * 0.5;
                    for k in 0..2 {
                        if (mx[k] - mn[k]) < 20.0 {
                            mn[k] -= half_t;
                            mx[k] += half_t;
                        }
                    }
                    parts.push((axis_box(mn, mx), ROLE_SOLID, solid_rgba));
                }
            }
        }
        "floor" | "roof" | "ceiling" | "toposolid" => {
            if let Some(bnd) = el.get("boundary").and_then(Value::as_array) {
                let (pts_xy, first_z) = extract_curve_loop_xy(bnd, scale);
                let mut holes_xy: Vec<Vec<[f64; 2]>> = Vec::new();
                if let Some(openings) = el.get("openings").and_then(Value::as_array) {
                    for op in openings {
                        let loop_arr = op
                            .as_array()
                            .or_else(|| op.get("boundary").and_then(Value::as_array));
                        if let Some(segs) = loop_arr {
                            let (h_pts, _) = extract_curve_loop_xy(segs, scale);
                            if h_pts.len() >= 3 {
                                holes_xy.push(h_pts);
                            }
                        }
                    }
                }
                if let Some(extra) = hosted_openings.get(&sync_key.to_lowercase()) {
                    holes_xy.extend(extra.iter().cloned());
                }
                let off = el.get("offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
                let z_top = if !level.is_empty() && level_z.contains_key(&level.to_lowercase()) {
                    lvl_z + off
                } else {
                    first_z.unwrap_or(0.0) + off
                };
                let thick = v03_ctx
                    .lookup_system_type(&kind, &type_name)
                    .map(|(t, _)| t)
                    .unwrap_or_else(|| resolve_slab_thickness_mm(el, &kind, scale, None));
                let (z0, z1) = if kind == "roof" {
                    (z_top, z_top + thick)
                } else {
                    (z_top - thick, z_top)
                };
                if let Some(m) = extruded_polygon_prism_with_holes(&pts_xy, &holes_xy, z0, z1) {
                    parts.push((m, ROLE_SOLID, solid_rgba));
                }
            }
        }
        "column" => {
            if let Some(bp) = el.get("base_point").and_then(|p| parse_pt3(p, scale)) {
                let z0 = if bp[2].abs() < 1e-3 && level_z.contains_key(&level.to_lowercase()) {
                    lvl_z
                } else {
                    bp[2]
                };
                let h = el
                    .get("height")
                    .and_then(Value::as_f64)
                    .map(|v| v * scale)
                    .or_else(|| {
                        let top_lvl = el.get("top_level").and_then(Value::as_str)?;
                        let tz = level_z.get(&top_lvl.to_lowercase()).copied()?;
                        let dh = tz - z0;
                        if dh > 10.0 {
                            Some(dh)
                        } else {
                            None
                        }
                    })
                    .unwrap_or(defs.column_default_height_mm);
                let (col_w, col_d) = resolve_column_dims_mm(el, scale, None);
                let hw = col_w * 0.5;
                let hd = col_d * 0.5;
                let rot_deg = el
                    .get("rotation_deg")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                if rot_deg.abs() > 1e-4 {
                    let (sr, cr) = rot_deg.to_radians().sin_cos();
                    let corners = [[-hw, -hd], [hw, -hd], [hw, hd], [-hw, hd]];
                    let pts_xy: Vec<[f64; 2]> = corners
                        .iter()
                        .map(|&[lx, ly]| [bp[0] + lx * cr - ly * sr, bp[1] + lx * sr + ly * cr])
                        .collect();
                    if let Some(m) = extruded_polygon_prism_with_holes(&pts_xy, &[], z0, z0 + h) {
                        parts.push((m, ROLE_SOLID, solid_rgba));
                    }
                } else {
                    parts.push((
                        axis_box(
                            [bp[0] - hw, bp[1] - hd, z0],
                            [bp[0] + hw, bp[1] + hd, z0 + h],
                        ),
                        ROLE_SOLID,
                        solid_rgba,
                    ));
                }
            }
        }
        "beam" => {
            if let Some(curve) = el.get("curve") {
                if let Some((p0, p1)) = parse_curve_endpoints(curve, scale) {
                    let (beam_w, beam_d) = resolve_beam_dims_mm(el, scale, None);
                    if let Some(m) = box_prism_along_segment(p0, p1, beam_w, -beam_d, 0.0) {
                        parts.push((m, ROLE_SOLID, solid_rgba));
                    }
                }
            }
        }
        "pipe" => {
            if let Some(curve) = el.get("curve") {
                if let Some((p0, p1)) = parse_curve_endpoints(curve, scale) {
                    let diam = positive_f64(el.get("diameter_mm")).unwrap_or(defs.pipe_diameter_mm);
                    let ins = non_neg_f64(el.get("insulation_mm")).unwrap_or(0.0);
                    if let Some(m) = cylinder_along_segment_3d(p0, p1, diam * 0.5, 12) {
                        parts.push((m, ROLE_SOLID, solid_rgba));
                    }
                    if ins > 1.0 {
                        if let Some(im) =
                            cylinder_along_segment_3d(p0, p1, diam * 0.5 + ins, 12)
                        {
                            parts.push((im, ROLE_INSULATION, insul_rgba));
                        }
                    }
                }
            }
        }
        "duct" => {
            if let Some(curve) = el.get("curve") {
                if let Some((p0, p1)) = parse_curve_endpoints(curve, scale) {
                    let shape = el
                        .get("shape")
                        .and_then(Value::as_str)
                        .unwrap_or("rectangular");
                    let ins = non_neg_f64(el.get("insulation_mm")).unwrap_or(0.0);
                    if shape.eq_ignore_ascii_case("round") {
                        let d =
                            positive_f64(el.get("diameter_mm")).unwrap_or(defs.duct_diameter_mm);
                        if let Some(m) = cylinder_along_segment_3d(p0, p1, d * 0.5, 12) {
                            parts.push((m, ROLE_SOLID, solid_rgba));
                        }
                        if ins > 1.0 {
                            if let Some(im) =
                                cylinder_along_segment_3d(p0, p1, d * 0.5 + ins, 12)
                            {
                                parts.push((im, ROLE_INSULATION, insul_rgba));
                            }
                        }
                    } else {
                        let bw = positive_f64(el.get("width_mm")).unwrap_or(defs.duct_width_mm);
                        let bh = positive_f64(el.get("height_mm")).unwrap_or(defs.duct_height_mm);
                        if let Some(m) = oriented_prism_along_segment_3d(p0, p1, bw, bh) {
                            parts.push((m, ROLE_SOLID, solid_rgba));
                        }
                        if ins > 1.0 {
                            if let Some(im) = oriented_prism_along_segment_3d(
                                p0,
                                p1,
                                bw + 2.0 * ins,
                                bh + 2.0 * ins,
                            ) {
                                parts.push((im, ROLE_INSULATION, insul_rgba));
                            }
                        }
                    }
                }
            }
        }
        "cable_tray" => {
            if let Some(curve) = el.get("curve") {
                if let Some((p0, p1)) = parse_curve_endpoints(curve, scale) {
                    let w = positive_f64(el.get("width_mm")).unwrap_or(defs.cable_tray_width_mm);
                    let h = positive_f64(el.get("height_mm")).unwrap_or(defs.cable_tray_height_mm);
                    if let Some(m) = oriented_prism_along_segment_3d(p0, p1, w, h) {
                        parts.push((m, ROLE_SOLID, solid_rgba));
                    }
                }
            }
        }
        "conduit" => {
            if let Some(curve) = el.get("curve") {
                if let Some((p0, p1)) = parse_curve_endpoints(curve, scale) {
                    let d =
                        positive_f64(el.get("diameter_mm")).unwrap_or(defs.conduit_diameter_mm);
                    if let Some(m) = cylinder_along_segment_3d(p0, p1, d * 0.5, 10) {
                        parts.push((m, ROLE_SOLID, solid_rgba));
                    }
                }
            }
        }
        "mep_equipment" => {
            if let Some(loc) = el.get("location").and_then(|p| parse_pt3(p, scale)) {
                let w = positive_f64(el.get("width_mm")).unwrap_or(defs.mep_equipment_size_mm[0]);
                let d = positive_f64(el.get("depth_mm")).unwrap_or(defs.mep_equipment_size_mm[1]);
                let h = positive_f64(el.get("height_mm")).unwrap_or(defs.mep_equipment_size_mm[2]);
                let hw = w * 0.5;
                let hd = d * 0.5;
                let z0 = if loc[2].abs() < 1e-3 && level_z.contains_key(&level.to_lowercase()) {
                    lvl_z
                } else {
                    loc[2]
                };
                parts.push((
                    axis_box(
                        [loc[0] - hw, loc[1] - hd, z0],
                        [loc[0] + hw, loc[1] + hd, z0 + h],
                    ),
                    ROLE_SOLID,
                    solid_rgba,
                ));
            }
        }
        "direct_shape" | "component_family" => {
            let m_val = el
                .get("mesh")
                .or_else(|| el.get("geometry_ref").and_then(|g| g.get("fallback_mesh")));
            if let Some(m) = m_val.and_then(|m| parse_inline_mesh(m, scale)) {
                parts.push((m, ROLE_SOLID, solid_rgba));
            }
        }
        "family_instance" | "door" | "window" => {
            let v03_parts =
                build_family_instance_v03_parts(el, v03_ctx, scale, lvl_z, solid_rgba);
            if !v03_parts.is_empty() {
                let first_c = v03_parts[0].2;
                color_rgb = [
                    (first_c[0].clamp(0.0, 1.0) * 255.0).round() as u8,
                    (first_c[1].clamp(0.0, 1.0) * 255.0).round() as u8,
                    (first_c[2].clamp(0.0, 1.0) * 255.0).round() as u8,
                ];
                opacity = first_c[3];
                parts.extend(v03_parts);
            } else if let Some(loc) = el.get("location").and_then(|p| parse_pt3(p, scale)) {
                let w = positive_f64(el.get("width_mm")).unwrap_or(if kind == "door" {
                    900.0
                } else if kind == "window" {
                    1200.0
                } else {
                    500.0
                });
                let d = positive_f64(el.get("depth_mm"))
                    .or_else(|| positive_f64(el.get("thickness_mm")))
                    .unwrap_or(if kind == "family_instance" {
                        500.0
                    } else {
                        160.0
                    });
                let h = positive_f64(el.get("height_mm")).unwrap_or(if kind == "door" {
                    2100.0
                } else if kind == "window" {
                    1400.0
                } else {
                    500.0
                });
                parts.push((
                    axis_box(
                        [loc[0] - w * 0.5, loc[1] - d * 0.5, loc[2]],
                        [loc[0] + w * 0.5, loc[1] + d * 0.5, loc[2] + h],
                    ),
                    ROLE_SOLID,
                    solid_rgba,
                ));
            }
        }
        _ => {}
    }

    if parts.is_empty() {
        return None;
    }

    let mut mn = [f64::INFINITY; 3];
    let mut mx = [f64::NEG_INFINITY; 3];
    let mut has_valid = false;
    for (raw, _, _) in &parts {
        if raw.0.len() < 3 || raw.1.is_empty() {
            continue;
        }
        for v in &raw.0 {
            if v[0].is_finite() && v[1].is_finite() && v[2].is_finite() {
                has_valid = true;
                for k in 0..3 {
                    let vm = v[k] * 0.001;
                    if vm < mn[k] {
                        mn[k] = vm;
                    }
                    if vm > mx[k] {
                        mx[k] = vm;
                    }
                }
            }
        }
    }
    if !has_valid {
        return None;
    }

    Some(ElementBuildOutput {
        sync_key,
        kind,
        discipline: discipline.to_string(),
        level,
        name,
        type_name,
        family_name,
        material: effective_material,
        color_rgb,
        opacity,
        parts,
        aabb_min_m: mn,
        aabb_max_m: mx,
    })
}

/// Convert `RawMesh` (in mm) to origin-rebased meters (`f32`) with crease-split normals.
fn compile_crease_mesh(
    raw: &RawMesh,
    origin_m: [f64; 3],
    y_up: bool,
    crease_deg: f32,
) -> Option<(Vec<f32>, Vec<f32>, Vec<u32>)> {
    let (verts_mm, raw_tris) = raw;
    let n_verts = verts_mm.len();
    if n_verts < 3 || raw_tris.is_empty() {
        return None;
    }

    // Filter valid triangles & convert vertices in f64 (subtracting origin_m before f32 cast!)
    let mut v_local: Vec<[f32; 3]> = Vec::with_capacity(n_verts);
    for v in verts_mm {
        let rx = (v[0] * 0.001 - origin_m[0]) as f32;
        let ry = (v[1] * 0.001 - origin_m[1]) as f32;
        let rz = (v[2] * 0.001 - origin_m[2]) as f32;
        if !rx.is_finite() || !ry.is_finite() || !rz.is_finite() {
            return None;
        }
        if y_up {
            v_local.push([rx, rz, -ry]);
        } else {
            v_local.push([rx, ry, rz]);
        }
    }

    let n_v_u32 = n_verts as u32;
    let tris: Vec<[u32; 3]> = raw_tris
        .iter()
        .copied()
        .filter(|t| {
            t[0] < n_v_u32
                && t[1] < n_v_u32
                && t[2] < n_v_u32
                && t[0] != t[1]
                && t[1] != t[2]
                && t[0] != t[2]
        })
        .collect();
    if tris.is_empty() {
        return None;
    }

    let n_tris = tris.len();
    let mut face_weighted: Vec<[f32; 3]> = Vec::with_capacity(n_tris);
    let mut face_unit: Vec<[f32; 3]> = Vec::with_capacity(n_tris);
    let mut v_tris: Vec<Vec<usize>> = vec![Vec::new(); n_verts];

    for (t_idx, &[i0, i1, i2]) in tris.iter().enumerate() {
        let a = v_local[i0 as usize];
        let b = v_local[i1 as usize];
        let c = v_local[i2 as usize];
        let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let ac = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
        let nx = ab[1] * ac[2] - ab[2] * ac[1];
        let ny = ab[2] * ac[0] - ab[0] * ac[2];
        let nz = ab[0] * ac[1] - ab[1] * ac[0];
        let len = (nx * nx + ny * ny + nz * nz).sqrt();
        face_weighted.push([nx, ny, nz]);
        if len > 1e-12 {
            face_unit.push([nx / len, ny / len, nz / len]);
        } else {
            face_unit.push([0.0, 0.0, 1.0]);
        }
        v_tris[i0 as usize].push(t_idx);
        v_tris[i1 as usize].push(t_idx);
        v_tris[i2 as usize].push(t_idx);
    }

    let cos_thresh = crease_deg.to_radians().cos();
    let mut has_crease = false;
    'outer: for list in &v_tris {
        if list.len() <= 1 {
            continue;
        }
        let n0 = face_unit[list[0]];
        for &tk in &list[1..] {
            let nk = face_unit[tk];
            if n0[0] * nk[0] + n0[1] * nk[1] + n0[2] * nk[2] < cos_thresh {
                has_crease = true;
                break 'outer;
            }
        }
    }

    if !has_crease {
        // Fast path: keep original indexed vertices and accumulate smooth vertex normals
        let mut positions = Vec::with_capacity(n_verts * 3);
        let mut normals = Vec::with_capacity(n_verts * 3);
        for (vi, p) in v_local.iter().enumerate() {
            positions.extend_from_slice(p);
            let mut sx = 0.0_f32;
            let mut sy = 0.0_f32;
            let mut sz = 0.0_f32;
            for &ti in &v_tris[vi] {
                let fw = face_weighted[ti];
                sx += fw[0];
                sy += fw[1];
                sz += fw[2];
            }
            let slen = (sx * sx + sy * sy + sz * sz).sqrt();
            if slen > 1e-12 {
                normals.extend_from_slice(&[sx / slen, sy / slen, sz / slen]);
            } else {
                normals.extend_from_slice(&[0.0, 0.0, 1.0]);
            }
        }
        let mut indices = Vec::with_capacity(n_tris * 3);
        for t in tris {
            indices.extend_from_slice(&t);
        }
        return Some((positions, normals, indices));
    }

    // Crease-split path: emit crisp per-corner normals and deduplicate identical (vi, normal) pairs
    // within this mesh so flat quads stay at 4 vertices instead of 6!
    let mut positions = Vec::with_capacity(n_tris * 9);
    let mut normals = Vec::with_capacity(n_tris * 9);
    let mut indices = Vec::with_capacity(n_tris * 3);
    let mut corner_map: HashMap<(u32, i32, i32, i32), u32> = HashMap::with_capacity(n_verts * 3);

    for (t_idx, &[i0, i1, i2]) in tris.iter().enumerate() {
        let u_n = face_unit[t_idx];
        for vi in [i0, i1, i2] {
            let mut sx = 0.0_f32;
            let mut sy = 0.0_f32;
            let mut sz = 0.0_f32;
            for &tk in &v_tris[vi as usize] {
                let nk = face_unit[tk];
                if u_n[0] * nk[0] + u_n[1] * nk[1] + u_n[2] * nk[2] >= cos_thresh {
                    let fw = face_weighted[tk];
                    sx += fw[0];
                    sy += fw[1];
                    sz += fw[2];
                }
            }
            let slen = (sx * sx + sy * sy + sz * sz).sqrt();
            let n = if slen > 1e-12 {
                [sx / slen, sy / slen, sz / slen]
            } else {
                u_n
            };
            let qkey = (
                vi,
                (n[0] * 1000.0).round() as i32,
                (n[1] * 1000.0).round() as i32,
                (n[2] * 1000.0).round() as i32,
            );
            let out_idx = *corner_map.entry(qkey).or_insert_with(|| {
                let next = (positions.len() / 3) as u32;
                positions.extend_from_slice(&v_local[vi as usize]);
                normals.extend_from_slice(&n);
                next
            });
            indices.push(out_idx);
        }
    }

    Some((positions, normals, indices))
}

/// Compile a Scene/BIM IR v0.1/v0.2 document into a `BPV1` binary buffer + stats.
pub fn pack_ir_to_bpv1(doc: &Value, opts: &PackOptions) -> Result<(Vec<u8>, PackStats), CliError> {
    let t0 = Instant::now();
    let units = doc.get("units").and_then(Value::as_str).unwrap_or("mm");
    let scale = if units.eq_ignore_ascii_case("m") {
        1000.0
    } else {
        1.0
    };
    let elements = doc
        .get("elements")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            CliError::new(
                EXIT_INPUT_ERROR,
                "INVALID_IR",
                "Scene/BIM IR JSON is missing top-level 'elements' array.",
            )
        })?;

    let mut level_z: HashMap<String, f64> = HashMap::new();
    let mut hosted_openings: HashMap<String, Vec<Vec<[f64; 2]>>> = HashMap::new();
    for el in elements {
        let kind_str = el.get("kind").and_then(Value::as_str).unwrap_or("");
        if kind_str.eq_ignore_ascii_case("level") {
            let z = el.get("elevation").and_then(Value::as_f64).unwrap_or(0.0) * scale;
            if let Some(n) = el.get("name").and_then(Value::as_str) {
                level_z.insert(n.to_lowercase(), z);
            }
            if let Some(sk) = el.get("sync_key").and_then(Value::as_str) {
                level_z.insert(sk.to_lowercase(), z);
            }
        } else if kind_str.eq_ignore_ascii_case("opening") {
            if let (Some(host_sk), Some(bnd)) = (
                el.get("host_sync_key").and_then(Value::as_str),
                el.get("boundary").and_then(Value::as_array),
            ) {
                let (h_pts, _) = extract_curve_loop_xy(bnd, scale);
                if h_pts.len() >= 3 {
                    hosted_openings
                        .entry(host_sk.to_lowercase())
                        .or_default()
                        .push(h_pts);
                }
            }
        }
    }

    let v03_ctx = IrV03Context::from_doc(doc, scale, &level_z);

    // Stage 1: Parallel IR -> RawMesh extraction across all CPU cores
    let built: Vec<ElementBuildOutput> = elements
        .par_iter()
        .enumerate()
        .filter_map(|(i, el)| {
            build_element_meshes(i, el, scale, &level_z, &hosted_openings, &v03_ctx)
        })
        .collect();

    // Compute world-space AABB in f64 meters
    let mut bbox_min = [f64::INFINITY; 3];
    let mut bbox_max = [f64::NEG_INFINITY; 3];
    for item in &built {
        for k in 0..3 {
            if item.aabb_min_m[k] < bbox_min[k] {
                bbox_min[k] = item.aabb_min_m[k];
            }
            if item.aabb_max_m[k] > bbox_max[k] {
                bbox_max[k] = item.aabb_max_m[k];
            }
        }
    }
    if built.is_empty() {
        bbox_min = [0.0, 0.0, 0.0];
        bbox_max = [0.0, 0.0, 0.0];
    }

    let centroid = [
        (bbox_min[0] + bbox_max[0]) * 0.5,
        (bbox_min[1] + bbox_max[1]) * 0.5,
        (bbox_min[2] + bbox_max[2]) * 0.5,
    ];
    let max_abs = centroid[0]
        .abs()
        .max(centroid[1].abs())
        .max(centroid[2].abs());
    let origin_rebased = !opts.no_rebase && (opts.force_rebase || max_abs > AUTO_REBASE_THRESHOLD_M);
    let origin_m = if origin_rebased {
        centroid
    } else {
        [0.0, 0.0, 0.0]
    };

    // Stage 2: Parallel crease-split normal compilation + f64->f32 RTE origin rebasing
    let compiled_per_entity: Vec<(PackedEntityMeta, Vec<PackedMeshChunk>)> = built
        .par_iter()
        .enumerate()
        .filter_map(|(idx, item)| {
            let express_id = (idx as u32) + 1;
            let mut chunks = Vec::with_capacity(item.parts.len());
            for (raw, role_flags, color_rgba) in &item.parts {
                if let Some((positions, normals, indices)) =
                    compile_crease_mesh(raw, origin_m, opts.y_up, opts.crease_deg)
                {
                    chunks.push(PackedMeshChunk {
                        express_id,
                        role_flags: *role_flags,
                        color_rgba: *color_rgba,
                        positions,
                        normals,
                        indices,
                    });
                }
            }
            if chunks.is_empty() {
                return None;
            }
            let meta = PackedEntityMeta {
                express_id,
                sync_key: item.sync_key.clone(),
                kind: item.kind.clone(),
                discipline: item.discipline.clone(),
                level: item.level.clone(),
                name: item.name.clone(),
                type_name: item.type_name.clone(),
                family_name: item.family_name.clone(),
                material: item.material.clone(),
                color_rgb: item.color_rgb,
                opacity: item.opacity,
                bbox_m: PackedBBox {
                    min: item.aabb_min_m,
                    max: item.aabb_max_m,
                },
            };
            Some((meta, chunks))
        })
        .collect();

    let mut entities_meta: Vec<PackedEntityMeta> = Vec::with_capacity(compiled_per_entity.len());
    let mut chunks: Vec<PackedMeshChunk> = Vec::with_capacity(compiled_per_entity.len());
    let mut total_verts: usize = 0;
    let mut total_indices: usize = 0;

    for (meta, ent_chunks) in compiled_per_entity {
        entities_meta.push(meta);
        for c in ent_chunks {
            total_verts += c.positions.len() / 3;
            total_indices += c.indices.len();
            chunks.push(c);
        }
    }

    let elapsed_ms = (t0.elapsed().as_secs_f64() * 1000.0 * 100.0).round() / 100.0;
    let up_axis = if opts.y_up { "y" } else { "z" };
    let mesh_count = chunks.len();
    let total_tris = total_indices / 3;

    let meta_json = json!({
        "schema_version": "bpv1",
        "units": "m",
        "up_axis": up_axis,
        "origin_m": origin_m,
        "origin_rebased": origin_rebased,
        "source": doc.get("source").cloned().unwrap_or(Value::Null),
        "bbox_m": {
            "min": bbox_min,
            "max": bbox_max,
            "center": centroid,
            "size": [
                bbox_max[0] - bbox_min[0],
                bbox_max[1] - bbox_min[1],
                bbox_max[2] - bbox_min[2],
            ],
        },
        "elapsed_ms": elapsed_ms,
        "stats": {
            "elements": entities_meta.len(),
            "meshes": mesh_count,
            "vertices": total_verts,
            "triangles": total_tris,
        },
        "entities": entities_meta,
    });
    let meta_bytes = serde_json::to_vec(&meta_json).map_err(|e| {
        CliError::new(
            EXIT_INTERNAL,
            "BPV1_META_ENCODE_ERROR",
            format!("Failed encoding BPV1 metadata JSON: {}", e),
        )
    })?;
    let meta_pad = (4 - (meta_bytes.len() % 4)) % 4;

    let total_bytes = BPV1_HEADER_BYTES
        + mesh_count * BPV1_MESH_DESC_BYTES
        + total_verts * 3 * 4
        + total_verts * 3 * 4
        + total_indices * 4
        + meta_bytes.len()
        + meta_pad;

    let mut out = Vec::with_capacity(total_bytes);

    // --- Header (104 bytes) ---
    let mut flags = FLAG_HAS_NORMALS;
    if origin_rebased {
        flags |= FLAG_ORIGIN_REBASED;
    }
    if opts.y_up {
        flags |= FLAG_Y_UP;
    }
    out.extend_from_slice(BPV1_MAGIC);
    out.extend_from_slice(&BPV1_VERSION.to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&(mesh_count as u32).to_le_bytes());
    out.extend_from_slice(&(total_verts as u32).to_le_bytes());
    out.extend_from_slice(&(total_indices as u32).to_le_bytes());
    out.extend_from_slice(&(meta_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(&0_u32.to_le_bytes());
    for v in origin_m {
        out.extend_from_slice(&v.to_le_bytes());
    }
    for v in bbox_min {
        out.extend_from_slice(&v.to_le_bytes());
    }
    for v in bbox_max {
        out.extend_from_slice(&v.to_le_bytes());
    }
    debug_assert_eq!(out.len(), BPV1_HEADER_BYTES);

    // --- Section 1: Mesh Descriptors (M * 44 bytes) ---
    let mut v_cursor: u32 = 0;
    let mut i_cursor: u32 = 0;
    for c in &chunks {
        let v_cnt = (c.positions.len() / 3) as u32;
        let i_cnt = c.indices.len() as u32;
        out.extend_from_slice(&c.express_id.to_le_bytes());
        out.extend_from_slice(&v_cursor.to_le_bytes());
        out.extend_from_slice(&v_cnt.to_le_bytes());
        out.extend_from_slice(&i_cursor.to_le_bytes());
        out.extend_from_slice(&i_cnt.to_le_bytes());
        for ch in c.color_rgba {
            out.extend_from_slice(&ch.to_le_bytes());
        }
        out.extend_from_slice(&c.role_flags.to_le_bytes());
        out.extend_from_slice(&0_u32.to_le_bytes());
        v_cursor += v_cnt;
        i_cursor += i_cnt;
    }

    // --- Section 2: Positions (V * 3 * f32) ---
    for c in &chunks {
        for &f in &c.positions {
            out.extend_from_slice(&f.to_le_bytes());
        }
    }

    // --- Section 3: Normals (V * 3 * f32) ---
    for c in &chunks {
        for &f in &c.normals {
            out.extend_from_slice(&f.to_le_bytes());
        }
    }

    // --- Section 4: Indices (I * u32, local 0..vertex_count) ---
    for c in &chunks {
        for &idx_u32 in &c.indices {
            out.extend_from_slice(&idx_u32.to_le_bytes());
        }
    }

    // --- Section 5: Metadata JSON (UTF-8 + 0..3 pad bytes) ---
    out.extend_from_slice(&meta_bytes);
    out.resize(out.len() + meta_pad, 0);

    let stats = PackStats {
        elements: entities_meta.len(),
        meshes: mesh_count,
        vertices: total_verts,
        triangles: total_tris,
        bytes: out.len(),
        origin_m,
        origin_rebased,
        up_axis,
        elapsed_ms,
    };

    Ok((out, stats))
}

pub fn run_pack_scene(args: &PackSceneArgs, json_mode: bool) -> Result<u8, CliError> {
    let raw_text = match args.input.as_deref() {
        Some(p) if p.as_os_str() != "-" => fs::read_to_string(p).map_err(|e| {
            CliError::new(
                EXIT_INPUT_ERROR,
                "PACK_READ_ERROR",
                format!("Failed reading IR file '{}': {}", p.display(), e),
            )
        })?,
        _ => {
            let mut buf = String::new();
            io::stdin().read_to_string(&mut buf).map_err(|e| {
                CliError::new(
                    EXIT_INPUT_ERROR,
                    "PACK_STDIN_ERROR",
                    format!("Failed reading IR from stdin: {}", e),
                )
            })?;
            buf
        }
    };

    let doc: Value = serde_json::from_str(&raw_text).map_err(|e| {
        CliError::new(
            EXIT_INPUT_ERROR,
            "INVALID_JSON",
            format!("Failed parsing IR JSON: {}", e),
        )
    })?;

    let opts = PackOptions {
        y_up: args.y_up,
        crease_deg: args.crease_deg,
        no_rebase: args.no_rebase,
        force_rebase: args.force_rebase,
    };
    let (bytes, stats) = pack_ir_to_bpv1(&doc, &opts)?;

    let write_stdout_binary = match args.out.as_deref() {
        Some(p) if p.as_os_str() == "-" => true,
        None => !io::stdout().is_terminal(),
        Some(_) => false,
    };

    if write_stdout_binary {
        let mut stdout = io::stdout().lock();
        stdout.write_all(&bytes).map_err(|e| {
            CliError::new(
                EXIT_INTERNAL,
                "PACK_WRITE_ERROR",
                format!("Failed writing BPV1 binary stream to stdout: {}", e),
            )
        })?;
        stdout.flush().ok();
        return Ok(0);
    }

    let out_path = match args.out.as_deref() {
        Some(p) => p.to_path_buf(),
        None => match args.input.as_deref() {
            Some(inp) if inp.as_os_str() != "-" => inp.with_extension("bpv"),
            _ => {
                return Err(CliError::new(
                    EXIT_INPUT_ERROR,
                    "MISSING_OUTPUT_PATH",
                    "Provide --out <file.bpv> (or --out - to stream binary to stdout).",
                ));
            }
        },
    };

    if let Some(parent) = out_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| {
                CliError::new(
                    EXIT_INTERNAL,
                    "PACK_MKDIR_ERROR",
                    format!("Failed creating output directory '{}': {}", parent.display(), e),
                )
            })?;
        }
    }
    fs::write(&out_path, &bytes).map_err(|e| {
        CliError::new(
            EXIT_INTERNAL,
            "PACK_WRITE_ERROR",
            format!("Failed writing BPV1 file '{}': {}", out_path.display(), e),
        )
    })?;

    if json_mode {
        println!(
            "{}",
            json!({
                "ok": true,
                "format": "BPV1",
                "out": out_path.display().to_string(),
                "stats": stats,
            })
        );
    } else {
        println!(
            "Packed BPV1 -> {} ({} bytes | {} elements, {} meshes, {} tris, {} verts | up={} | {:.2} ms)",
            out_path.display(),
            stats.bytes,
            stats.elements,
            stats.meshes,
            stats.triangles,
            stats.vertices,
            stats.up_axis,
            stats.elapsed_ms
        );
    }

    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_u32_le(buf: &[u8], off: usize) -> u32 {
        u32::from_le_bytes(buf[off..off + 4].try_into().unwrap())
    }

    fn read_f32_le(buf: &[u8], off: usize) -> f32 {
        f32::from_le_bytes(buf[off..off + 4].try_into().unwrap())
    }

    fn read_f64_le(buf: &[u8], off: usize) -> f64 {
        f64::from_le_bytes(buf[off..off + 8].try_into().unwrap())
    }

    #[test]
    fn bpv1_roundtrip_and_crisp_90deg_normals() {
        let doc = json!({
            "schema_version": "0.2",
            "units": "mm",
            "elements": [
                { "kind": "level", "sync_key": "lvl/0", "name": "L0", "elevation": 0.0 },
                {
                    "kind": "wall",
                    "sync_key": "wall/W1",
                    "level": "L0",
                    "height": 3000.0,
                    "thickness_mm": 200.0,
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [4000.0, 0.0, 0.0] }
                },
                {
                    "kind": "pipe",
                    "sync_key": "pipe/P1",
                    "level": "L0",
                    "diameter_mm": 100.0,
                    "insulation_mm": 25.0,
                    "curve": { "type": "line", "start": [0.0, 1000.0, 2000.0], "end": [3000.0, 1000.0, 2000.0] }
                }
            ]
        });

        let (buf, stats) = pack_ir_to_bpv1(&doc, &PackOptions::default()).unwrap();
        assert_eq!(&buf[0..4], BPV1_MAGIC);
        assert_eq!(read_u32_le(&buf, 4), BPV1_VERSION);
        // 1 wall mesh + 1 pipe solid + 1 pipe insulation = 3 meshes
        assert_eq!(stats.elements, 2);
        assert_eq!(stats.meshes, 3);
        assert_eq!(read_u32_le(&buf, 12), 3);

        let total_v = read_u32_le(&buf, 16) as usize;
        let total_i = read_u32_le(&buf, 20) as usize;
        let meta_len = read_u32_le(&buf, 24) as usize;

        let pos_off = BPV1_HEADER_BYTES + 3 * BPV1_MESH_DESC_BYTES;
        let nor_off = pos_off + total_v * 12;
        let idx_off = nor_off + total_v * 12;
        let meta_off = idx_off + total_i * 4;

        // First mesh is wall/W1: crisp 90-degree flat box -> 24 vertices, all cardinal unit normals!
        let wall_v_off = read_u32_le(&buf, BPV1_HEADER_BYTES + 4) as usize;
        let wall_v_cnt = read_u32_le(&buf, BPV1_HEADER_BYTES + 8) as usize;
        assert_eq!(wall_v_cnt, 24);
        for vi in wall_v_off..(wall_v_off + wall_v_cnt) {
            let nx = read_f32_le(&buf, nor_off + vi * 12);
            let ny = read_f32_le(&buf, nor_off + vi * 12 + 4);
            let nz = read_f32_le(&buf, nor_off + vi * 12 + 8);
            let max_c = nx.abs().max(ny.abs()).max(nz.abs());
            assert!(
                (max_c - 1.0).abs() < 1e-4,
                "Expected cardinal flat normal, got ({}, {}, {})",
                nx,
                ny,
                nz
            );
        }

        let meta: Value = serde_json::from_slice(&buf[meta_off..meta_off + meta_len]).unwrap();
        assert_eq!(meta["schema_version"], "bpv1");
        assert_eq!(meta["entities"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn bpv1_auto_rebases_msk77_survey_coordinates_and_supports_yup() {
        // Real-world MSK-77 coordinates ~2,500 km from origin in mm
        let base_x = 2_500_000_000.0;
        let base_y = 1_400_000_000.0;
        let doc = json!({
            "schema_version": "0.2",
            "units": "mm",
            "elements": [
                {
                    "kind": "column",
                    "sync_key": "col/msk",
                    "base_point": [base_x, base_y, 0.0],
                    "width_mm": 400.0,
                    "depth_mm": 400.0,
                    "height": 3000.0
                }
            ]
        });

        let opts = PackOptions {
            y_up: true,
            ..Default::default()
        };
        let (buf, stats) = pack_ir_to_bpv1(&doc, &opts).unwrap();
        assert!(stats.origin_rebased);
        assert_eq!(stats.up_axis, "y");
        let flags = read_u32_le(&buf, 8);
        assert_ne!(flags & FLAG_ORIGIN_REBASED, 0);
        assert_ne!(flags & FLAG_Y_UP, 0);

        let ox = read_f64_le(&buf, 32);
        let oy = read_f64_le(&buf, 40);
        assert!((ox - 2_500_000.0).abs() < 1.0);
        assert!((oy - 1_400_000.0).abs() < 1.0);

        // Local f32 vertices must be small around origin (within ±2 m), preserving sub-mm precision!
        let pos_off = BPV1_HEADER_BYTES + BPV1_MESH_DESC_BYTES;
        let mut min_y = f32::INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for vi in 0..stats.vertices {
            let x = read_f32_le(&buf, pos_off + vi * 12);
            let y = read_f32_le(&buf, pos_off + vi * 12 + 4);
            let z = read_f32_le(&buf, pos_off + vi * 12 + 8);
            assert!(x.abs() < 1.0 && z.abs() < 1.0, "Expected rebased coords, got ({x},{y},{z})");
            min_y = min_y.min(y);
            max_y = max_y.max(y);
        }
        // In Y-up mode, Z-height (3.0 m) maps to Y span = 3.0 m!
        assert!(((max_y - min_y) - 3.0).abs() < 1e-4);
    }
}
