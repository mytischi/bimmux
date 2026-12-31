//! Scene/BIM IR v0.1 & v0.2 -> closed f64 `TriMesh` `ClashBody` builders and Revit cache loader.

use crate::types::ClashBody;
use bimmux_geom::primitives::{
    axis_box, box_prism_along_segment, build_ramp_mesh, build_stair_mesh, column_prism,
    default_category_for_kind, extract_connected_keys, extract_curve_loop_xy,
    extrude_wall_profile_mesh, extruded_polygon_prism_with_holes, merge_raw_meshes, non_neg_f64,
    oriented_prism_along_segment_3d, parse_arc_mid, parse_curve_endpoints, parse_pt3,
    parse_wall_profile_2d, positive_f64, resolve_beam_dims_mm, resolve_column_dims_mm,
    resolve_constrained_height_mm, resolve_element_mesh, resolve_slab_thickness_with_source,
    resolve_wall_thickness_with_source, wall_curve_mesh, DimensionHints, RawMesh,
};
use bimmux_geom::railings::build_railing_mesh_v03;
use bimmux_ir::defaults::geometry_defaults;
use bimmux_ir::errors::{CliError, EXIT_INTERNAL};
use parry3d_f64::math::Vector;
use parry3d_f64::shape::TriMesh;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

pub(crate) struct BuiltMesh {
    pub mesh: TriMesh,
    pub min: [f64; 3],
    pub max: [f64; 3],
    pub centroid: [f64; 3],
}

pub(crate) fn build_trimesh(verts: Vec<[f64; 3]>, indices: Vec<[u32; 3]>) -> Option<BuiltMesh> {
    if verts.len() < 3 || indices.is_empty() {
        return None;
    }
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    let mut pverts = Vec::with_capacity(verts.len());
    for v in &verts {
        if !v[0].is_finite() || !v[1].is_finite() || !v[2].is_finite() {
            return None;
        }
        for k in 0..3 {
            if v[k] < min[k] {
                min[k] = v[k];
            }
            if v[k] > max[k] {
                max[k] = v[k];
            }
        }
        pverts.push(Vector::new(v[0], v[1], v[2]));
    }
    let clean_idx: Vec<[u32; 3]> = indices
        .into_iter()
        .filter(|t| {
            let n = pverts.len() as u32;
            t[0] < n && t[1] < n && t[2] < n && t[0] != t[1] && t[1] != t[2] && t[0] != t[2]
        })
        .collect();
    if clean_idx.is_empty() {
        return None;
    }
    let mesh = TriMesh::new(pverts, clean_idx).ok()?;
    let centroid = [
        (min[0] + max[0]) * 0.5,
        (min[1] + max[1]) * 0.5,
        (min[2] + max[2]) * 0.5,
    ];
    Some(BuiltMesh {
        mesh,
        min,
        max,
        centroid,
    })
}


/// Apply rigid Z-rotation (deg) in XY plane followed by translation `offset_mm` in f64
/// to every `ClashBody`'s `TriMesh`, AABB, centroid, and axis endpoints.
pub fn transform_clash_bodies(bodies: &mut [ClashBody], offset_mm: [f64; 3], rotation_deg: f64) {
    if !bimmux_geom::bpv1::has_rigid_transform(offset_mm, rotation_deg) {
        return;
    }
    for b in bodies.iter_mut() {
        let verts: Vec<[f64; 3]> = b
            .mesh
            .vertices()
            .iter()
            .map(|v| bimmux_geom::bpv1::transform_point_mm([v.x, v.y, v.z], offset_mm, rotation_deg))
            .collect();
        let indices: Vec<[u32; 3]> = b.mesh.indices().to_vec();
        if let Some(bm) = build_trimesh(verts, indices) {
            b.mesh = bm.mesh;
            b.aabb_min = bm.min;
            b.aabb_max = bm.max;
            b.centroid = bm.centroid;
        }
        if let Some((p0, p1)) = b.axis_endpoints {
            b.axis_endpoints = Some((
                bimmux_geom::bpv1::transform_point_mm(p0, offset_mm, rotation_deg),
                bimmux_geom::bpv1::transform_point_mm(p1, offset_mm, rotation_deg),
            ));
        }
    }
}

/// Result of compiling Scene/BIM IR elements into 3D clash bodies plus any non-fatal warnings
/// (such as family instances skipped because they lack real mesh/family_definition geometry).
#[derive(Debug, Clone, Default)]
pub struct BodiesBuildResult {
    pub bodies: Vec<ClashBody>,
    pub warnings: Vec<String>,
}

/// Convert a Scene/BIM IR v0.1/v0.2/v0.3 JSON document into `ClashBody` instances in millimeters.
#[allow(dead_code)]
pub fn bodies_from_ir(doc: &Value, source_set: &str) -> Vec<ClashBody> {
    bodies_from_ir_with_diagnostics(doc, source_set, None, None).bodies
}

/// Convert a Scene/BIM IR v0.1/v0.2/v0.3 JSON document into `ClashBody` instances in millimeters,
/// optionally using real element thicknesses/cross-sections from a Revit catalog (`--catalog`).
pub fn bodies_from_ir_with_hints(
    doc: &Value,
    source_set: &str,
    hints: Option<&DimensionHints>,
) -> Vec<ClashBody> {
    bodies_from_ir_with_diagnostics(doc, source_set, hints, None).bodies
}

/// Convert a Scene/BIM IR document into `ClashBody` instances in millimeters, using typed
/// `prebuilt` meshes when available to avoid parsing JSON vertex arrays.
pub fn bodies_from_ir_with_prebuilt(
    doc: &Value,
    source_set: &str,
    hints: Option<&DimensionHints>,
    prebuilt: Option<&bimmux_geom::PrebuiltMeshMap>,
) -> Vec<ClashBody> {
    bodies_from_ir_with_diagnostics(doc, source_set, hints, prebuilt).bodies
}

/// Convert a Scene/BIM IR document into `ClashBody` instances in millimeters and return any
/// geometry warnings (e.g. `family_instance`/`door`/`window` lacking geometry).
pub fn bodies_from_ir_with_diagnostics(
    doc: &Value,
    source_set: &str,
    hints: Option<&DimensionHints>,
    prebuilt: Option<&bimmux_geom::PrebuiltMeshMap>,
) -> BodiesBuildResult {
    let defs = geometry_defaults();
    let units = doc.get("units").and_then(Value::as_str).unwrap_or("mm");
    let scale = if units.eq_ignore_ascii_case("m") {
        1000.0
    } else {
        1.0
    };
    let elements = match doc.get("elements").and_then(Value::as_array) {
        Some(a) => a,
        None => return BodiesBuildResult::default(),
    };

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

    let v03_ctx = bimmux_geom::IrV03Context::from_doc(doc, scale, &level_z);
    let wall_orig_keys: HashMap<String, String> = elements
        .iter()
        .filter(|e| {
            e.get("kind")
                .and_then(Value::as_str)
                .is_some_and(|k| k.eq_ignore_ascii_case("wall"))
        })
        .filter_map(|e| {
            let sk = e.get("sync_key").and_then(Value::as_str)?;
            Some((sk.trim().to_lowercase(), sk.to_string()))
        })
        .collect();
    let mut fam_mesh_cache = bimmux_geom::FamilyLocalMeshCache::new();
    let mut bodies = Vec::new();
    let mut warnings = Vec::new();
    for (idx, el) in elements.iter().enumerate() {
        let kind = el
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_lowercase();
        if kind == "level" || kind == "grid" || kind == "room" || kind == "area" || kind == "opening"
        {
            continue;
        }
        let sync_key = el
            .get("sync_key")
            .and_then(Value::as_str)
            .map(|s| s.to_string())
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
        let fdef_cat = if matches!(kind.as_str(), "family_instance" | "door" | "window") {
            el.get("family_ref")
                .or_else(|| el.get("family_name"))
                .and_then(Value::as_str)
                .and_then(|k| v03_ctx.family_defs.get(&k.trim().to_lowercase()))
                .and_then(|fd| fd.get("category"))
                .and_then(Value::as_str)
        } else {
            None
        };
        let category = el
            .get("category")
            .or_else(|| el.get("revit").and_then(|r| r.get("category")))
            .and_then(Value::as_str)
            .or(fdef_cat)
            .unwrap_or_else(|| default_category_for_kind(&kind))
            .to_string();
        let unique_id = el
            .get("revit")
            .and_then(|r| r.get("unique_id"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let element_id = el
            .get("revit")
            .and_then(|r| r.get("element_id"))
            .and_then(Value::as_i64);
        let ifc_guid = el
            .get("extensions")
            .and_then(|x| x.get("ifc"))
            .and_then(|i| i.get("global_id"))
            .and_then(Value::as_str)
            .unwrap_or(&unique_id)
            .to_string();
        let ifc_class = el
            .get("extensions")
            .and_then(|x| {
                x.get("ifc_class")
                    .and_then(Value::as_str)
                    .or_else(|| x.get("ifc").and_then(|i| i.get("class")).and_then(Value::as_str))
            })
            .unwrap_or("")
            .trim()
            .to_string();
        let link_name = el
            .get("link_source")
            .and_then(|ls| ls.get("link_name"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let host_sync_key = el
            .get("host_sync_key")
            .and_then(Value::as_str)
            .map(|s| s.to_string());
        let host_id = host_sync_key.clone();
        let connected_keys = extract_connected_keys(el);
        let mut axis_endpoints: Option<([f64; 3], [f64; 3])> = None;
        let mut thickness_mm: f64 = 0.0;
        let mut joined_ids: HashSet<String> = HashSet::new();

        let geom: Option<RawMesh> = match kind.as_str() {
            "wall" => {
                let wall_thick_res = resolve_wall_thickness_with_source(
                    el,
                    scale,
                    Some(&v03_ctx.system_types_mm),
                    hints,
                );
                if wall_thick_res.used_default {
                    warnings.push(format!(
                        "wall '{}' has no explicit thickness (element, system_types, catalog, or type_name); using default {:.0}mm",
                        sync_key, wall_thick_res.mm
                    ));
                }
                let wall_thick = wall_thick_res.mm;
                thickness_mm = wall_thick;
                let sk_lower = sync_key.trim().to_lowercase();
                // Non-empty `profile` takes precedence over `curve` (matching Revit Wall.Create(doc, profile, ...)).
                if let Some(hw) = v03_ctx
                    .host_walls
                    .get(&sk_lower)
                    .filter(|hw| hw.profile.is_some())
                {
                    if hw.profile.as_ref().is_some_and(|p| p.is_vertical) {
                        axis_endpoints = Some((hw.p0, hw.p1));
                    }
                    // Preserve catalog/hint wall thickness override if present.
                    let mut hw_eff = hw.clone();
                    hw_eff.thickness_mm = wall_thick;
                    let pieces = bimmux_geom::build_plain_wall_meshes(&sk_lower, &hw_eff, &v03_ctx);
                    merge_raw_meshes(pieces)
                } else if let Some(prof) = el
                    .get("profile")
                    .and_then(Value::as_array)
                    .filter(|a| !a.is_empty())
                    .and_then(|segs| parse_wall_profile_2d(segs, el.get("curve"), scale))
                {
                    if prof.is_vertical {
                        let p1 = [
                            prof.origin[0] + prof.u_axis[0] * prof.len_mm,
                            prof.origin[1] + prof.u_axis[1] * prof.len_mm,
                            prof.origin[2] + prof.u_axis[2] * prof.len_mm,
                        ];
                        axis_endpoints = Some((prof.origin, p1));
                    }
                    extrude_wall_profile_mesh(&prof, wall_thick, &[])
                } else if let Some(curve) = el.get("curve") {
                    if let Some((mut p0, mut p1)) = parse_curve_endpoints(curve, scale) {
                        let base_off =
                            el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
                        let has_lvl =
                            !level.is_empty() && level_z.contains_key(&level.to_lowercase());
                        if has_lvl {
                            let target_z = lvl_z + base_off;
                            if (p0[2].abs() < 1e-3 && p1[2].abs() < 1e-3)
                                || ((p0[2] - target_z).abs() < 1.0
                                    && (p1[2] - target_z).abs() < 1.0)
                                || base_off.abs() > 1e-3
                            {
                                p0[2] = target_z;
                                p1[2] = target_z;
                            }
                        } else {
                            p0[2] += base_off;
                            p1[2] += base_off;
                        }
                        if parse_arc_mid(curve, scale).is_none() {
                            axis_endpoints = Some((p0, p1));
                        }
                        let h = resolve_constrained_height_mm(
                            el,
                            p0[2],
                            &level_z,
                            scale,
                            defs.wall_default_height_mm,
                        );
                        let len = (p1[0] - p0[0]).hypot(p1[1] - p0[1]);
                        match bimmux_geom::curtain_parts(el, &v03_ctx.curtain, scale)
                            .filter(|_| parse_arc_mid(curve, scale).is_none() && len > 1.0)
                        {
                            Some(boxes) => {
                                let dir = [(p1[0] - p0[0]) / len, (p1[1] - p0[1]) / len];
                                merge_raw_meshes(boxes.iter().map(|b| b.mesh(p0, dir)))
                            }
                            None => {
                                if let Some(hw) = v03_ctx.host_walls.get(&sk_lower) {
                                    for peer in
                                        bimmux_geom::wall_joined_peers_indexed(&sk_lower, &v03_ctx)
                                    {
                                        let orig = wall_orig_keys
                                            .get(&peer)
                                            .map(String::as_str)
                                            .unwrap_or(peer.as_str());
                                        joined_ids.insert(format!("{}:{}", source_set, orig));
                                    }
                                    // Preserve catalog/hint wall thickness override if present.
                                    let mut hw_eff = hw.clone();
                                    hw_eff.thickness_mm = wall_thick;
                                    let pieces = bimmux_geom::build_plain_wall_meshes(
                                        &sk_lower, &hw_eff, &v03_ctx,
                                    );
                                    merge_raw_meshes(pieces)
                                } else {
                                    wall_curve_mesh(curve, p0, p1, scale, wall_thick, 0.0, h)
                                }
                            }
                        }
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
            "floor" | "roof" | "ceiling" | "toposolid" => {
                let bnd_opt = el.get("boundary").and_then(Value::as_array);
                if bnd_opt.is_some() || (kind == "roof" && bimmux_geom::roof_has_extrusion(el)) {
                    let (pts_xy, first_z) = bnd_opt.map(|b| extract_curve_loop_xy(b, scale)).unwrap_or_default();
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
                    let z_top = if !level.is_empty() && level_z.contains_key(&level.to_lowercase())
                    {
                        lvl_z + off
                    } else {
                        first_z.unwrap_or(0.0) + off
                    };
                    let thick_res = resolve_slab_thickness_with_source(
                        el,
                        &kind,
                        scale,
                        Some(&v03_ctx.system_types_mm),
                        hints,
                    );
                    if thick_res.used_default {
                        warnings.push(format!(
                            "{} '{}' has no explicit thickness (element, system_types, catalog, or type_name); using default {:.0}mm",
                            kind, sync_key, thick_res.mm
                        ));
                    }
                    let thick = thick_res.mm;
                    if kind == "toposolid" {
                        bimmux_geom::build_toposolid_mesh(
                            &pts_xy, &holes_xy, el, scale, z_top, thick,
                        )
                    } else if kind == "roof" {
                        bimmux_geom::build_roof_mesh_from_ir(el, &holes_xy, scale, z_top, thick)
                    } else {
                        extruded_polygon_prism_with_holes(&pts_xy, &holes_xy, z_top - thick, z_top)
                    }
                } else {
                    None
                }
            }
            "column" => {
                if let Some(bp) = el.get("base_point").and_then(|p| parse_pt3(p, scale)) {
                    let z0 = if bp[2].abs() < 1e-3 && level_z.contains_key(&level.to_lowercase()) {
                        lvl_z
                    } else {
                        bp[2]
                    };
                    let h = resolve_constrained_height_mm(
                        el,
                        z0,
                        &level_z,
                        scale,
                        defs.column_default_height_mm,
                    );
                    let (col_w, col_d) = resolve_column_dims_mm(el, scale, hints);
                    thickness_mm = col_w.max(col_d);
                    column_prism(el, bp, col_w, col_d, z0, h)
                } else {
                    None
                }
            }
            "beam" => {
                if let Some(curve) = el.get("curve") {
                    if let Some((p0, p1)) = parse_curve_endpoints(curve, scale) {
                        let (beam_w, beam_d) = resolve_beam_dims_mm(el, scale, hints);
                        axis_endpoints = Some((p0, p1));
                        thickness_mm = beam_w;
                        box_prism_along_segment(p0, p1, beam_w, -beam_d, 0.0)
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
            "stair" => {
                thickness_mm = positive_f64(el.get("waist_thickness"))
                    .map(|v| v * scale)
                    .unwrap_or(defs.stair_waist_mm);
                build_stair_mesh(el, scale, &level_z)
            }
            "ramp" => {
                thickness_mm = positive_f64(el.get("thickness"))
                    .map(|v| v * scale)
                    .unwrap_or(defs.ramp_thickness_mm);
                build_ramp_mesh(el, scale, &level_z)
            }
            "railing" => {
                thickness_mm = positive_f64(el.get("thickness_mm"))
                    .unwrap_or(defs.railing_thickness_mm);
                build_railing_mesh_v03(el, scale, &level_z, &v03_ctx)
            }
            "pipe" => {
                if let Some(curve) = el.get("curve") {
                    if let Some((p0, p1)) = parse_curve_endpoints(curve, scale) {
                        let diam =
                            positive_f64(el.get("diameter_mm")).unwrap_or(defs.pipe_diameter_mm);
                        let ins = non_neg_f64(el.get("insulation_mm")).unwrap_or(0.0);
                        let outer = diam + 2.0 * ins;
                        axis_endpoints = Some((p0, p1));
                        thickness_mm = outer;
                        oriented_prism_along_segment_3d(p0, p1, outer, outer)
                    } else {
                        None
                    }
                } else {
                    None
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
                        let (w, h) = if shape.eq_ignore_ascii_case("round") {
                            let d = positive_f64(el.get("diameter_mm"))
                                .unwrap_or(defs.duct_diameter_mm);
                            (d + 2.0 * ins, d + 2.0 * ins)
                        } else {
                            let bw =
                                positive_f64(el.get("width_mm")).unwrap_or(defs.duct_width_mm);
                            let bh =
                                positive_f64(el.get("height_mm")).unwrap_or(defs.duct_height_mm);
                            (bw + 2.0 * ins, bh + 2.0 * ins)
                        };
                        axis_endpoints = Some((p0, p1));
                        thickness_mm = w.max(h);
                        oriented_prism_along_segment_3d(p0, p1, w, h)
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
            "cable_tray" => {
                if let Some(curve) = el.get("curve") {
                    if let Some((p0, p1)) = parse_curve_endpoints(curve, scale) {
                        let w = positive_f64(el.get("width_mm"))
                            .unwrap_or(defs.cable_tray_width_mm);
                        let h = positive_f64(el.get("height_mm"))
                            .unwrap_or(defs.cable_tray_height_mm);
                        axis_endpoints = Some((p0, p1));
                        thickness_mm = w.max(h);
                        oriented_prism_along_segment_3d(p0, p1, w, h)
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
            "conduit" => {
                if let Some(curve) = el.get("curve") {
                    if let Some((p0, p1)) = parse_curve_endpoints(curve, scale) {
                        let d = positive_f64(el.get("diameter_mm"))
                            .unwrap_or(defs.conduit_diameter_mm);
                        axis_endpoints = Some((p0, p1));
                        thickness_mm = d;
                        oriented_prism_along_segment_3d(p0, p1, d, d)
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
            "mep_equipment" => {
                if let Some(loc) = el.get("location").and_then(|p| parse_pt3(p, scale)) {
                    let w = positive_f64(el.get("width_mm"))
                        .unwrap_or(defs.mep_equipment_size_mm[0]);
                    let d = positive_f64(el.get("depth_mm"))
                        .unwrap_or(defs.mep_equipment_size_mm[1]);
                    let h = positive_f64(el.get("height_mm"))
                        .unwrap_or(defs.mep_equipment_size_mm[2]);
                    thickness_mm = w.max(d);
                    let hw = w * 0.5;
                    let hd = d * 0.5;
                    let z0 = if loc[2].abs() < 1e-3 && level_z.contains_key(&level.to_lowercase()) {
                        lvl_z
                    } else {
                        loc[2]
                    };
                    let z1 = z0 + h;
                    let rot_deg = el
                        .get("rotation_deg")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0);
                    if rot_deg.abs() > 1e-4 {
                        let (sr, cr) = rot_deg.to_radians().sin_cos();
                        let corners = [[-hw, -hd], [hw, -hd], [hw, hd], [-hw, hd]];
                        let pts_xy: Vec<[f64; 2]> = corners
                            .iter()
                            .map(|&[lx, ly]| [loc[0] + lx * cr - ly * sr, loc[1] + lx * sr + ly * cr])
                            .collect();
                        extruded_polygon_prism_with_holes(&pts_xy, &[], z0, z1)
                    } else {
                        Some(axis_box(
                            [loc[0] - hw, loc[1] - hd, z0],
                            [loc[0] + hw, loc[1] + hd, z1],
                        ))
                    }
                } else {
                    None
                }
            }
            "direct_shape" | "component_family" => prebuilt
                .and_then(|m| m.get(&sync_key))
                .and_then(|pg| bimmux_geom::merge_parts_to_raw_mesh(&pg.parts))
                .or_else(|| {
                    bimmux_geom::parse_inline_mesh_parts(el, scale)
                        .and_then(|mp| bimmux_geom::merge_parts_to_raw_mesh(&mp))
                })
                .or_else(|| resolve_element_mesh(el, scale)),
            "family_instance" | "door" | "window" => {
                let resolved = prebuilt
                    .and_then(|m| m.get(&sync_key))
                    .and_then(|pg| bimmux_geom::merge_parts_to_raw_mesh(&pg.parts))
                    .or_else(|| {
                        bimmux_geom::build_family_instance_v03_solid_mesh(
                            el,
                            &v03_ctx,
                            scale,
                            lvl_z,
                            &mut fam_mesh_cache,
                        )
                    })
                    .or_else(|| {
                        bimmux_geom::parse_inline_mesh_parts(el, scale)
                            .and_then(|mp| bimmux_geom::merge_parts_to_raw_mesh(&mp))
                    })
                    .or_else(|| resolve_element_mesh(el, scale));
                if resolved.is_none() {
                    warnings.push(format!(
                        "Skipped {} '{}' from 3D clash check: no family_definition, baked, or inline mesh geometry available.",
                        kind, sync_key
                    ));
                }
                resolved
            }
            _ => None,
        };

        if let Some((verts, indices)) = geom {
            if let Some(bm) = build_trimesh(verts, indices) {
                bodies.push(ClashBody {
                    id: format!("{}:{}", source_set, sync_key),
                    sync_key,
                    element_id,
                    unique_id,
                    ifc_guid,
                    ifc_class,
                    name,
                    kind,
                    category,
                    level,
                    source_set: source_set.to_string(),
                    link_name,
                    host_id,
                    host_sync_key,
                    joined_ids,
                    connected_keys,
                    mesh: bm.mesh,
                    aabb_min: bm.min,
                    aabb_max: bm.max,
                    centroid: bm.centroid,
                    axis_endpoints,
                    thickness_mm,
                });
            }
        }
    }
    BodiesBuildResult { bodies, warnings }
}

// ---------------------------------------------------------------------------
// Revit Clash Geometry Cache Loader (`pull_clash_geometry` dump file)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct RevitClashDump {
    elements: Vec<RevitClashElem>,
}

#[derive(Deserialize)]
struct RevitClashElem {
    id: String,
    #[serde(default)]
    sync_key: String,
    element_id: Option<i64>,
    #[serde(default)]
    unique_id: String,
    #[serde(default)]
    ifc_guid: String,
    #[serde(default)]
    ifc_class: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    category: String,
    #[serde(default)]
    level: String,
    #[serde(default)]
    link_name: String,
    #[serde(default)]
    host_id: Option<String>,
    #[serde(default)]
    joined_ids: Vec<String>,
    vertices: Vec<f64>,
    indices: Vec<u32>,
}

pub fn bodies_from_revit_cache(path: &Path) -> Result<Vec<ClashBody>, CliError> {
    let raw = fs::read_to_string(path).map_err(|e| {
        CliError::new(
            EXIT_INTERNAL,
            "CLASH_CACHE_READ_ERROR",
            format!("Failed reading Revit clash geometry cache '{}': {}", path.display(), e),
        )
    })?;
    let dump: RevitClashDump = serde_json::from_str(&raw).map_err(|e| {
        CliError::new(
            EXIT_INTERNAL,
            "CLASH_CACHE_PARSE_ERROR",
            format!("Failed parsing Revit clash geometry cache: {}", e),
        )
    })?;

    let mut bodies = Vec::with_capacity(dump.elements.len());
    for el in dump.elements {
        if el.vertices.len() < 9 || el.indices.len() < 3 {
            continue;
        }
        let verts: Vec<[f64; 3]> = el.vertices.as_chunks::<3>().0.to_vec();
        let idx: Vec<[u32; 3]> = el.indices.as_chunks::<3>().0.to_vec();
        if let Some(bm) = build_trimesh(verts, idx) {
            let src = if el.link_name.is_empty() {
                "revit:host".to_string()
            } else {
                format!("revit:link:{}", el.link_name)
            };
            bodies.push(ClashBody {
                id: el.id,
                sync_key: el.sync_key,
                element_id: el.element_id,
                unique_id: el.unique_id,
                ifc_guid: el.ifc_guid,
                ifc_class: el.ifc_class,
                name: el.name,
                kind: el.kind,
                category: el.category,
                level: el.level,
                source_set: src,
                link_name: el.link_name,
                host_id: el.host_id,
                host_sync_key: None,
                joined_ids: el.joined_ids.into_iter().collect(),
                connected_keys: Vec::new(),
                mesh: bm.mesh,
                aabb_min: bm.min,
                aabb_max: bm.max,
                centroid: bm.centroid,
                axis_endpoints: None,
                thickness_mm: 0.0,
            });
        }
    }
    Ok(bodies)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn wall_with_curve_z_and_base_offset_does_not_double_z() {
        let doc = json!({
            "schema_version": "0.2",
            "units": "mm",
            "elements": [
                { "kind": "level", "sync_key": "lvl/GL", "name": "GL", "elevation": 0.0 },
                {
                    "kind": "wall",
                    "sync_key": "wall/upper",
                    "level": "GL",
                    "base_offset": 2400.0,
                    "height": 2600.0,
                    "thickness_mm": 60.0,
                    "curve": {
                        "type": "line",
                        "start": [0.0, 0.0, 2400.0],
                        "end": [3000.0, 0.0, 2400.0]
                    }
                }
            ]
        });
        let bodies = bodies_from_ir(&doc, "test");
        assert_eq!(bodies.len(), 1);
        let b = &bodies[0];
        assert!((b.aabb_min[2] - 2400.0).abs() < 1e-3, "got min_z={}", b.aabb_min[2]);
        assert!((b.aabb_max[2] - 5000.0).abs() < 1e-3, "got max_z={}", b.aabb_max[2]);
    }

    #[test]
    fn roof_extrudes_up_and_floor_extrudes_down() {
        let doc = json!({
            "schema_version": "0.2",
            "units": "mm",
            "elements": [
                { "kind": "level", "sync_key": "lvl/GL", "name": "GL", "elevation": 0.0 },
                {
                    "kind": "floor",
                    "sync_key": "slab/1f",
                    "level": "GL",
                    "offset": 3000.0,
                    "thickness_mm": 160.0,
                    "boundary": [
                        { "type": "line", "start": [0.0, 0.0, 0.0], "end": [2000.0, 0.0, 0.0] },
                        { "type": "line", "start": [2000.0, 0.0, 0.0], "end": [2000.0, 2000.0, 0.0] },
                        { "type": "line", "start": [2000.0, 2000.0, 0.0], "end": [0.0, 2000.0, 0.0] },
                        { "type": "line", "start": [0.0, 2000.0, 0.0], "end": [0.0, 0.0, 0.0] }
                    ]
                },
                {
                    "kind": "roof",
                    "sync_key": "roof/top",
                    "level": "GL",
                    "offset": 6000.0,
                    "thickness_mm": 160.0,
                    "boundary": [
                        { "type": "line", "start": [0.0, 0.0, 0.0], "end": [2000.0, 0.0, 0.0] },
                        { "type": "line", "start": [2000.0, 0.0, 0.0], "end": [2000.0, 2000.0, 0.0] },
                        { "type": "line", "start": [2000.0, 2000.0, 0.0], "end": [0.0, 2000.0, 0.0] },
                        { "type": "line", "start": [0.0, 2000.0, 0.0], "end": [0.0, 0.0, 0.0] }
                    ]
                }
            ]
        });
        let bodies = bodies_from_ir(&doc, "test");
        let floor = bodies.iter().find(|b| b.sync_key == "slab/1f").unwrap();
        let roof = bodies.iter().find(|b| b.sync_key == "roof/top").unwrap();
        assert!((floor.aabb_min[2] - 2840.0).abs() < 1e-3);
        assert!((floor.aabb_max[2] - 3000.0).abs() < 1e-3);
        assert!((roof.aabb_min[2] - 6000.0).abs() < 1e-3);
        assert!((roof.aabb_max[2] - 6160.0).abs() < 1e-3);
    }

    #[test]
    fn slender_column_40x40_not_inflated_to_400mm() {
        let doc = json!({
            "schema_version": "0.2",
            "units": "mm",
            "elements": [
                { "kind": "level", "sync_key": "lvl/GL", "name": "GL", "elevation": 0.0 },
                {
                    "kind": "column",
                    "sync_key": "col/mullion_explicit",
                    "level": "GL",
                    "base_point": [1000.0, 1000.0, 0.0],
                    "height": 2000.0,
                    "width_mm": 40.0,
                    "depth_mm": 40.0,
                    "type_name": "Steel Mullion 40x40"
                },
                {
                    "kind": "column",
                    "sync_key": "col/mullion_byname",
                    "level": "GL",
                    "base_point": [2000.0, 1000.0, 0.0],
                    "height": 2000.0,
                    "type_name": "SHS 50x50"
                }
            ]
        });
        let bodies = bodies_from_ir(&doc, "test");
        let c1 = bodies.iter().find(|b| b.sync_key == "col/mullion_explicit").unwrap();
        let c2 = bodies.iter().find(|b| b.sync_key == "col/mullion_byname").unwrap();
        assert!(((c1.aabb_max[0] - c1.aabb_min[0]) - 40.0).abs() < 1e-3);
        assert!(((c1.aabb_max[1] - c1.aabb_min[1]) - 40.0).abs() < 1e-3);
        assert!(((c2.aabb_max[0] - c2.aabb_min[0]) - 50.0).abs() < 1e-3);
        assert!(((c2.aabb_max[1] - c2.aabb_min[1]) - 50.0).abs() < 1e-3);
    }

    #[test]
    fn round_column_is_a_cylinder_whatever_its_rotation() {
        for rot in [0.0, 30.0] {
            let doc = json!({
                "schema_version": "0.3", "units": "mm",
                "elements": [
                    { "kind": "level", "sync_key": "lvl/GL", "name": "GL", "elevation": 0.0 },
                    { "kind": "column", "sync_key": "col/round", "level": "GL", "base_point": [1000.0, 2000.0, 0.0],
                      "height": 3000.0, "width_mm": 400.0, "depth_mm": 400.0, "rotation_deg": rot,
                      "extensions": { "bimcraft_round": true } }
                ]
            });
            let bodies = bodies_from_ir(&doc, "test");
            let c = bodies.iter().find(|b| b.sync_key == "col/round").unwrap();
            for i in 0..2 {
                assert!(((c.aabb_max[i] - c.aabb_min[i]) - 400.0).abs() < 1e-3);
            }
            let volume = parry3d_f64::shape::Shape::mass_properties(&c.mesh, 1.0).mass();
            let exact = std::f64::consts::PI * 200.0 * 200.0 * 3000.0;
            assert!((volume / exact - 1.0).abs() < 0.002, "volume {} vs {}", volume, exact);
        }
    }

    #[test]
    fn arc135_wall_opening_cuts_clash_body_volume_and_allows_clear_pass_through() {
        let doc = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "kind": "level", "sync_key": "lvl/1", "name": "Level 1", "elevation": 0.0 },
                {
                    "kind": "wall",
                    "sync_key": "wall/w1",
                    "level": "Level 1",
                    "thickness_mm": 200.0,
                    "height": 3000.0,
                    "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [5000.0, 0.0, 0.0] }
                },
                {
                    "kind": "opening",
                    "sync_key": "op/w1",
                    "host_sync_key": "wall/w1",
                    "boundary": [
                        { "type": "line", "start": [1500.0, 0.0, 900.0], "end": [3000.0, 0.0, 900.0] },
                        { "type": "line", "start": [3000.0, 0.0, 900.0], "end": [3000.0, 0.0, 2400.0] },
                        { "type": "line", "start": [3000.0, 0.0, 2400.0], "end": [1500.0, 0.0, 2400.0] },
                        { "type": "line", "start": [1500.0, 0.0, 2400.0], "end": [1500.0, 0.0, 900.0] }
                    ]
                },
                // Duct passing cleanly through the center of the opening (X=2250, Z=1650)
                {
                    "kind": "duct",
                    "sync_key": "duct/clear",
                    "width_mm": 400.0,
                    "height_mm": 400.0,
                    "curve": { "type": "line", "start": [2250.0, -800.0, 1650.0], "end": [2250.0, 800.0, 1650.0] }
                },
                // Duct hitting the solid pier next to the opening (X=500, Z=1650)
                {
                    "kind": "duct",
                    "sync_key": "duct/hit",
                    "width_mm": 400.0,
                    "height_mm": 400.0,
                    "curve": { "type": "line", "start": [500.0, -800.0, 1650.0], "end": [500.0, 800.0, 1650.0] }
                }
            ]
        });

        let bodies = bodies_from_ir(&doc, "test");
        let wall = bodies.iter().find(|b| b.sync_key == "wall/w1").unwrap();
        let verts: Vec<[f64; 3]> = wall.mesh.vertices().iter().map(|v| [v.x, v.y, v.z]).collect();
        let tris: Vec<[u32; 3]> = wall.mesh.indices().to_vec();
        let vol = bimmux_geom::mesh_signed_volume(&(verts, tris));
        let expected = (5000.0 * 3000.0 - 1500.0 * 1500.0) * 200.0;
        assert!(
            (vol - expected).abs() / expected < 1e-6,
            "clash wall volume={vol} expected={expected}"
        );

        let report = crate::engine::run_clash_detection(&bodies, &crate::types::ClashMatrixConfig::default());
        assert_eq!(report.clashes.len(), 1, "only duct/hit should clash: {:?}", report.clashes);
        let pair_keys = [
            report.clashes[0].element_a.sync_key.as_str(),
            report.clashes[0].element_b.sync_key.as_str(),
        ];
        assert!(pair_keys.contains(&"duct/hit"));
        assert!(!pair_keys.contains(&"duct/clear"));
    }

    #[test]
    fn arc147_joined_l_t_x_walls_produce_zero_clashes() {
        let doc = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "kind": "level", "sync_key": "lvl/1", "name": "Level 1", "elevation": 0.0 },
                // Closed rectangle (4 L-joints) + interior T-joint stem
                { "kind": "wall", "sync_key": "w/s", "level": "Level 1", "thickness_mm": 200.0, "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [0.0, 0.0, 0.0], "end": [6000.0, 0.0, 0.0] } },
                { "kind": "wall", "sync_key": "w/e", "level": "Level 1", "thickness_mm": 200.0, "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [6000.0, 0.0, 0.0], "end": [6000.0, 4000.0, 0.0] } },
                { "kind": "wall", "sync_key": "w/n", "level": "Level 1", "thickness_mm": 200.0, "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [6000.0, 4000.0, 0.0], "end": [0.0, 4000.0, 0.0] } },
                { "kind": "wall", "sync_key": "w/w", "level": "Level 1", "thickness_mm": 200.0, "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [0.0, 4000.0, 0.0], "end": [0.0, 0.0, 0.0] } },
                { "kind": "wall", "sync_key": "w/t", "level": "Level 1", "thickness_mm": 150.0, "height": 3000.0, "join_ends": true, "curve": { "type": "line", "start": [3000.0, 0.0, 0.0], "end": [3000.0, 4000.0, 0.0] } }
            ]
        });

        let bodies = bodies_from_ir(&doc, "test");
        assert_eq!(bodies.len(), 5);
        // Even with construction joint exclusions disabled, mitred/trimmed walls do not penetrate each other!
        let cfg = crate::types::ClashMatrixConfig {
            ignore_construction_joints: false,
            ignore_joined: false,
            ..Default::default()
        };
        let report = crate::engine::run_clash_detection(&bodies, &cfg);
        assert!(
            report.clashes.is_empty(),
            "joined walls should not clash even without joint exclusions: {:?}",
            report.clashes
        );
    }

    #[test]
    fn stair_ramp_and_hosted_railing_build_clash_bodies() {
        let doc = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "kind": "level", "sync_key": "lvl/1", "name": "Level 1", "elevation": 0.0 },
                { "kind": "level", "sync_key": "lvl/2", "name": "Level 2", "elevation": 3000.0 },
                {
                    "kind": "stair",
                    "sync_key": "stair/s1",
                    "level": "Level 1",
                    "top_level": "Level 2",
                    "start": [0.0, 0.0, 0.0],
                    "end": [4500.0, 0.0, 0.0],
                    "width": 1200.0
                },
                {
                    "kind": "ramp",
                    "sync_key": "ramp/r1",
                    "level": "Level 1",
                    "width": 1500.0,
                    "height": 600.0,
                    "curve": { "type": "line", "start": [0.0, 4000.0, 0.0], "end": [7200.0, 4000.0, 600.0] }
                },
                {
                    "kind": "railing",
                    "sync_key": "rail/left",
                    "level": "Level 1",
                    "host_sync_key": "stair/s1",
                    "side": "left",
                    "height": 1100.0
                }
            ]
        });
        let bodies = bodies_from_ir(&doc, "test");
        assert_eq!(bodies.len(), 3);
        let st = bodies.iter().find(|b| b.sync_key == "stair/s1").unwrap();
        let rm = bodies.iter().find(|b| b.sync_key == "ramp/r1").unwrap();
        let rl = bodies.iter().find(|b| b.sync_key == "rail/left").unwrap();
        assert_eq!(st.category, "OST_Stairs");
        assert_eq!(rm.category, "OST_Ramps");
        assert_eq!(rl.category, "OST_StairsRailing");
        assert!(rl.aabb_max[2] > 4000.0);
    }

    #[test]
    fn sloped_toposolid_with_hole_has_exact_bbox_volume_and_no_false_clash_above_low_corner() {
        let doc = json!({
            "schema_version": "0.3",
            "units": "mm",
            "system_types": [
                {
                    "kind": "toposolid",
                    "name": "Lawn",
                    "thickness_mm": 200.0,
                    "layers": [
                        { "function": "structure", "material": "Grass", "thickness_mm": 200.0 }
                    ]
                }
            ],
            "elements": [
                { "kind": "level", "sync_key": "lvl/1", "name": "Level 1", "elevation": 0.0 },
                {
                    "kind": "toposolid",
                    "sync_key": "site/terrain",
                    "level": "Level 1",
                    "type_name": "Lawn",
                    "boundary": [
                        { "type": "line", "start": [0.0, 0.0, 0.0], "end": [10000.0, 0.0, 0.0] },
                        { "type": "line", "start": [10000.0, 0.0, 0.0], "end": [10000.0, 8000.0, 0.0] },
                        { "type": "line", "start": [10000.0, 8000.0, 0.0], "end": [0.0, 8000.0, 0.0] },
                        { "type": "line", "start": [0.0, 8000.0, 0.0], "end": [0.0, 0.0, 0.0] }
                    ],
                    "openings": [
                        {
                            "boundary": [
                                { "type": "line", "start": [4000.0, 3000.0, 0.0], "end": [6000.0, 3000.0, 0.0] },
                                { "type": "line", "start": [6000.0, 3000.0, 0.0], "end": [6000.0, 5000.0, 0.0] },
                                { "type": "line", "start": [6000.0, 5000.0, 0.0], "end": [4000.0, 5000.0, 0.0] },
                                { "type": "line", "start": [4000.0, 5000.0, 0.0], "end": [4000.0, 3000.0, 0.0] }
                            ]
                        }
                    ],
                    "points": [
                        [0.0, 0.0, -1000.0],
                        [0.0, 8000.0, -1000.0],
                        [10000.0, 0.0, 0.0],
                        [10000.0, 8000.0, 0.0],
                        [4000.0, 3000.0, -600.0],
                        [6000.0, 3000.0, -400.0],
                        [6000.0, 5000.0, -400.0],
                        [4000.0, 5000.0, -600.0]
                    ]
                },
                // Body hovering above the low corner (where terrain top is -950..-850 mm)
                // but still below the high corner (0 mm): would falsely clash with a flat prism at -200..0.
                {
                    "kind": "column",
                    "sync_key": "col/above_low",
                    "level": "Level 1",
                    "base_point": [1000.0, 1000.0, -500.0],
                    "height": 400.0,
                    "width_mm": 400.0,
                    "depth_mm": 400.0
                },
                // Body genuinely penetrating the high end of the slope (where terrain top is -150..-50 mm).
                {
                    "kind": "column",
                    "sync_key": "col/hit_high",
                    "level": "Level 1",
                    "base_point": [9000.0, 1000.0, -300.0],
                    "height": 400.0,
                    "width_mm": 400.0,
                    "depth_mm": 400.0
                }
            ]
        });

        let bodies = bodies_from_ir(&doc, "test");
        let topo = bodies.iter().find(|b| b.sync_key == "site/terrain").unwrap();
        assert!((topo.aabb_min[0] - 0.0).abs() < 1e-3);
        assert!((topo.aabb_min[1] - 0.0).abs() < 1e-3);
        assert!((topo.aabb_min[2] - (-1200.0)).abs() < 1e-3, "min_z={}", topo.aabb_min[2]);
        assert!((topo.aabb_max[0] - 10000.0).abs() < 1e-3);
        assert!((topo.aabb_max[1] - 8000.0).abs() < 1e-3);
        assert!((topo.aabb_max[2] - 0.0).abs() < 1e-3, "max_z={}", topo.aabb_max[2]);

        let verts: Vec<[f64; 3]> = topo.mesh.vertices().iter().map(|v| [v.x, v.y, v.z]).collect();
        let tris: Vec<[u32; 3]> = topo.mesh.indices().to_vec();
        let vol = bimmux_geom::mesh_signed_volume(&(verts, tris));
        let expected_vol = (10000.0 * 8000.0 - 2000.0 * 2000.0) * 200.0;
        assert!(
            (vol - expected_vol).abs() / expected_vol < 1e-5,
            "volume={vol} expected={expected_vol}"
        );

        let report = crate::engine::run_clash_detection(&bodies, &crate::types::ClashMatrixConfig::default());
        assert_eq!(
            report.clashes.len(),
            1,
            "only col/hit_high should clash with sloped terrain: {:?}",
            report.clashes
        );
        let pair = [
            report.clashes[0].element_a.sync_key.as_str(),
            report.clashes[0].element_b.sync_key.as_str(),
        ];
        assert!(pair.contains(&"site/terrain"));
        assert!(pair.contains(&"col/hit_high"));
        assert!(!pair.contains(&"col/above_low"));
    }

    #[test]
    fn arc225_gable_profile_wall_zero_clashes_above_slope_and_catches_real_hit() {
        let profile = json!([
            { "type": "line", "start": [0.0, 0.0, 0.0], "end": [6000.0, 0.0, 0.0] },
            { "type": "line", "start": [6000.0, 0.0, 0.0], "end": [3000.0, 0.0, 3000.0] },
            { "type": "line", "start": [3000.0, 0.0, 3000.0], "end": [0.0, 0.0, 0.0] }
        ]);

        for with_curve in [false, true] {
            let mut wall = json!({
                "kind": "wall",
                "sync_key": "wall/gable",
                "level": "Level 1",
                "thickness_mm": 200.0,
                "height": 3000.0,
                "profile": profile
            });
            if with_curve {
                wall["curve"] = json!({
                    "type": "line",
                    "start": [0.0, 0.0, 0.0],
                    "end": [6000.0, 0.0, 0.0]
                });
            }

            // 1. Beam sitting inside the 6000x3000 full-height rectangle, right above the sloped edge
            // At X=1000, gable roof edge is at Z=1000; beam spans Z in [1800, 2200] (well outside triangle!)
            let doc_clear = json!({
                "schema_version": "0.4",
                "units": "mm",
                "elements": [
                    { "kind": "level", "sync_key": "lvl/1", "name": "Level 1", "elevation": 0.0 },
                    wall.clone(),
                    {
                        "kind": "beam",
                        "sync_key": "beam/above_slope",
                        "level": "Level 1",
                        "width_mm": 200.0,
                        "depth_mm": 400.0,
                        "curve": {
                            "type": "line",
                            "start": [1000.0, -800.0, 2200.0],
                            "end": [1000.0, 800.0, 2200.0]
                        }
                    }
                ]
            });

            let bodies_clear = bodies_from_ir(&doc_clear, "test");
            let w_body = bodies_clear
                .iter()
                .find(|b| b.sync_key == "wall/gable")
                .expect("gable wall body");
            let verts: Vec<[f64; 3]> = w_body.mesh.vertices().iter().map(|v| [v.x, v.y, v.z]).collect();
            let tris: Vec<[u32; 3]> = w_body.mesh.indices().to_vec();
            let vol = bimmux_geom::mesh_signed_volume(&(verts, tris));
            let expected_vol = 0.5 * 6000.0 * 3000.0 * 200.0;
            assert!(
                (vol - expected_vol).abs() / expected_vol < 1e-6,
                "with_curve={with_curve}: clash body vol={vol} expected={expected_vol}"
            );

            let rep_clear = crate::engine::run_clash_detection(
                &bodies_clear,
                &crate::types::ClashMatrixConfig::default(),
            );
            assert!(
                rep_clear.clashes.is_empty(),
                "with_curve={with_curve}: beam above gable slope must have 0 clashes, got {:?}",
                rep_clear.clashes
            );

            // 2. Beam piercing the triangular gable body at X=3000, Z in [1100, 1500] MUST clash!
            let doc_hit = json!({
                "schema_version": "0.4",
                "units": "mm",
                "elements": [
                    { "kind": "level", "sync_key": "lvl/1", "name": "Level 1", "elevation": 0.0 },
                    wall,
                    {
                        "kind": "beam",
                        "sync_key": "beam/above_slope",
                        "level": "Level 1",
                        "width_mm": 200.0,
                        "depth_mm": 400.0,
                        "curve": {
                            "type": "line",
                            "start": [1000.0, -800.0, 2200.0],
                            "end": [1000.0, 800.0, 2200.0]
                        }
                    },
                    {
                        "kind": "beam",
                        "sync_key": "beam/hit_gable",
                        "level": "Level 1",
                        "width_mm": 200.0,
                        "depth_mm": 400.0,
                        "curve": {
                            "type": "line",
                            "start": [3000.0, -800.0, 1500.0],
                            "end": [3000.0, 800.0, 1500.0]
                        }
                    }
                ]
            });

            let bodies_hit = bodies_from_ir(&doc_hit, "test");
            let rep_hit = crate::engine::run_clash_detection(
                &bodies_hit,
                &crate::types::ClashMatrixConfig::default(),
            );
            assert_eq!(
                rep_hit.clashes.len(),
                1,
                "with_curve={with_curve}: expected exactly 1 clash with beam/hit_gable, got {:?}",
                rep_hit.clashes
            );
            let pair = [
                rep_hit.clashes[0].element_a.sync_key.as_str(),
                rep_hit.clashes[0].element_b.sync_key.as_str(),
            ];
            assert!(pair.contains(&"wall/gable"));
            assert!(pair.contains(&"beam/hit_gable"));
            assert!(!pair.contains(&"beam/above_slope"));
        }
    }

    #[test]
    fn arc225_rotated_gable_wall_with_opening_clash_precision() {
        let angle = 37.0_f64.to_radians();
        let (sin_a, cos_a) = angle.sin_cos();
        let n_xy = [-sin_a, cos_a];
        let pt = |u: f64, w: f64, z: f64| -> [f64; 3] {
            [u * cos_a + w * n_xy[0], u * sin_a + w * n_xy[1], z]
        };

        let doc = json!({
            "schema_version": "0.4",
            "units": "mm",
            "elements": [
                { "kind": "level", "sync_key": "lvl/1", "name": "Level 1", "elevation": 0.0 },
                {
                    "kind": "wall",
                    "sync_key": "wall/rot_gable",
                    "level": "Level 1",
                    "thickness_mm": 200.0,
                    "profile": [
                        { "type": "line", "start": pt(0.0, 0.0, 0.0), "end": pt(6000.0, 0.0, 0.0) },
                        { "type": "line", "start": pt(6000.0, 0.0, 0.0), "end": pt(3000.0, 0.0, 3000.0) },
                        { "type": "line", "start": pt(3000.0, 0.0, 3000.0), "end": pt(0.0, 0.0, 0.0) }
                    ]
                },
                {
                    "kind": "opening",
                    "sync_key": "op/rot_win",
                    "host_sync_key": "wall/rot_gable",
                    "boundary": [
                        { "type": "line", "start": pt(2400.0, 0.0, 600.0), "end": pt(3600.0, 0.0, 600.0) },
                        { "type": "line", "start": pt(3600.0, 0.0, 600.0), "end": pt(3600.0, 0.0, 1600.0) },
                        { "type": "line", "start": pt(3600.0, 0.0, 1600.0), "end": pt(2400.0, 0.0, 1600.0) },
                        { "type": "line", "start": pt(2400.0, 0.0, 1600.0), "end": pt(2400.0, 0.0, 600.0) }
                    ]
                },
                // 1. Duct passing cleanly through the hosted window opening (u=3000, z=1100)
                {
                    "kind": "duct",
                    "sync_key": "duct/through_win",
                    "width_mm": 300.0,
                    "height_mm": 300.0,
                    "curve": { "type": "line", "start": pt(3000.0, -700.0, 1100.0), "end": pt(3000.0, 700.0, 1100.0) }
                },
                // 2. Column standing inside world AABB of the rotated wall, 1000 mm off the wall plane (would falsely clash with axis_box!)
                {
                    "kind": "column",
                    "sync_key": "col/off_plane",
                    "level": "Level 1",
                    "base_point": pt(3000.0, 1000.0, 0.0),
                    "height": 2500.0,
                    "width_mm": 300.0,
                    "depth_mm": 300.0
                },
                // 3. Duct genuinely hitting solid rotated gable body at u=1600, z=800 (below roof slope z=1600, left of window u=2400)
                {
                    "kind": "duct",
                    "sync_key": "duct/hit_pier",
                    "width_mm": 300.0,
                    "height_mm": 300.0,
                    "curve": { "type": "line", "start": pt(1600.0, -700.0, 800.0), "end": pt(1600.0, 700.0, 800.0) }
                }
            ]
        });

        let bodies = bodies_from_ir(&doc, "test");
        let w = bodies
            .iter()
            .find(|b| b.sync_key == "wall/rot_gable")
            .expect("rotated gable wall");
        let verts: Vec<[f64; 3]> = w.mesh.vertices().iter().map(|v| [v.x, v.y, v.z]).collect();
        let tris: Vec<[u32; 3]> = w.mesh.indices().to_vec();
        let vol = bimmux_geom::mesh_signed_volume(&(verts, tris));
        let expected_vol = (0.5 * 6000.0 * 3000.0 - 1200.0 * 1000.0) * 200.0;
        assert!(
            (vol - expected_vol).abs() / expected_vol < 1e-6,
            "rotated gable+opening vol={vol} expected={expected_vol}"
        );

        let report = crate::engine::run_clash_detection(
            &bodies,
            &crate::types::ClashMatrixConfig::default(),
        );
        assert_eq!(
            report.clashes.len(),
            1,
            "only duct/hit_pier should clash: {:?}",
            report.clashes
        );
        let pair = [
            report.clashes[0].element_a.sync_key.as_str(),
            report.clashes[0].element_b.sync_key.as_str(),
        ];
        assert!(pair.contains(&"wall/rot_gable"));
        assert!(pair.contains(&"duct/hit_pier"));
        assert!(!pair.contains(&"duct/through_win"));
        assert!(!pair.contains(&"col/off_plane"));
    }

    #[test]
    fn gable_roof_clash_uses_actual_sloped_solid_not_flat_box() {
        // 8000x6000 gable roof at z_eave=3000, 30 deg slope on y=0 and y=6000 edges,
        // gables on x=8000 and x=0 edges. Ridge underside at y=3000 is ~4732.05 mm.
        let doc = json!({
            "schema_version": "0.4",
            "units": "mm",
            "elements": [
                { "kind": "level", "sync_key": "lvl/L1", "name": "Level 1", "elevation": 0.0 },
                {
                    "kind": "roof",
                    "sync_key": "roof/gable",
                    "level": "Level 1",
                    "offset": 3000.0,
                    "thickness_mm": 250.0,
                    "slope_deg": 30.0,
                    "boundary": [
                        { "type": "line", "start": [0.0, 0.0, 3000.0], "end": [8000.0, 0.0, 3000.0] },
                        { "type": "line", "start": [8000.0, 0.0, 3000.0], "end": [8000.0, 6000.0, 3000.0] },
                        { "type": "line", "start": [8000.0, 6000.0, 3000.0], "end": [0.0, 6000.0, 3000.0] },
                        { "type": "line", "start": [0.0, 6000.0, 3000.0], "end": [0.0, 0.0, 3000.0] }
                    ],
                    "edge_slopes": [
                        { "defines_slope": true, "slope_deg": 30.0 },
                        { "defines_slope": false },
                        { "defines_slope": true, "slope_deg": 30.0 },
                        { "defines_slope": false }
                    ]
                },
                // 1. Attic beam at y=3000, z=3600..3900 (strictly under gable ridge ~4732 mm, above eave 3000 mm).
                // A flat roof at 3000..3250 wouldn't catch a beam at 4800, and a beam at 3100 would falsely clash with a flat box.
                {
                    "kind": "duct",
                    "sync_key": "duct/attic_clear",
                    "width_mm": 200.0,
                    "height_mm": 200.0,
                    "curve": { "type": "line", "start": [1000.0, 3000.0, 3125.0], "end": [7000.0, 3000.0, 3125.0] }
                },
                // 2. Duct punching directly through the sloped gable roof near ridge (y=3000, z=4800).
                {
                    "kind": "duct",
                    "sync_key": "duct/hits_ridge",
                    "width_mm": 250.0,
                    "height_mm": 250.0,
                    "curve": { "type": "line", "start": [4000.0, 2000.0, 4800.0], "end": [4000.0, 4000.0, 4800.0] }
                }
            ]
        });

        let bodies = bodies_from_ir(&doc, "test");
        let roof = bodies
            .iter()
            .find(|b| b.sync_key == "roof/gable")
            .expect("gable roof body");
        let expected_top = 3000.0 + 3000.0 * 30.0_f64.to_radians().tan() + 250.0 / 30.0_f64.to_radians().cos();
        assert!((roof.aabb_max[2] - expected_top).abs() < 0.1);

        let report = crate::engine::run_clash_detection(
            &bodies,
            &crate::types::ClashMatrixConfig::default(),
        );
        assert_eq!(
            report.clashes.len(),
            1,
            "only duct/hits_ridge should clash with sloped gable roof: {:?}",
            report.clashes
        );
        let pair = [
            report.clashes[0].element_a.sync_key.as_str(),
            report.clashes[0].element_b.sync_key.as_str(),
        ];
        assert!(pair.contains(&"roof/gable"));
        assert!(pair.contains(&"duct/hits_ridge"));
        assert!(!pair.contains(&"duct/attic_clear"));
    }
}
