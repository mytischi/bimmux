//! Pure-Rust Scene/BIM IR v0.1..v0.3 -> `ViewerScenePayload` compiler & 3D-diff engine.
//!
//! Replaces the 3,900-line Python `ui/viewer_engine.py` + `ui/viewer_v03.py` compiler with a
//! single canonical Rust implementation sharing geometry, colors (`kind_style`), and v0.3
//! parametric evaluation with `bpv1.rs` and canonical split hashes with `bimmux-ir`.

use crate::bpv1::{
    build_element_meshes, has_rigid_transform, infer_color_and_opacity,
    orient_closed_shells_outward, prefix_sync_key, transform_point_mm, transform_raw_mesh_mm,
    ROLE_INSULATION, ROLE_SOLID,
};
use crate::prebuilt::PrebuiltMeshMap;
use crate::primitives::{
    axis_box, extract_curve_loop_xy, extruded_polygon_prism_with_holes, parse_curve_endpoints,
    parse_pt3, positive_f64, resolve_beam_dims_mm, resolve_column_dims_mm,
    resolve_slab_thickness_with_source, resolve_wall_thickness_with_source, wall_curve_length_mm,
    RawMesh,
};
use crate::v03::{compile_family_instance_v03_details, IrV03Context, ROLE_CONNECTOR};
use bimmux_ir::annotations::{element_annotations, winning_color};
use bimmux_ir::defaults::geometry_defaults;
use bimmux_ir::ir::compute_split_hashes;
use rayon::prelude::*;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};

pub const VIEWER_SCHEMA_VERSION: &str = "0.1";

const CLASH_FAIL_RGB: [u8; 3] = [234, 67, 53];
const CLASH_WARN_RGB: [u8; 3] = [245, 158, 11];

#[derive(Debug, Clone)]
pub struct SceneOptions {
    pub title: Option<String>,
    pub default_mode: Option<String>,
    /// Include inline meter-normalized mesh arrays (`vertices` / `indices`) for WebGL2 / Canvas2D / offline HTML.
    pub include_meshes: bool,
    pub origin_override_m: Option<[f64; 3]>,
    pub offset_mm: [f64; 3],
    pub rotation_deg: f64,
    pub key_prefix: Option<String>,
    pub source_id: Option<String>,
    pub source_label: Option<String>,
    pub source_discipline: Option<String>,
    /// Optional section / plan cut plane: clips every mesh and generates solid planar caps.
    pub section_plane: Option<crate::section::SectionCutPlane>,
}

impl Default for SceneOptions {
    fn default() -> Self {
        Self {
            title: None,
            default_mode: None,
            include_meshes: true,
            origin_override_m: None,
            offset_mm: [0.0, 0.0, 0.0],
            rotation_deg: 0.0,
            key_prefix: None,
            source_id: None,
            source_label: None,
            source_discipline: None,
            section_plane: None,
        }
    }
}

fn transform_pt_m_val(pt_val: &mut Value, offset_mm: [f64; 3], rotation_deg: f64) {
    if let Some(arr) = pt_val.as_array_mut() {
        if arr.len() >= 3 {
            if let (Some(x), Some(y), Some(z)) =
                (arr[0].as_f64(), arr[1].as_f64(), arr[2].as_f64())
            {
                let p = transform_point_mm([x * 1000.0, y * 1000.0, z * 1000.0], offset_mm, rotation_deg);
                arr[0] = json!(r4(p[0] * 0.001));
                arr[1] = json!(r4(p[1] * 0.001));
                arr[2] = json!(r4(p[2] * 0.001));
            }
        }
    }
}

fn r4(v: f64) -> f64 {
    let rv = (v * 10_000.0).round() / 10_000.0;
    if rv == 0.0 {
        0.0
    } else {
        rv
    }
}

fn severity_rank(status: &str) -> u8 {
    match status.to_lowercase().as_str() {
        "fail" | "error" | "critical" => 3,
        "warn" | "warning" | "major" => 2,
        "ok" | "info" | "minor" => 1,
        _ => 0,
    }
}

fn normalize_status(raw: &str) -> &'static str {
    match raw.to_lowercase().as_str() {
        "fail" | "error" | "critical" => "fail",
        "warn" | "warning" | "major" => "warn",
        "ok" | "pass" => "ok",
        "info" | "minor" => "info",
        _ => "info",
    }
}

/// Compare two IR documents by `sync_key` using canonical `compute_split_hashes`.
pub fn compare_ir_scenes(curr_doc: &Value, prev_doc: &Value) -> Value {
    let mut curr_map: HashMap<String, &Map<String, Value>> = HashMap::new();
    if let Some(els) = curr_doc.get("elements").and_then(Value::as_array) {
        for el in els {
            if let Some(obj) = el.as_object() {
                if let Some(sk) = obj.get("sync_key").and_then(Value::as_str) {
                    if !sk.is_empty() {
                        curr_map.insert(sk.to_string(), obj);
                    }
                }
            }
        }
    }

    let mut prev_map: HashMap<String, &Map<String, Value>> = HashMap::new();
    let mut prev_order: Vec<String> = Vec::new();
    if let Some(els) = prev_doc.get("elements").and_then(Value::as_array) {
        for el in els {
            if let Some(obj) = el.as_object() {
                if let Some(sk) = obj.get("sync_key").and_then(Value::as_str) {
                    if !sk.is_empty() {
                        prev_order.push(sk.to_string());
                        prev_map.insert(sk.to_string(), obj);
                    }
                }
            }
        }
    }

    let mut statuses = Map::new();
    let mut hashes = Map::new();
    let mut added = 0usize;
    let mut modified_geom = 0usize;
    let mut modified_meta = 0usize;
    let mut unchanged = 0usize;

    for (sk, obj) in &curr_map {
        let ch = compute_split_hashes(obj);
        hashes.insert(
            sk.clone(),
            json!({ "geom_hash": ch.geometry_hash, "meta_hash": ch.meta_hash }),
        );
        let st = if let Some(prev_obj) = prev_map.get(sk) {
            let ph = compute_split_hashes(prev_obj);
            if ch.geometry_hash != ph.geometry_hash {
                modified_geom += 1;
                "modified_geom"
            } else if ch.meta_hash != ph.meta_hash {
                modified_meta += 1;
                "modified_meta"
            } else {
                unchanged += 1;
                "unchanged"
            }
        } else {
            added += 1;
            "added"
        };
        statuses.insert(sk.clone(), Value::String(st.to_string()));
    }

    let mut removed_elements: Vec<Value> = Vec::new();
    for sk in prev_order {
        if !curr_map.contains_key(&sk) {
            if let Some(prev_obj) = prev_map.get(&sk) {
                statuses.insert(sk.clone(), Value::String("removed".to_string()));
                removed_elements.push(Value::Object((*prev_obj).clone()));
            }
        }
    }
    let removed = removed_elements.len();

    json!({
        "statuses": Value::Object(statuses),
        "hashes": Value::Object(hashes),
        "removed_elements": removed_elements,
        "summary": {
            "added": added,
            "modified_geom": modified_geom,
            "modified_meta": modified_meta,
            "removed": removed,
            "unchanged": unchanged,
        }
    })
}

fn build_levels(doc: &Value, scale: f64, z_offset_mm: f64, key_prefix: Option<&str>) -> (HashMap<String, f64>, Vec<Value>) {
    let mut level_z_mm: HashMap<String, f64> = HashMap::new();
    let mut levels: Vec<(f64, Value)> = Vec::new();
    if let Some(els) = doc.get("elements").and_then(Value::as_array) {
        for el in els {
            if el
                .get("kind")
                .and_then(Value::as_str)
                .is_some_and(|k| k.eq_ignore_ascii_case("level"))
            {
                let name = el
                    .get("name")
                    .and_then(Value::as_str)
                    .or_else(|| el.get("sync_key").and_then(Value::as_str))
                    .unwrap_or("Level");
                let elev_mm = el.get("elevation").and_then(Value::as_f64).unwrap_or(0.0) * scale;
                level_z_mm.insert(name.to_lowercase(), elev_mm);
                if let Some(sk) = el.get("sync_key").and_then(Value::as_str) {
                    level_z_mm.insert(sk.to_lowercase(), elev_mm);
                }
                let raw_sk = el.get("sync_key").and_then(Value::as_str).unwrap_or("");
                let world_elev_mm = elev_mm + z_offset_mm;
                levels.push((
                    world_elev_mm,
                    json!({
                        "name": name,
                        "elevation_m": r4(world_elev_mm * 0.001),
                        "sync_key": if raw_sk.is_empty() { String::new() } else { prefix_sync_key(key_prefix, raw_sk) },
                    }),
                ));
            }
        }
    }
    levels.sort_by(|a, b| a.0.total_cmp(&b.0));
    (level_z_mm, levels.into_iter().map(|(_, v)| v).collect())
}

fn collect_hosted_openings(doc: &Value, scale: f64) -> HashMap<String, Vec<Vec<[f64; 2]>>> {
    let mut map: HashMap<String, Vec<Vec<[f64; 2]>>> = HashMap::new();
    if let Some(els) = doc.get("elements").and_then(Value::as_array) {
        for el in els {
            if el
                .get("kind")
                .and_then(Value::as_str)
                .is_some_and(|k| k.eq_ignore_ascii_case("opening"))
            {
                if let (Some(host), Some(bnd)) = (
                    el.get("host_sync_key").and_then(Value::as_str),
                    el.get("boundary").and_then(Value::as_array),
                ) {
                    let (loop_xy, _) = extract_curve_loop_xy(bnd, scale);
                    if loop_xy.len() >= 3 {
                        map.entry(host.to_lowercase()).or_default().push(loop_xy);
                    }
                }
            }
        }
    }
    map
}

fn raw_mesh_to_json(raw: &RawMesh, role: u32, rgba: [f32; 4]) -> Option<Value> {
    let (verts_mm, tris) = raw;
    if verts_mm.len() < 3 || tris.is_empty() {
        return None;
    }
    let mut flat_v = Vec::with_capacity(verts_mm.len() * 3);
    for v in verts_mm {
        if !v[0].is_finite() || !v[1].is_finite() || !v[2].is_finite() {
            return None;
        }
        flat_v.push(r4(v[0] * 0.001));
        flat_v.push(r4(v[1] * 0.001));
        flat_v.push(r4(v[2] * 0.001));
    }
    let n = verts_mm.len() as u32;
    let mut flat_i = Vec::with_capacity(tris.len() * 3);
    for &[a, b, c] in tris {
        if a < n && b < n && c < n && a != b && b != c && a != c {
            flat_i.push(a);
            flat_i.push(b);
            flat_i.push(c);
        }
    }
    if flat_i.is_empty() {
        return None;
    }
    let role_str = match role {
        ROLE_INSULATION => "insulation",
        ROLE_CONNECTOR => "connector",
        _ => "solid",
    };
    let rgb = [
        (rgba[0].clamp(0.0, 1.0) * 255.0).round() as u8,
        (rgba[1].clamp(0.0, 1.0) * 255.0).round() as u8,
        (rgba[2].clamp(0.0, 1.0) * 255.0).round() as u8,
    ];
    Some(json!({
        "role": role_str,
        "opacity": r4(rgba[3] as f64),
        "color_rgb": rgb,
        "vertices": flat_v,
        "indices": flat_i,
    }))
}

fn extract_annotations_meta(el: &Value) -> (String, Option<[u8; 3]>, Vec<Value>) {
    let mut best_rank = 0u8;
    let mut best_status = "none".to_string();
    let mut out = Vec::new();

    if let Some(anns) = el.get("annotations").and_then(Value::as_array) {
        for ann in anns {
            let Some(obj) = ann.as_object() else {
                continue;
            };
            let st = normalize_status(
                obj.get("status").and_then(Value::as_str).unwrap_or("info"),
            );
            let col = obj
                .get("color_rgb")
                .and_then(Value::as_array)
                .filter(|a| a.len() >= 3)
                .map(|a| {
                    [
                        a[0].as_u64().unwrap_or(180).min(255) as u8,
                        a[1].as_u64().unwrap_or(180).min(255) as u8,
                        a[2].as_u64().unwrap_or(180).min(255) as u8,
                    ]
                });
            let rank = severity_rank(st);
            if rank > best_rank {
                best_rank = rank;
                best_status = st.to_string();
            }
            out.push(json!({
                "filter": obj.get("filter").and_then(Value::as_str).unwrap_or(""),
                "domain": obj.get("domain").and_then(Value::as_str).unwrap_or("general"),
                "status": st,
                "message": obj.get("message").and_then(Value::as_str).unwrap_or(""),
                "color_rgb": col,
                "metrics": obj.get("metrics").cloned().unwrap_or_else(|| json!({})),
            }));
        }
    }

    let typed: Vec<_> = element_annotations(el).filter_map(Result::ok).collect();
    (best_status, winning_color(&typed), out)
}

fn build_element_connectors(el: &Value, scale: f64) -> Vec<Value> {
    let mut out = Vec::new();
    if let Some(conns) = el.get("connectors").and_then(Value::as_array) {
        for (idx, c) in conns.iter().enumerate() {
            let Some(pt) = c
                .get("origin")
                .or_else(|| c.get("point"))
                .or_else(|| c.get("location"))
                .and_then(|p| parse_pt3(p, scale))
            else {
                continue;
            };
            let dir = c
                .get("direction")
                .and_then(|d| parse_pt3(d, 1.0))
                .unwrap_or([0.0, 0.0, 1.0]);
            let p_m = [r4(pt[0] * 0.001), r4(pt[1] * 0.001), r4(pt[2] * 0.001)];
            let tip_m = [
                r4(p_m[0] + dir[0] * 0.065),
                r4(p_m[1] + dir[1] * 0.065),
                r4(p_m[2] + dir[2] * 0.065),
            ];
            out.push(json!({
                "id": c.get("id").or_else(|| c.get("name")).and_then(Value::as_str)
                    .map(String::from)
                    .unwrap_or_else(|| format!("conn_{}", idx + 1)),
                "kind": c.get("kind").or_else(|| c.get("domain")).and_then(Value::as_str).unwrap_or("mep"),
                "domain": c.get("domain").and_then(Value::as_str).unwrap_or("mep"),
                "flow_direction": c.get("flow_direction").or_else(|| c.get("flow")).and_then(Value::as_str).unwrap_or(""),
                "diameter_mm": c.get("diameter_mm").cloned().unwrap_or(Value::Null),
                "point_m": p_m,
                "tip_m": tip_m,
                "direction": [r4(dir[0]), r4(dir[1]), r4(dir[2])],
                "color_rgb": [56, 189, 248],
                "connected_to": c.get("connected_to").cloned().unwrap_or(Value::Null),
            }));
        }
    }
    out
}

fn compute_bbox_from_parts_and_lines(
    parts: &[(RawMesh, u32, [f32; 4])],
    lines_m: &[Value],
) -> Option<([f64; 3], [f64; 3])> {
    let mut mn = [f64::INFINITY; 3];
    let mut mx = [f64::NEG_INFINITY; 3];
    let mut any = false;

    for (raw, _, _) in parts {
        for v in &raw.0 {
            if v[0].is_finite() && v[1].is_finite() && v[2].is_finite() {
                any = true;
                for k in 0..3 {
                    let vm = v[k] * 0.001;
                    mn[k] = mn[k].min(vm);
                    mx[k] = mx[k].max(vm);
                }
            }
        }
    }
    for seg in lines_m {
        if let Some(arr) = seg.as_array() {
            for pt in arr {
                if let Some(p) = pt.as_array() {
                    if p.len() >= 3 {
                        if let (Some(x), Some(y), Some(z)) =
                            (p[0].as_f64(), p[1].as_f64(), p[2].as_f64())
                        {
                            any = true;
                            mn[0] = mn[0].min(x);
                            mn[1] = mn[1].min(y);
                            mn[2] = mn[2].min(z);
                            mx[0] = mx[0].max(x);
                            mx[1] = mx[1].max(y);
                            mx[2] = mx[2].max(z);
                        }
                    }
                }
            }
        }
    }
    any.then_some(([r4(mn[0]), r4(mn[1]), r4(mn[2])], [r4(mx[0]), r4(mx[1]), r4(mx[2])]))
}

fn transform_bbox_m(
    bmin: [f64; 3],
    bmax: [f64; 3],
    offset_mm: [f64; 3],
    rotation_deg: f64,
) -> ([f64; 3], [f64; 3]) {
    if !has_rigid_transform(offset_mm, rotation_deg) {
        return (
            [r4(bmin[0]), r4(bmin[1]), r4(bmin[2])],
            [r4(bmax[0]), r4(bmax[1]), r4(bmax[2])],
        );
    }
    let mut mn = [f64::INFINITY; 3];
    let mut mx = [f64::NEG_INFINITY; 3];
    for ix in [bmin[0], bmax[0]] {
        for iy in [bmin[1], bmax[1]] {
            for iz in [bmin[2], bmax[2]] {
                let p = transform_point_mm(
                    [ix * 1000.0, iy * 1000.0, iz * 1000.0],
                    offset_mm,
                    rotation_deg,
                );
                for k in 0..3 {
                    let vm = p[k] * 0.001;
                    mn[k] = mn[k].min(vm);
                    mx[k] = mx[k].max(vm);
                }
            }
        }
    }
    (
        [r4(mn[0]), r4(mn[1]), r4(mn[2])],
        [r4(mx[0]), r4(mx[1]), r4(mx[2])],
    )
}

#[allow(clippy::too_many_arguments)]
fn compile_scene_element(
    idx: usize,
    el: &Value,
    scale: f64,
    level_z: &HashMap<String, f64>,
    level_min_z_m: f64,
    hosted_openings: &HashMap<String, Vec<Vec<[f64; 2]>>>,
    v03_ctx: &IrV03Context,
    prebuilt: Option<&PrebuiltMeshMap>,
    diff_status: &str,
    opts: &SceneOptions,
) -> (Value, bool) {
    let include_meshes = opts.include_meshes;
    let defs = geometry_defaults();
    let kind = el
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("other")
        .to_lowercase();
    let sync_key = el
        .get("sync_key")
        .and_then(Value::as_str)
        .map(String::from)
        .unwrap_or_else(|| format!("el_{}", idx));
    let lvl_name = el.get("level").and_then(Value::as_str).unwrap_or("");
    let lvl_z_mm = level_z.get(&lvl_name.to_lowercase()).copied().unwrap_or(0.0);
    let type_name = el.get("type_name").and_then(Value::as_str).unwrap_or("");

    let (mut color_rgb, mut opacity, discipline) = infer_color_and_opacity(el, &kind);
    let mut material_name = el
        .get("material")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let mut layers_meta = Vec::new();
    if matches!(kind.as_str(), "wall" | "floor" | "roof" | "ceiling") {
        layers_meta = v03_ctx.lookup_system_type_layers(&kind, type_name);
        if material_name.is_empty() {
            if let Some((_, Some(ext_mat))) = v03_ctx.lookup_system_type(&kind, type_name) {
                material_name = ext_mat.to_string();
            }
        }
    }
    if !material_name.is_empty() {
        if let Some((mrgb, mop)) = v03_ctx.lookup_material(&material_name) {
            if el.get("color_rgb").is_none() {
                color_rgb = mrgb;
            }
            if el.get("opacity").is_none() {
                opacity = mop;
            }
        }
    }

    let mut parts: Vec<(RawMesh, u32, [f32; 4])> = Vec::new();
    let mut prebuilt_bbox_m: Option<([f64; 3], [f64; 3])> = None;
    let mut lines_m: Vec<Value> = Vec::new();
    let mut dimensions = Map::new();
    let mut symbols_2d_world: Vec<Value> = Vec::new();
    let mut nested_children: Vec<Value> = Vec::new();
    let mut norm_conns = build_element_connectors(el, scale);
    let mut family_tier: Option<String> = None;
    let mut family_category = el
        .get("category")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let mut hosting = String::new();
    let mut resolve_meta = Map::new();
    let mut merged_type_params = Map::new();

    match kind.as_str() {
        "level" => {
            if let Some(elev) = el.get("elevation").and_then(Value::as_f64) {
                dimensions.insert(
                    "elevation_m".into(),
                    json!(r4((elev * scale + opts.offset_mm[2]) * 0.001)),
                );
            }
        }
        "grid" => {
            if let Some((p0, p1)) = el.get("curve").and_then(|c| parse_curve_endpoints(c, scale)) {
                lines_m.push(json!([
                    [r4(p0[0] * 0.001), r4(p0[1] * 0.001), r4(level_min_z_m)],
                    [r4(p1[0] * 0.001), r4(p1[1] * 0.001), r4(level_min_z_m)],
                ]));
            }
        }
        "room" | "area" => {
            let default_h_mm = if kind == "room" { 2800.0 } else { 150.0 };
            // Viewport visualization bounds for non-solid spatial volumes (keeps rooms/areas pickable).
            let h_mm = positive_f64(el.get("height"))
                .map(|h| (h * scale).clamp(50.0, 20000.0))
                .unwrap_or(default_h_mm);
            let rgba = [
                color_rgb[0] as f32 / 255.0,
                color_rgb[1] as f32 / 255.0,
                color_rgb[2] as f32 / 255.0,
                opacity.min(0.24),
            ];
            if let Some(bnd) = el.get("boundary").and_then(Value::as_array) {
                let (outer, bnd_z_mm) = extract_curve_loop_xy(bnd, scale);
                let z0_mm = bnd_z_mm.unwrap_or(lvl_z_mm);
                let mut holes: Vec<Vec<[f64; 2]>> = Vec::new();
                if let Some(ops) = el.get("openings").and_then(Value::as_array) {
                    for op in ops {
                        let segs = op
                            .as_array()
                            .or_else(|| op.get("boundary").and_then(Value::as_array));
                        if let Some(s) = segs {
                            let (h, _) = extract_curve_loop_xy(s, scale);
                            if h.len() >= 3 {
                                holes.push(h);
                            }
                        }
                    }
                }
                if outer.len() >= 3 {
                    if let Some(m) =
                        extruded_polygon_prism_with_holes(&outer, &holes, z0_mm, z0_mm + h_mm)
                    {
                        parts.push((m, ROLE_SOLID, rgba));
                    }
                }
            } else if let Some(loc) = el.get("location").and_then(|p| parse_pt3(p, scale)) {
                parts.push((
                    axis_box(
                        [loc[0] - 400.0, loc[1] - 400.0, loc[2]],
                        [loc[0] + 400.0, loc[1] + 400.0, loc[2] + 800.0],
                    ),
                    ROLE_SOLID,
                    rgba,
                ));
            }
            if let Some(a) = el.get("area_m2").and_then(Value::as_f64) {
                dimensions.insert("area_m2".into(), json!(a));
            }
            if let Some(v) = el.get("volume_m3").and_then(Value::as_f64) {
                dimensions.insert("volume_m3".into(), json!(v));
            }
        }
        "opening" => {
            let is_wall_opening = el
                .get("host_sync_key")
                .and_then(Value::as_str)
                .is_some_and(|h| v03_ctx.host_walls.contains_key(&h.trim().to_lowercase()));
            if !is_wall_opening {
                let rgba = [248.0 / 255.0, 113.0 / 255.0, 113.0 / 255.0, 0.25];
                if let Some(bnd) = el.get("boundary").and_then(Value::as_array) {
                    let (outer, _) = extract_curve_loop_xy(bnd, scale);
                    if outer.len() >= 3 {
                        if let Some(m) = extruded_polygon_prism_with_holes(
                            &outer,
                            &[],
                            lvl_z_mm - 125.0,
                            lvl_z_mm + 125.0,
                        ) {
                            parts.push((m, ROLE_SOLID, rgba));
                        }
                    }
                }
            }
        }
        "family_instance" | "door" | "window" => {
            let solid_rgba = [
                color_rgb[0] as f32 / 255.0,
                color_rgb[1] as f32 / 255.0,
                color_rgb[2] as f32 / 255.0,
                opacity,
            ];
            if let Some(mut det) =
                compile_family_instance_v03_details(el, v03_ctx, scale, lvl_z_mm, solid_rgba)
            {
                if !det.parts.is_empty() {
                    for (m, _, _) in &mut det.parts {
                        orient_closed_shells_outward(m);
                    }
                    if diff_status != "removed" {
                        let first_c = det.parts[0].2;
                        color_rgb = [
                            (first_c[0].clamp(0.0, 1.0) * 255.0).round() as u8,
                            (first_c[1].clamp(0.0, 1.0) * 255.0).round() as u8,
                            (first_c[2].clamp(0.0, 1.0) * 255.0).round() as u8,
                        ];
                        opacity = first_c[3];
                    }
                    parts = det.parts;
                }
                symbols_2d_world = det.symbols_2d_world;
                nested_children = det.nested_children;
                norm_conns.extend(det.connectors);
                dimensions.extend(det.dimensions);
                family_tier = Some(det.family_tier);
                if !det.family_category.is_empty() {
                    family_category = det.family_category;
                }
                hosting = det.hosting;
                resolve_meta = det.resolve_meta;
                merged_type_params.extend(det.type_parameters);
            }
            if parts.is_empty() {
                if let Some(built) =
                    build_element_meshes(idx, el, scale, level_z, hosted_openings, v03_ctx, prebuilt)
                {
                    color_rgb = built.color_rgb;
                    opacity = built.opacity;
                    parts = built.parts;
                }
            }
        }
        "direct_shape" | "component_family" if !include_meshes => {
            if let Some(pg) = prebuilt.and_then(|map| map.get(&sync_key)) {
                prebuilt_bbox_m = Some(transform_bbox_m(
                    pg.summary.bbox_min_m,
                    pg.summary.bbox_max_m,
                    opts.offset_mm,
                    opts.rotation_deg,
                ));
            } else if let Some(built) =
                build_element_meshes(idx, el, scale, level_z, hosted_openings, v03_ctx, prebuilt)
            {
                color_rgb = built.color_rgb;
                opacity = built.opacity;
                parts = built.parts;
                if !built.material.is_empty() {
                    material_name = built.material;
                }
            }
        }
        _ => {
            if let Some(built) =
                build_element_meshes(idx, el, scale, level_z, hosted_openings, v03_ctx, prebuilt)
            {
                color_rgb = built.color_rgb;
                opacity = built.opacity;
                parts = built.parts;
                if !built.material.is_empty() {
                    material_name = built.material;
                }
            }
            // Populate concise dimensions for inspector HUD
            match kind.as_str() {
                "wall" => {
                    let t = resolve_wall_thickness_with_source(
                        el,
                        scale,
                        Some(&v03_ctx.system_types_mm),
                        None,
                    )
                    .mm;
                    dimensions.insert("thickness_mm".into(), json!((t * 10.0).round() / 10.0));
                    let prof_info = v03_ctx
                        .host_walls
                        .get(&sync_key.trim().to_lowercase())
                        .and_then(|hw| hw.profile.as_ref());
                    if let Some(prof) = prof_info {
                        dimensions.insert(
                            "height_mm".into(),
                            json!((prof.height_mm * 10.0).round() / 10.0),
                        );
                        dimensions.insert(
                            "length_mm".into(),
                            json!((prof.len_mm * 10.0).round() / 10.0),
                        );
                    } else {
                        if let Some(h) = el.get("height").and_then(Value::as_f64) {
                            dimensions.insert("height_mm".into(), json!((h * scale * 10.0).round() / 10.0));
                        }
                        if let Some(len) = el.get("curve").and_then(|c| wall_curve_length_mm(c, scale)) {
                            dimensions.insert("length_mm".into(), json!((len * 10.0).round() / 10.0));
                        }
                    }
                }
                "floor" | "roof" | "ceiling" | "toposolid" => {
                    let t = resolve_slab_thickness_with_source(
                        el,
                        &kind,
                        scale,
                        Some(&v03_ctx.system_types_mm),
                        None,
                    )
                    .mm;
                    dimensions.insert("thickness_mm".into(), json!((t * 10.0).round() / 10.0));
                    if kind == "roof" {
                        let off = el.get("offset").and_then(Value::as_f64).unwrap_or(0.0) * scale;
                        let first_z = el
                            .get("boundary")
                            .and_then(Value::as_array)
                            .and_then(|bnd| extract_curve_loop_xy(bnd, scale).1);
                        let z_eave = if !lvl_name.is_empty()
                            && level_z.contains_key(&lvl_name.to_lowercase())
                        {
                            lvl_z_mm + off
                        } else {
                            first_z.unwrap_or(0.0) + off
                        };
                        if let Some(summary) = crate::roof::summarize_roof_geom(el, scale, z_eave, t)
                        {
                            if let Some(sdeg) = summary.primary_slope_deg {
                                dimensions.insert(
                                    "slope_deg".into(),
                                    json!((sdeg * 100.0).round() / 100.0),
                                );
                                dimensions.insert(
                                    "ridge_z_mm".into(),
                                    json!((summary.max_top_z_mm * 10.0).round() / 10.0),
                                );
                            }
                        }
                    }
                }
                "property_line" => {
                    let h = crate::property_line::property_line_height_mm(el, scale);
                    dimensions.insert("height_mm".into(), json!((h * 10.0).round() / 10.0));
                }
                "room_separator" => {
                    let (segs_mm, len_opt) =
                        crate::room_separator::room_separator_centerline_segments_mm(
                            el, scale, level_z,
                        );
                    for (a, b) in segs_mm {
                        lines_m.push(json!([
                            [r4(a[0] * 0.001), r4(a[1] * 0.001), r4(a[2] * 0.001)],
                            [r4(b[0] * 0.001), r4(b[1] * 0.001), r4(b[2] * 0.001)],
                        ]));
                    }
                    if let Some(len) = len_opt {
                        dimensions.insert("length_mm".into(), json!((len * 10.0).round() / 10.0));
                    }
                    let h = crate::room_separator::room_separator_height_mm(el, scale);
                    dimensions.insert("height_mm".into(), json!((h * 10.0).round() / 10.0));
                }
                "column" => {
                    let (w, d) = resolve_column_dims_mm(el, scale, None);
                    dimensions.insert("width_mm".into(), json!((w * 10.0).round() / 10.0));
                    dimensions.insert("depth_mm".into(), json!((d * 10.0).round() / 10.0));
                }
                "beam" => {
                    let (w, h) = resolve_beam_dims_mm(el, scale, None);
                    dimensions.insert("width_mm".into(), json!((w * 10.0).round() / 10.0));
                    dimensions.insert("height_mm".into(), json!((h * 10.0).round() / 10.0));
                }
                "stair" => {
                    let w = positive_f64(el.get("width"))
                        .map(|v| v * scale)
                        .unwrap_or(defs.stair_width_mm);
                    dimensions.insert("width_mm".into(), json!((w * 10.0).round() / 10.0));
                    let base_z = lvl_z_mm
                        + el.get("base_offset")
                            .and_then(Value::as_f64)
                            .unwrap_or(0.0)
                            * scale;
                    let h = crate::primitives::resolve_constrained_height_mm(
                        el,
                        base_z,
                        level_z,
                        scale,
                        defs.wall_default_height_mm,
                    )
                    .abs();
                    dimensions.insert("height_mm".into(), json!((h * 10.0).round() / 10.0));
                    let risers = el
                        .get("riser_count")
                        .and_then(Value::as_u64)
                        .unwrap_or_else(|| {
                            (h / defs.stair_riser_height_mm).round().max(1.0) as u64
                        });
                    dimensions.insert("riser_count".into(), json!(risers));
                    let td = positive_f64(el.get("tread_depth"))
                        .map(|v| v * scale)
                        .unwrap_or(defs.stair_tread_depth_mm);
                    dimensions.insert("tread_depth_mm".into(), json!((td * 10.0).round() / 10.0));
                }
                "ramp" => {
                    let w = positive_f64(el.get("width"))
                        .map(|v| v * scale)
                        .unwrap_or(defs.ramp_width_mm);
                    let t = positive_f64(el.get("thickness"))
                        .map(|v| v * scale)
                        .unwrap_or(defs.ramp_thickness_mm);
                    dimensions.insert("width_mm".into(), json!((w * 10.0).round() / 10.0));
                    dimensions.insert("thickness_mm".into(), json!((t * 10.0).round() / 10.0));
                    if let Some(h) = positive_f64(el.get("height")) {
                        dimensions.insert("height_mm".into(), json!((h * scale * 10.0).round() / 10.0));
                    }
                    if let Some(s) = positive_f64(el.get("slope")) {
                        dimensions.insert("slope".into(), json!((s * 10000.0).round() / 10000.0));
                    }
                }
                "railing" => {
                    let h = positive_f64(el.get("height"))
                        .map(|v| v * scale)
                        .or_else(|| positive_f64(el.get("height_mm")))
                        .unwrap_or(defs.railing_height_mm);
                    let t = positive_f64(el.get("thickness_mm"))
                        .unwrap_or(defs.railing_thickness_mm);
                    dimensions.insert("height_mm".into(), json!((h * 10.0).round() / 10.0));
                    dimensions.insert("thickness_mm".into(), json!((t * 10.0).round() / 10.0));
                    let mut total_len = 0.0;
                    if let Some(segs) = el.get("path").and_then(Value::as_array) {
                        for seg in segs {
                            if let Some(l) = wall_curve_length_mm(seg, scale) {
                                total_len += l;
                            }
                        }
                    } else if let Some(flights) = el
                        .get("host_sync_key")
                        .and_then(Value::as_str)
                        .and_then(|hk| v03_ctx.host_flights.get(&hk.trim().to_lowercase()))
                    {
                        let mult = if el
                            .get("side")
                            .and_then(Value::as_str)
                            .is_some_and(|s| s.eq_ignore_ascii_case("left") || s.eq_ignore_ascii_case("right"))
                        {
                            1.0
                        } else {
                            2.0
                        };
                        for fl in flights {
                            total_len += (fl.p1[0] - fl.p0[0]).hypot(fl.p1[1] - fl.p0[1]) * mult;
                        }
                    }
                    if total_len > 1.0 {
                        dimensions.insert("length_mm".into(), json!((total_len * 10.0).round() / 10.0));
                    }
                }
                "pipe" => {
                    let d = positive_f64(el.get("diameter_mm")).unwrap_or(defs.pipe_diameter_mm);
                    dimensions.insert("diameter_mm".into(), json!((d * 10.0).round() / 10.0));
                }
                "duct" => {
                    if let Some(d) = positive_f64(el.get("diameter_mm")) {
                        dimensions.insert("diameter_mm".into(), json!((d * 10.0).round() / 10.0));
                    } else {
                        let w = positive_f64(el.get("width_mm")).unwrap_or(defs.duct_width_mm);
                        let h = positive_f64(el.get("height_mm")).unwrap_or(defs.duct_height_mm);
                        dimensions.insert("width_mm".into(), json!((w * 10.0).round() / 10.0));
                        dimensions.insert("height_mm".into(), json!((h * 10.0).round() / 10.0));
                    }
                }
                "cable_tray" => {
                    let w = positive_f64(el.get("width_mm")).unwrap_or(defs.cable_tray_width_mm);
                    let h = positive_f64(el.get("height_mm")).unwrap_or(defs.cable_tray_height_mm);
                    dimensions.insert("width_mm".into(), json!((w * 10.0).round() / 10.0));
                    dimensions.insert("height_mm".into(), json!((h * 10.0).round() / 10.0));
                }
                "conduit" => {
                    let d = positive_f64(el.get("diameter_mm")).unwrap_or(defs.conduit_diameter_mm);
                    dimensions.insert("diameter_mm".into(), json!((d * 10.0).round() / 10.0));
                }
                _ => {}
            }
        }
    }

    if let Some(tp) = el.get("type_parameters").and_then(Value::as_object) {
        for (k, v) in tp {
            merged_type_params.insert(k.clone(), v.clone());
        }
    }

    if has_rigid_transform(opts.offset_mm, opts.rotation_deg) {
        for (raw, _, _) in &mut parts {
            transform_raw_mesh_mm(raw, opts.offset_mm, opts.rotation_deg);
        }
        for seg in &mut lines_m {
            if let Some(arr) = seg.as_array_mut() {
                for pt in arr {
                    transform_pt_m_val(pt, opts.offset_mm, opts.rotation_deg);
                }
            }
        }
        for sym in &mut symbols_2d_world {
            if let Some(pts) = sym.get_mut("points").and_then(Value::as_array_mut) {
                for pt in pts {
                    transform_pt_m_val(pt, opts.offset_mm, opts.rotation_deg);
                }
            }
            if let Some(ctr) = sym.get_mut("center_m") {
                transform_pt_m_val(ctr, opts.offset_mm, opts.rotation_deg);
            }
        }
        let (sr, cr) = opts.rotation_deg.to_radians().sin_cos();
        let has_rot = opts.rotation_deg.abs() > 1e-9;
        for conn in &mut norm_conns {
            if let Some(obj) = conn.as_object_mut() {
                if let Some(p) = obj.get_mut("point_m") {
                    transform_pt_m_val(p, opts.offset_mm, opts.rotation_deg);
                }
                if let Some(t) = obj.get_mut("tip_m") {
                    transform_pt_m_val(t, opts.offset_mm, opts.rotation_deg);
                }
                if has_rot {
                    if let Some(d) = obj.get_mut("direction").and_then(Value::as_array_mut) {
                        if d.len() >= 3 {
                            if let (Some(dx), Some(dy)) = (d[0].as_f64(), d[1].as_f64()) {
                                d[0] = json!(r4(dx * cr - dy * sr));
                                d[1] = json!(r4(dx * sr + dy * cr));
                            }
                        }
                    }
                }
            }
        }
    }

    if let Some(plane) = opts.section_plane {
        let mut clipped_parts = Vec::with_capacity(parts.len() * 2);
        for (raw, role, rgba) in parts {
            let res = crate::section::clip_and_cap_mesh(&raw, plane);
            if let Some(body) = res.body {
                clipped_parts.push((body, role, rgba));
            }
            if let Some(cap) = res.cap {
                clipped_parts.push((cap, role, crate::section::section_cap_rgba(rgba)));
            }
        }
        parts = clipped_parts;
        // Clip line segments (e.g. room_separator centerlines) against the active section plane
        let mut clipped_lines = Vec::with_capacity(lines_m.len());
        for seg in lines_m {
            let pts_mm = seg.as_array().and_then(|arr| {
                if arr.len() < 2 {
                    return None;
                }
                let p0 = arr.first()?.as_array()?;
                let p1 = arr.get(1)?.as_array()?;
                if p0.len() < 3 || p1.len() < 3 {
                    return None;
                }
                Some((
                    [
                        p0.first()?.as_f64()? * 1000.0,
                        p0.get(1)?.as_f64()? * 1000.0,
                        p0.get(2)?.as_f64()? * 1000.0,
                    ],
                    [
                        p1.first()?.as_f64()? * 1000.0,
                        p1.get(1)?.as_f64()? * 1000.0,
                        p1.get(2)?.as_f64()? * 1000.0,
                    ],
                ))
            });
            let Some((a, b)) = pts_mm else {
                continue;
            };
            let da = plane.signed_distance_mm(a);
            let db = plane.signed_distance_mm(b);
            if da <= 1.0 && db <= 1.0 {
                clipped_lines.push(seg);
            } else if da > 1.0 && db > 1.0 {
                continue;
            } else if (da - db).abs() > 1e-9 {
                let t = (da / (da - db)).clamp(0.0, 1.0);
                let mid = [
                    a[0] + (b[0] - a[0]) * t,
                    a[1] + (b[1] - a[1]) * t,
                    a[2] + (b[2] - a[2]) * t,
                ];
                let (p0, p1) = if da <= 1.0 { (a, mid) } else { (mid, b) };
                clipped_lines.push(json!([
                    [r4(p0[0] * 0.001), r4(p0[1] * 0.001), r4(p0[2] * 0.001)],
                    [r4(p1[0] * 0.001), r4(p1[1] * 0.001), r4(p1[2] * 0.001)],
                ]));
            }
        }
        lines_m = clipped_lines;
        // Hide 2D plan symbols that lie on the clipped (front) side of the plane
        symbols_2d_world.retain(|sym| {
            let Some(pts) = sym.get("points").and_then(Value::as_array) else {
                return false;
            };
            pts.iter().any(|pt| {
                pt.as_array()
                    .filter(|a| a.len() >= 3)
                    .and_then(|a| Some([a[0].as_f64()? * 1000.0, a[1].as_f64()? * 1000.0, a[2].as_f64()? * 1000.0]))
                    .is_some_and(|p| plane.signed_distance_mm(p) <= 1.0)
            })
        });
    }

    let (ann_status, ann_color, norm_anns) = extract_annotations_meta(el);

    let (bbox_dict, center, has_geom) = if let Some((bmin, bmax)) = prebuilt_bbox_m
        .or_else(|| compute_bbox_from_parts_and_lines(&parts, &lines_m))
    {
            let c = [
                r4((bmin[0] + bmax[0]) * 0.5),
                r4((bmin[1] + bmax[1]) * 0.5),
                r4((bmin[2] + bmax[2]) * 0.5),
            ];
            (json!({ "min": bmin, "max": bmax }), c, true)
        } else {
            let z_ref = if kind == "level" {
                r4((el.get("elevation").and_then(Value::as_f64).unwrap_or(0.0) * scale + opts.offset_mm[2]) * 0.001)
            } else {
                r4((lvl_z_mm + opts.offset_mm[2]) * 0.001)
            };
            let c = [r4(opts.offset_mm[0] * 0.001), r4(opts.offset_mm[1] * 0.001), z_ref];
            (json!({ "min": c, "max": c }), c, false)
        };

    let meshes: Vec<Value> = if include_meshes {
        parts
            .iter()
            .filter_map(|(raw, role, rgba)| raw_mesh_to_json(raw, *role, *rgba))
            .collect()
    } else {
        Vec::new()
    };

    let unique_id = el
        .get("revit")
        .and_then(|r| r.get("unique_id"))
        .or_else(|| el.get("unique_id"))
        .or_else(|| el.get("guid"))
        .and_then(Value::as_str)
        .unwrap_or("");

    let ifc_guid = el
        .get("ifc_guid")
        .and_then(Value::as_str)
        .or_else(|| {
            el.get("extensions")
                .and_then(|x| x.get("ifc"))
                .and_then(|i| i.get("global_id"))
                .and_then(Value::as_str)
        })
        .unwrap_or("");
    let ifc_class = el
        .get("extensions")
        .and_then(|x| x.get("ifc"))
        .and_then(|i| {
            i.get("class")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .or_else(|| {
                    i.get("type_class")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                })
        })
        .or_else(|| {
            el.get("ifc_class")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
        })
        .unwrap_or("");
    let raw_host_sync_key = el
        .get("host_sync_key")
        .and_then(Value::as_str)
        .unwrap_or("");
    let host_sync_key = if raw_host_sync_key.is_empty() {
        String::new()
    } else {
        prefix_sync_key(opts.key_prefix.as_deref(), raw_host_sync_key)
    };
    let final_sync_key = prefix_sync_key(opts.key_prefix.as_deref(), &sync_key);
    let mut quantities = el
        .get("quantities")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    for key in ["area_m2", "volume_m3", "length_m"] {
        if !quantities.contains_key(key) {
            if let Some(val) = el.get(key).and_then(Value::as_f64) {
                quantities.insert(key.into(), json!(val));
            }
        }
    }

    let mut out_val = json!({
        "sync_key": final_sync_key,
        "unique_id": unique_id,
        "ifc_guid": ifc_guid,
        "ifc_class": ifc_class,
        "kind": kind,
        "discipline": discipline,
        "name": el.get("name").and_then(Value::as_str).unwrap_or(""),
        "level": lvl_name,
        "top_level": el.get("top_level").and_then(Value::as_str).unwrap_or(""),
        "family_name": el.get("family_name").and_then(Value::as_str).unwrap_or(""),
        "type_name": type_name,
        "system_type": el.get("system_type").and_then(Value::as_str).unwrap_or(""),
        "material": material_name,
        "category": family_category,
        "hosting": hosting,
        "host_sync_key": host_sync_key,
        "family_tier": family_tier,
        "resolve_meta": Value::Object(resolve_meta),
        "layers": layers_meta,
        "nested_children": nested_children,
        "symbols_2d_world": symbols_2d_world,
        "color_rgb": color_rgb,
        "opacity": r4(opacity as f64),
        "diff_status": diff_status,
        "annotation_status": ann_status,
        "annotation_color_rgb": ann_color,
        "center_m": center,
        "bbox_m": bbox_dict,
        "dimensions": Value::Object(dimensions),
        "quantities": Value::Object(quantities),
        "extensions": el.get("extensions").cloned().unwrap_or_else(|| json!({})),
        "connectors": norm_conns,
        "parameters": el.get("parameters").cloned().unwrap_or_else(|| json!({})),
        "type_parameters": Value::Object(merged_type_params),
        "annotations": norm_anns,
        "meshes": meshes,
        "lines": lines_m,
    });
    if let Some(obj) = out_val.as_object_mut() {
        if opts.key_prefix.as_deref().is_some_and(|p| !p.is_empty()) {
            obj.insert("raw_sync_key".into(), Value::String(sync_key));
        }
        if let Some(ref sid) = opts.source_id {
            obj.insert("source_id".into(), Value::String(sid.clone()));
        }
        if let Some(ref slbl) = opts.source_label {
            obj.insert("source_label".into(), Value::String(slbl.clone()));
        }
        if let Some(ref sdisc) = opts.source_discipline {
            obj.insert("source_discipline".into(), Value::String(sdisc.clone()));
        }
    }
    (out_val, has_geom)
}

fn normalize_clashes_from_report(
    report: &Value,
    compiled_elements: &mut [Value],
) -> (Vec<Value>, Value) {
    let mut idx_by_sk: HashMap<String, usize> = HashMap::new();
    for (i, cel) in compiled_elements.iter().enumerate() {
        if let Some(sk) = cel.get("sync_key").and_then(Value::as_str) {
            if !sk.is_empty() {
                idx_by_sk.insert(sk.to_string(), i);
            }
        }
    }

    let mut raw_findings: Vec<&Value> = Vec::new();
    if let Some(arr) = report.get("clashes").and_then(Value::as_array) {
        raw_findings.extend(arr.iter());
    }
    if let Some(arr) = report.get("errors").and_then(Value::as_array) {
        raw_findings.extend(arr.iter());
    }
    if let Some(arr) = report.get("warnings").and_then(Value::as_array) {
        raw_findings.extend(arr.iter());
    }

    let mut clashes = Vec::new();
    let mut errors = 0usize;
    let mut warnings = 0usize;

    for (idx, f) in raw_findings.iter().enumerate() {
        let sk_a = f
            .get("element_a")
            .and_then(|e| e.get("sync_key").or_else(|| e.get("id")))
            .and_then(Value::as_str)
            .unwrap_or("");
        let sk_b = f
            .get("element_b")
            .and_then(|e| e.get("sync_key").or_else(|| e.get("id")))
            .and_then(Value::as_str)
            .unwrap_or("");
        let ctype = f
            .get("clash_type")
            .and_then(Value::as_str)
            .unwrap_or("hard")
            .to_lowercase();
        let raw_sev = f.get("severity").and_then(Value::as_str).unwrap_or("major");
        let pen_mm = f
            .get("penetration_mm")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let sev = if raw_sev.eq_ignore_ascii_case("critical")
            || raw_sev.eq_ignore_ascii_case("error")
            || raw_sev.eq_ignore_ascii_case("fail")
            || (matches!(ctype.as_str(), "hard" | "containment")
                && pen_mm >= geometry_defaults().hard_clash_error_penetration_mm)
        {
            errors += 1;
            "fail"
        } else {
            warnings += 1;
            "warn"
        };
        let loc_mm = f
            .get("location_mm")
            .and_then(Value::as_array)
            .filter(|a| a.len() >= 3)
            .map(|a| {
                [
                    a[0].as_f64().unwrap_or(0.0),
                    a[1].as_f64().unwrap_or(0.0),
                    a[2].as_f64().unwrap_or(0.0),
                ]
            })
            .unwrap_or([0.0, 0.0, 0.0]);
        let pt_m = [
            r4(loc_mm[0] * 0.001),
            r4(loc_mm[1] * 0.001),
            r4(loc_mm[2] * 0.001),
        ];
        let cid = f
            .get("id")
            .and_then(Value::as_str)
            .map(String::from)
            .unwrap_or_else(|| format!("C-{:04}", idx + 1));
        let msg = f
            .get("message")
            .and_then(Value::as_str)
            .map(String::from)
            .unwrap_or_else(|| format!("{} clash: {} vs {}", ctype, sk_a, sk_b));

        let col = if sev == "fail" {
            CLASH_FAIL_RGB
        } else {
            CLASH_WARN_RGB
        };
        let new_rank = severity_rank(sev);

        for (sk_self, sk_other) in [(sk_a, sk_b), (sk_b, sk_a)] {
            if sk_self.is_empty() {
                continue;
            }
            if let Some(&ei) = idx_by_sk.get(sk_self) {
                if let Some(obj) = compiled_elements[ei].as_object_mut() {
                    if let Some(anns) = obj.get_mut("annotations").and_then(Value::as_array_mut) {
                        anns.push(json!({
                            "filter": "bimmux-clash",
                            "domain": "clash",
                            "status": sev,
                            "message": msg,
                            "color_rgb": col,
                            "metrics": {
                                "clash_id": cid,
                                "clash_kind": ctype,
                                "penetration_mm": pen_mm,
                                "other_sync_key": sk_other,
                                "point_m": pt_m,
                            }
                        }));
                    }
                    let cur_rank = severity_rank(
                        obj.get("annotation_status")
                            .and_then(Value::as_str)
                            .unwrap_or("none"),
                    );
                    if new_rank >= cur_rank {
                        obj.insert("annotation_status".into(), Value::String(sev.to_string()));
                        obj.insert("annotation_color_rgb".into(), json!(col));
                    }
                }
            }
        }

        clashes.push(json!({
            "id": cid,
            "clash_type": ctype,
            "severity": sev,
            "sync_key_a": sk_a,
            "sync_key_b": sk_b,
            "element_a_name": f.get("element_a").and_then(|e| e.get("name")).and_then(Value::as_str).unwrap_or(sk_a),
            "element_b_name": f.get("element_b").and_then(|e| e.get("name")).and_then(Value::as_str).unwrap_or(sk_b),
            "penetration_mm": (pen_mm * 10.0).round() / 10.0,
            "clearance_mm": f.get("clearance_mm").cloned().unwrap_or(Value::Null),
            "point_m": pt_m,
            "rule": f.get("rule").and_then(Value::as_str).unwrap_or("default"),
            "cluster_id": f.get("cluster_id").and_then(Value::as_str).unwrap_or(""),
            "message": msg,
        }));
    }

    let summary = report.get("summary");
    let status = json!({
        "checked": true,
        "total": clashes.len(),
        "errors": errors,
        "warnings": warnings,
        "excluded_joints": summary.and_then(|s| s.get("excluded_joints")).or_else(|| report.get("excluded_joints")).and_then(Value::as_u64).unwrap_or(0),
        "elapsed_ms": summary.and_then(|s| s.get("elapsed_ms")).or_else(|| report.get("elapsed_ms")).and_then(Value::as_f64).unwrap_or(0.0),
        "engine": summary.and_then(|s| s.get("engine")).and_then(Value::as_str).unwrap_or("bimmux-clash"),
    });
    (clashes, status)
}

fn bbox_midpoint_or_intersection(el_a: Option<&Value>, el_b: Option<&Value>) -> ([f64; 3], Value) {
    let parse_bb = |el: Option<&Value>| -> Option<([f64; 3], [f64; 3])> {
        let bb = el?.get("bbox_m")?;
        let mn = bb.get("min")?.as_array()?;
        let mx = bb.get("max")?.as_array()?;
        if mn.len() < 3 || mx.len() < 3 {
            return None;
        }
        Some((
            [mn[0].as_f64()?, mn[1].as_f64()?, mn[2].as_f64()?],
            [mx[0].as_f64()?, mx[1].as_f64()?, mx[2].as_f64()?],
        ))
    };
    if let (Some((a0, a1)), Some((b0, b1))) = (parse_bb(el_a), parse_bb(el_b)) {
        let lo = [a0[0].max(b0[0]), a0[1].max(b0[1]), a0[2].max(b0[2])];
        let hi = [a1[0].min(b1[0]), a1[1].min(b1[1]), a1[2].min(b1[2])];
        if lo[0] <= hi[0] && lo[1] <= hi[1] && lo[2] <= hi[2] {
            let pt = [
                r4((lo[0] + hi[0]) * 0.5),
                r4((lo[1] + hi[1]) * 0.5),
                r4((lo[2] + hi[2]) * 0.5),
            ];
            return (
                pt,
                json!({ "min": [r4(lo[0]), r4(lo[1]), r4(lo[2])], "max": [r4(hi[0]), r4(hi[1]), r4(hi[2])] }),
            );
        }
        let ca = [(a0[0] + a1[0]) * 0.5, (a0[1] + a1[1]) * 0.5, (a0[2] + a1[2]) * 0.5];
        let cb = [(b0[0] + b1[0]) * 0.5, (b0[1] + b1[1]) * 0.5, (b0[2] + b1[2]) * 0.5];
        let pt = [r4((ca[0] + cb[0]) * 0.5), r4((ca[1] + cb[1]) * 0.5), r4((ca[2] + cb[2]) * 0.5)];
        return (pt, json!({ "min": pt, "max": pt }));
    }
    if let Some((a0, a1)) = parse_bb(el_a).or_else(|| parse_bb(el_b)) {
        let pt = [r4((a0[0] + a1[0]) * 0.5), r4((a0[1] + a1[1]) * 0.5), r4((a0[2] + a1[2]) * 0.5)];
        return (pt, json!({ "min": pt, "max": pt }));
    }
    ([0.0, 0.0, 0.0], json!({ "min": [0.0, 0.0, 0.0], "max": [0.0, 0.0, 0.0] }))
}

fn extract_clashes_from_ir(ir_doc: &Value, compiled_elements: &[Value]) -> (Vec<Value>, Value) {
    let mut checked = false;
    let mut excluded_joints = 0u64;
    let mut elapsed_ms = 0.0f64;
    let mut engine = String::new();

    if let Some(diags) = ir_doc.get("diagnostics").and_then(Value::as_array) {
        for diag in diags {
            let flt = diag.get("filter").and_then(Value::as_str).unwrap_or("").trim().to_lowercase();
            let code = diag.get("code").and_then(Value::as_str).unwrap_or("").trim().to_uppercase();
            if flt == "bimmux-clash" || code == "CLASH_SUMMARY" {
                checked = true;
                if let Some(metrics) = diag.get("metrics").and_then(Value::as_object) {
                    if let Some(ej) = metrics.get("excluded_joints").and_then(Value::as_u64) {
                        excluded_joints = ej;
                    }
                    if let Some(em) = metrics.get("elapsed_ms").and_then(Value::as_f64) {
                        elapsed_ms = (em * 100.0).round() / 100.0;
                    }
                    if let Some(eng) = metrics.get("engine").and_then(Value::as_str) {
                        if !eng.is_empty() {
                            engine = eng.to_string();
                        }
                    }
                }
                if engine.is_empty() {
                    engine = "ir-annotations".to_string();
                }
            }
        }
    }

    let mut by_sk: HashMap<String, &Value> = HashMap::new();
    for cel in compiled_elements {
        if let Some(sk) = cel.get("sync_key").and_then(Value::as_str) {
            if !sk.is_empty() {
                by_sk.insert(sk.to_string(), cel);
            }
        }
    }

    let mut pairs: BTreeMap<(String, String, String), Value> = BTreeMap::new();
    for cel in compiled_elements {
        let sk = cel.get("sync_key").and_then(Value::as_str).unwrap_or("");
        let Some(anns) = cel.get("annotations").and_then(Value::as_array) else {
            continue;
        };
        for ann in anns {
            let dom = ann.get("domain").and_then(Value::as_str).unwrap_or("").to_lowercase();
            let flt = ann.get("filter").and_then(Value::as_str).unwrap_or("").to_lowercase();
            if dom != "clash" && flt != "bimmux-clash" {
                continue;
            }
            checked = true;
            if engine.is_empty() {
                engine = "ir-annotations".to_string();
            }
            let st = ann.get("status").and_then(Value::as_str).unwrap_or("info").to_lowercase();
            if st != "fail" && st != "warn" {
                continue;
            }
            let metrics = ann.get("metrics").and_then(Value::as_object);
            let other_sk = metrics
                .and_then(|m| m.get("other_sync_key"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let ctype = metrics
                .and_then(|m| m.get("clash_kind").or_else(|| m.get("clash_type")))
                .and_then(Value::as_str)
                .unwrap_or("hard")
                .trim()
                .to_lowercase();
            let pen_mm = metrics
                .and_then(|m| m.get("penetration_mm"))
                .and_then(Value::as_f64)
                .map(|v| (v * 100.0).round() / 100.0)
                .unwrap_or(0.0);

            let (sk_a, sk_b) = if !other_sk.is_empty() && other_sk != sk {
                if sk <= other_sk {
                    (sk.to_string(), other_sk.to_string())
                } else {
                    (other_sk.to_string(), sk.to_string())
                }
            } else {
                (sk.to_string(), other_sk.to_string())
            };

            let el_a = by_sk.get(&sk_a).copied();
            let el_b = if sk_b.is_empty() { None } else { by_sk.get(&sk_b).copied() };
            let kind_a = el_a.and_then(|e| e.get("kind")).and_then(Value::as_str).unwrap_or("");
            let kind_b = el_b.and_then(|e| e.get("kind")).and_then(Value::as_str).unwrap_or("");
            let (mut pt_m, bbox_m) = bbox_midpoint_or_intersection(el_a, el_b);
            if let Some(loc) = metrics.and_then(|m| m.get("location_mm")).and_then(Value::as_array) {
                if loc.len() >= 3 {
                    if let (Some(x), Some(y), Some(z)) = (loc[0].as_f64(), loc[1].as_f64(), loc[2].as_f64()) {
                        pt_m = [r4(x * 0.001), r4(y * 0.001), r4(z * 0.001)];
                    }
                }
            } else if let Some(pm) = metrics.and_then(|m| m.get("point_m")).and_then(Value::as_array) {
                if pm.len() >= 3 {
                    if let (Some(x), Some(y), Some(z)) = (pm[0].as_f64(), pm[1].as_f64(), pm[2].as_f64()) {
                        pt_m = [r4(x), r4(y), r4(z)];
                    }
                }
            }
            let msg = ann
                .get("message")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .unwrap_or_else(|| format!("{} clash between {} and {}.", ctype, sk_a, if sk_b.is_empty() { "element" } else { &sk_b }));

            let key = (sk_a.clone(), sk_b.clone(), ctype.clone());
            let entry = json!({
                "id": "",
                "sync_key_a": sk_a,
                "sync_key_b": sk_b,
                "kind_a": kind_a,
                "kind_b": kind_b,
                "clash_type": ctype,
                "severity": st,
                "penetration_mm": pen_mm,
                "point_m": pt_m,
                "bbox_m": bbox_m,
                "message": msg,
            });
            pairs
                .entry(key)
                .and_modify(|existing| {
                    let prev_rank = severity_rank(existing.get("severity").and_then(Value::as_str).unwrap_or("info"));
                    let cur_rank = severity_rank(&st);
                    let prev_pen = existing.get("penetration_mm").and_then(Value::as_f64).unwrap_or(0.0);
                    if cur_rank > prev_rank || (cur_rank == prev_rank && pen_mm > prev_pen) {
                        *existing = entry.clone();
                    }
                })
                .or_insert(entry);
        }
    }

    let mut clashes: Vec<Value> = pairs.into_values().collect();
    clashes.sort_by(|a, b| {
        let ra = severity_rank(a.get("severity").and_then(Value::as_str).unwrap_or("info"));
        let rb = severity_rank(b.get("severity").and_then(Value::as_str).unwrap_or("info"));
        rb.cmp(&ra).then_with(|| {
            let pa = a.get("penetration_mm").and_then(Value::as_f64).unwrap_or(0.0);
            let pb = b.get("penetration_mm").and_then(Value::as_f64).unwrap_or(0.0);
            pb.total_cmp(&pa)
        })
    });
    let mut errors = 0usize;
    let mut warnings = 0usize;
    for (idx, c) in clashes.iter_mut().enumerate() {
        if let Some(obj) = c.as_object_mut() {
            obj.insert("id".into(), Value::String(format!("clash_{:03}", idx + 1)));
            match obj.get("severity").and_then(Value::as_str) {
                Some("fail") => errors += 1,
                Some("warn") => warnings += 1,
                _ => {}
            }
        }
    }
    let status = json!({
        "checked": checked,
        "total": clashes.len(),
        "errors": errors,
        "warnings": warnings,
        "excluded_joints": excluded_joints,
        "elapsed_ms": elapsed_ms,
        "engine": engine,
    });
    (clashes, status)
}

/// Compile a Scene/BIM IR v0.1..v0.3 document into a meter-normalized `ViewerScenePayload` JSON.
pub fn ir_to_viewer_scene(
    ir_doc: &Value,
    compare_doc: Option<&Value>,
    clash_report: Option<&Value>,
    opts: &SceneOptions,
) -> Value {
    ir_to_viewer_scene_with_prebuilt(ir_doc, compare_doc, clash_report, None, opts)
}

/// Compile a Scene/BIM IR document into a `ViewerScenePayload` JSON, using typed `prebuilt`
/// meshes and precomputed AABBs when available (O(1) per element when `include_meshes == false`).
pub fn ir_to_viewer_scene_with_prebuilt(
    ir_doc: &Value,
    compare_doc: Option<&Value>,
    clash_report: Option<&Value>,
    prebuilt: Option<&PrebuiltMeshMap>,
    opts: &SceneOptions,
) -> Value {
    let units = ir_doc
        .get("units")
        .and_then(Value::as_str)
        .unwrap_or("mm")
        .to_lowercase();
    let scale = if units == "m" { 1000.0 } else { 1.0 };

    let (mut level_z, levels_list) = build_levels(
        ir_doc,
        scale,
        opts.offset_mm[2],
        opts.key_prefix.as_deref(),
    );
    let mut prev_scale = scale;
    if let Some(prev) = compare_doc {
        let prev_u = prev
            .get("units")
            .and_then(Value::as_str)
            .unwrap_or("mm")
            .to_lowercase();
        prev_scale = if prev_u == "m" { 1000.0 } else { 1.0 };
        let (prev_lvl, _) = build_levels(
            prev,
            prev_scale,
            opts.offset_mm[2],
            opts.key_prefix.as_deref(),
        );
        for (k, v) in prev_lvl {
            level_z.entry(k).or_insert(v);
        }
    }

    let level_min_z_m = level_z
        .values()
        .copied()
        .fold(f64::INFINITY, f64::min);
    let level_min_z_m = if level_min_z_m.is_finite() {
        level_min_z_m * 0.001
    } else {
        0.0
    };

    let diff_result = compare_doc.map(|prev| compare_ir_scenes(ir_doc, prev));
    let diff_statuses = diff_result
        .as_ref()
        .and_then(|d| d.get("statuses"))
        .and_then(Value::as_object);

    let hosted_openings = collect_hosted_openings(ir_doc, scale);
    let v03_ctx = IrV03Context::from_doc(ir_doc, scale, &level_z);

    let mut compiled_elements: Vec<Value> = Vec::new();
    let mut elem_has_geom: Vec<bool> = Vec::new();
    if let Some(els) = ir_doc.get("elements").and_then(Value::as_array) {
        let pairs: Vec<(Value, bool)> = els
            .par_iter()
            .enumerate()
            .filter_map(|(idx, el)| {
                if !el.is_object() {
                    return None;
                }
                let sk = el.get("sync_key").and_then(Value::as_str).unwrap_or("");
                let st = diff_statuses
                    .and_then(|m| m.get(sk))
                    .and_then(Value::as_str)
                    .unwrap_or("unchanged");
                Some(compile_scene_element(
                    idx,
                    el,
                    scale,
                    &level_z,
                    level_min_z_m,
                    &hosted_openings,
                    &v03_ctx,
                    prebuilt,
                    st,
                    opts,
                ))
            })
            .collect();
        compiled_elements.reserve(pairs.len());
        elem_has_geom.reserve(pairs.len());
        for (cel, hg) in pairs {
            compiled_elements.push(cel);
            elem_has_geom.push(hg);
        }
    }

    if let (Some(prev), Some(ref diff)) = (compare_doc, &diff_result) {
        let prev_openings = collect_hosted_openings(prev, prev_scale);
        let prev_v03 = IrV03Context::from_doc(prev, prev_scale, &level_z);
        if let Some(rem_arr) = diff.get("removed_elements").and_then(Value::as_array) {
            for (r_idx, rem_el) in rem_arr.iter().enumerate() {
                let (cel, hg) = compile_scene_element(
                    compiled_elements.len() + r_idx,
                    rem_el,
                    prev_scale,
                    &level_z,
                    level_min_z_m,
                    &prev_openings,
                    &prev_v03,
                    None,
                    "removed",
                    opts,
                );
                compiled_elements.push(cel);
                elem_has_geom.push(hg);
            }
        }
    }

    // Overall scene bounding box
    let mut s_min = [f64::INFINITY; 3];
    let mut s_max = [f64::NEG_INFINITY; 3];
    let mut has_geom = false;
    for (idx, cel) in compiled_elements.iter().enumerate() {
        if cel.get("kind").and_then(Value::as_str) == Some("level") {
            continue;
        }
        if !elem_has_geom.get(idx).copied().unwrap_or(false) {
            continue;
        }
        if let (Some(bmin), Some(bmax)) = (
            cel.get("bbox_m").and_then(|b| b.get("min")).and_then(Value::as_array),
            cel.get("bbox_m").and_then(|b| b.get("max")).and_then(Value::as_array),
        ) {
            if bmin.len() >= 3 && bmax.len() >= 3 {
                for k in 0..3 {
                    if let (Some(lo), Some(hi)) = (bmin[k].as_f64(), bmax[k].as_f64()) {
                        s_min[k] = s_min[k].min(lo);
                        s_max[k] = s_max[k].max(hi);
                        has_geom = true;
                    }
                }
            }
        }
    }
    if !has_geom {
        s_min = [0.0, 0.0, 0.0];
        s_max = [10.0, 10.0, 3.0];
    }

    // Emit XY footprint boundary lines for each level element
    let span = (s_max[0] - s_min[0]).max(s_max[1] - s_min[1]);
    let pad = (span * 0.08).clamp(1.0, 3.0);
    let lx0 = r4(s_min[0] - pad);
    let lx1 = r4(s_max[0] + pad);
    let ly0 = r4(s_min[1] - pad);
    let ly1 = r4(s_max[1] + pad);
    for cel in &mut compiled_elements {
        if cel.get("kind").and_then(Value::as_str) == Some("level") {
            let z_m = r4(cel
                .get("dimensions")
                .and_then(|d| d.get("elevation_m"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0));
            if let Some(obj) = cel.as_object_mut() {
                obj.insert(
                    "lines".into(),
                    json!([
                        [[lx0, ly0, z_m], [lx1, ly0, z_m]],
                        [[lx1, ly0, z_m], [lx1, ly1, z_m]],
                        [[lx1, ly1, z_m], [lx0, ly1, z_m]],
                        [[lx0, ly1, z_m], [lx0, ly0, z_m]],
                    ]),
                );
                obj.insert("bbox_m".into(), json!({ "min": [lx0, ly0, z_m], "max": [lx1, ly1, z_m] }));
                obj.insert("center_m".into(), json!([r4((lx0 + lx1) * 0.5), r4((ly0 + ly1) * 0.5), z_m]));
            }
            s_min[2] = s_min[2].min(z_m);
            s_max[2] = s_max[2].max(z_m);
        }
    }

    // Optional live clash overlay or pre-annotated IR clash diagnostics
    let (mut clashes, clash_status) = if let Some(rep) = clash_report {
        normalize_clashes_from_report(rep, &mut compiled_elements)
    } else {
        extract_clashes_from_ir(ir_doc, &compiled_elements)
    };
    if let Some(plane) = opts.section_plane {
        clashes.retain(|c| {
            let Some(pt) = c.get("point_m").and_then(Value::as_array).filter(|a| a.len() >= 3) else {
                return true;
            };
            match (pt[0].as_f64(), pt[1].as_f64(), pt[2].as_f64()) {
                (Some(x), Some(y), Some(z)) => {
                    plane.signed_distance_mm([x * 1000.0, y * 1000.0, z * 1000.0]) <= 50.0
                }
                _ => true,
            }
        });
    }

    // Summary & issues extraction
    let mut issues: Vec<Value> = Vec::new();
    let mut by_kind: BTreeMap<String, usize> = BTreeMap::new();
    let mut by_discipline: BTreeMap<String, usize> = BTreeMap::new();
    let mut by_level: BTreeMap<String, usize> = BTreeMap::new();
    let mut issue_fail = 0usize;
    let mut issue_warn = 0usize;
    let mut annotations_fail = 0usize;
    let mut annotations_warn = 0usize;

    for cel in &compiled_elements {
        let k = cel.get("kind").and_then(Value::as_str).unwrap_or("other");
        let d = cel
            .get("discipline")
            .and_then(Value::as_str)
            .unwrap_or("other");
        let lv = cel
            .get("level")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("(none)");
        *by_kind.entry(k.to_string()).or_insert(0) += 1;
        *by_discipline.entry(d.to_string()).or_insert(0) += 1;
        *by_level.entry(lv.to_string()).or_insert(0) += 1;

        match cel.get("annotation_status").and_then(Value::as_str) {
            Some("fail") => annotations_fail += 1,
            Some("warn") => annotations_warn += 1,
            _ => {}
        }

        let sk = cel.get("sync_key").and_then(Value::as_str).unwrap_or("");
        let center_m = cel.get("center_m").cloned().unwrap_or_else(|| json!([0.0, 0.0, 0.0]));
        if let Some(anns) = cel.get("annotations").and_then(Value::as_array) {
            for ann in anns {
                let st = ann.get("status").and_then(Value::as_str).unwrap_or("info");
                if st == "fail" || st == "warn" {
                    let dom = ann.get("domain").and_then(Value::as_str).unwrap_or("general");
                    let col = ann.get("color_rgb").filter(|v| v.is_array()).cloned().unwrap_or_else(|| {
                        if st == "fail" {
                            json!(CLASH_FAIL_RGB)
                        } else {
                            json!(CLASH_WARN_RGB)
                        }
                    });
                    let pt_m = ann
                        .get("metrics")
                        .and_then(|m| m.get("point_m"))
                        .filter(|p| p.as_array().is_some_and(|a| a.len() >= 3))
                        .cloned()
                        .unwrap_or_else(|| center_m.clone());
                    issues.push(json!({
                        "sync_key": sk,
                        "domain": dom,
                        "filter": ann.get("filter").and_then(Value::as_str).unwrap_or(""),
                        "status": st,
                        "message": ann.get("message").and_then(Value::as_str).unwrap_or(""),
                        "color_rgb": col,
                        "point_m": pt_m,
                        "metrics": ann.get("metrics").cloned().unwrap_or_else(|| json!({})),
                    }));
                    if st == "fail" {
                        issue_fail += 1;
                    } else {
                        issue_warn += 1;
                    }
                }
            }
        }
    }

    let has_diff = compare_doc.is_some();
    let has_annotations = !issues.is_empty() || !clashes.is_empty() || annotations_fail > 0 || annotations_warn > 0;
    let clash_errors = clash_status
        .get("errors")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let resolved_mode = match opts.default_mode.as_deref().map(|s| s.to_lowercase()).as_deref() {
        Some("kind") => "kind",
        Some("annotations") => "annotations",
        Some("diff") => "diff",
        Some("level") => "level",
        _ if has_diff => "diff",
        _ if clash_errors > 0 || annotations_fail > 0 => "annotations",
        _ => "kind",
    };

    let source_id = ir_doc
        .get("source")
        .and_then(|s| s.get("id"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let title = opts.title.clone().unwrap_or_else(|| {
        if source_id.is_empty() {
            "bimmux 3D Viewer".to_string()
        } else {
            format!("bimmux — {}", source_id)
        }
    });

    let bbox_m = json!({
        "min": [r4(s_min[0]), r4(s_min[1]), r4(s_min[2])],
        "max": [r4(s_max[0]), r4(s_max[1]), r4(s_max[2])],
        "center": [
            r4((s_min[0] + s_max[0]) * 0.5),
            r4((s_min[1] + s_max[1]) * 0.5),
            r4((s_min[2] + s_max[2]) * 0.5),
        ],
        "size": [
            r4(s_max[0] - s_min[0]),
            r4(s_max[1] - s_min[1]),
            r4(s_max[2] - s_min[2]),
        ],
    });

    let diff_summary = diff_result
        .as_ref()
        .and_then(|d| d.get("summary"))
        .cloned()
        .unwrap_or_else(|| {
            json!({
                "added": 0,
                "modified_geom": 0,
                "modified_meta": 0,
                "removed": 0,
                "unchanged": compiled_elements.len(),
            })
        });

    let v03_summary = v03_ctx.build_v03_summary(ir_doc, &compiled_elements);

    let bp_pt_mm = transform_point_mm([0.0, 0.0, 0.0], opts.offset_mm, opts.rotation_deg);
    let bp_file = ir_doc
        .get("source")
        .and_then(|s| s.get("file"))
        .and_then(Value::as_str)
        .and_then(|p| std::path::Path::new(p).file_name())
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty());
    let bp_label = bp_file
        .map(String::from)
        .or_else(|| opts.source_label.clone().filter(|s| !s.is_empty()))
        .or_else(|| (!source_id.is_empty()).then(|| source_id.to_string()))
        .unwrap_or_else(|| "Model".to_string());
    let default_basepoints = json!([{
        "source_id": opts.source_id.clone().unwrap_or_else(|| "default".to_string()),
        "label": bp_label,
        "short_label": opts.source_label.clone().unwrap_or_else(|| bp_label.clone()),
        "discipline": opts.source_discipline.clone().unwrap_or_else(|| "other".to_string()),
        "position_m": [r4(bp_pt_mm[0] * 0.001), r4(bp_pt_mm[1] * 0.001), r4(bp_pt_mm[2] * 0.001)],
        "origin_source": "origin",
        "offset_mm": opts.offset_mm,
        "rotation_deg": opts.rotation_deg,
    }]);

    json!({
        "viewer_schema_version": VIEWER_SCHEMA_VERSION,
        "title": title,
        "units_source": units,
        "units_scene": "m",
        "default_mode": resolved_mode,
        "has_diff": has_diff,
        "has_annotations": has_annotations,
        "clash_status": clash_status,
        "clashes": clashes,
        "bbox_m": bbox_m,
        "basepoints": default_basepoints,
        "levels": levels_list,
        "summary": {
            "total": compiled_elements.len(),
            "by_kind": by_kind,
            "by_discipline": by_discipline,
            "by_level": by_level,
            "diff": diff_summary,
            "issues": {
                "fail": issue_fail,
                "warn": issue_warn,
                "total": issue_fail + issue_warn,
            },
            "annotations_fail": annotations_fail,
            "annotations_warn": annotations_warn,
        },
        "issues": issues,
        "elements": compiled_elements,
        "diagnostics": ir_doc.get("diagnostics").filter(|v| v.is_array()).cloned().unwrap_or_else(|| json!([])),
        "v03": v03_summary,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scene_compiler_builds_diff_and_v03_summary_without_python() {
        let base = json!({
            "schema_version": "0.3",
            "units": "mm",
            "source": { "id": "house_v1" },
            "materials": [{ "name": "Oak", "color_rgb": [180, 130, 80] }],
            "family_definitions": [{
                "key": "f/door",
                "name": "Single Door",
                "category": "OST_Doors",
                "hosting": "wall_opening",
                "parameters": [
                    { "name": "Width", "default": { "value": 900.0, "unit": "mm" } },
                    { "name": "Height", "default": { "value": 2100.0, "unit": "mm" } }
                ],
                "parametric": {
                    "forms": [{
                        "id": "leaf", "kind": "box_extrusion", "material": "Oak",
                        "x0": "-Width / 2", "x1": "Width / 2", "y0": "-22", "y1": "22", "z0": "0", "z1": "Height"
                    }]
                },
                "symbols_2d": [
                    { "type": "line", "start": ["-Width / 2", "0"], "end": ["-Width / 2", "Width"], "subcategory": "Swing" },
                    { "type": "arc", "center": ["-Width / 2", "0"], "radius": "Width", "start_deg": "0", "end_deg": "90", "subcategory": "Swing" }
                ]
            }],
            "elements": [
                { "kind": "level", "sync_key": "lvl/L1", "name": "L1", "elevation": 0.0 },
                {
                    "kind": "wall", "sync_key": "wall/W1", "level": "L1", "height": 3000.0,
                    "curve": { "type": "line", "start": [0, 0, 0], "end": [5000, 0, 0] }
                },
                {
                    "kind": "family_instance", "sync_key": "door/D1", "level": "L1",
                    "family_ref": "f/door", "host_sync_key": "wall/W1",
                    "location": [2000, 0, 0], "parameters": { "Mark": "D-01" },
                    "quantities": { "area_m2": 1.89 },
                    "extensions": { "ifc": { "class": "IfcDoor", "quantities": { "Qto_DoorBaseQuantities.Area": 1.89 } } }
                },
                {
                    "kind": "column", "sync_key": "col/C1", "level": "L1",
                    "base_point": [4000, 2000, 0], "height": 3000.0
                }
            ]
        });

        let mut curr = base.clone();
        // Modify meta only on door/D1, remove col/C1, add pipe/P1
        curr["elements"][2]["parameters"]["Mark"] = json!("D-01-REV");
        curr["elements"].as_array_mut().unwrap().remove(3);
        curr["elements"].as_array_mut().unwrap().push(json!({
            "kind": "pipe", "sync_key": "mep/P1", "level": "L1", "diameter_mm": 100,
            "curve": { "type": "line", "start": [0, 1000, 2400], "end": [4000, 1000, 2400] }
        }));

        let scene = ir_to_viewer_scene(&curr, Some(&base), None, &SceneOptions::default());
        assert_eq!(scene["viewer_schema_version"], "0.1");
        assert_eq!(scene["has_diff"], true);
        assert_eq!(scene["default_mode"], "diff");
        assert_eq!(scene["summary"]["diff"]["added"], 1);
        assert_eq!(scene["summary"]["diff"]["removed"], 1);
        assert_eq!(scene["summary"]["diff"]["modified_meta"], 1);
        assert_eq!(scene["v03"]["family_definitions_count"], 1);
        assert_eq!(scene["v03"]["symbols_2d_count"], 2);

        let door = scene["elements"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["sync_key"] == "door/D1")
            .unwrap();
        assert_eq!(door["diff_status"], "modified_meta");
        assert_eq!(door["family_tier"], "tier2_parametric");
        assert_eq!(door["host_sync_key"], "wall/W1");
        assert_eq!(door["quantities"]["area_m2"], 1.89);
        assert_eq!(
            door["extensions"]["ifc"]["quantities"]["Qto_DoorBaseQuantities.Area"],
            1.89
        );
        assert_eq!(door["symbols_2d_world"].as_array().unwrap().len(), 2);
        assert!(!door["meshes"].as_array().unwrap().is_empty());
    }

    #[test]
    fn arc113_scene_reads_extensions_ifc_class_and_type_class_fallback() {
        let ir = json!({
            "schema_version": "0.3",
            "units": "mm",
            "elements": [
                { "kind": "level", "sync_key": "lvl/L1", "name": "L1", "elevation": 0.0 },
                {
                    "kind": "family_instance",
                    "sync_key": "gm/inst_class",
                    "level": "L1",
                    "family_name": "StairFam",
                    "type_name": "Type1",
                    "location": [0, 0, 0],
                    "extensions": { "ifc": { "class": "IfcStair" } }
                },
                {
                    "kind": "family_instance",
                    "sync_key": "gm/type_class_only",
                    "level": "L1",
                    "family_name": "RailingFam",
                    "type_name": "Type1",
                    "location": [2000, 0, 0],
                    "extensions": { "ifc": { "type_class": "IfcRailing" } }
                }
            ]
        });

        let scene = ir_to_viewer_scene(&ir, None, None, &SceneOptions::default());
        let els = scene["elements"].as_array().unwrap();
        let inst = els.iter().find(|e| e["sync_key"] == "gm/inst_class").unwrap();
        assert_eq!(inst["ifc_class"], "IfcStair");
        let type_only = els.iter().find(|e| e["sync_key"] == "gm/type_class_only").unwrap();
        assert_eq!(type_only["ifc_class"], "IfcRailing");
    }

    #[test]
    fn arc252_scene_railing_emits_per_material_mesh_parts_and_not_default_blue() {
        let ir = json!({
            "schema_version": "0.3",
            "units": "mm",
            "materials": [
                { "name": "Mat_DarkMetal", "color_rgb": [42, 46, 52] },
                { "name": "Mat_GlassClear", "color_rgb": [180, 218, 236], "transparency": 70 }
            ],
            "system_types": [{
                "kind": "railing",
                "name": "Railing_Glass_Parapet",
                "height_mm": 1100.0,
                "railing": {
                    "height_mm": 1100.0,
                    "rails": [{
                        "name": "Top Rail",
                        "width_mm": 60.0,
                        "depth_mm": 40.0,
                        "height_mm": 1100.0,
                        "material": "Mat_DarkMetal"
                    }],
                    "posts": [],
                    "panel": {
                        "thickness_mm": 14.0,
                        "bottom_mm": 0.0,
                        "top_rail": "Top Rail",
                        "top_gap_mm": 5.0,
                        "material": "Mat_GlassClear"
                    }
                }
            }],
            "elements": [
                { "kind": "level", "sync_key": "lvl/L1", "name": "Level 1", "elevation": 0.0 },
                {
                    "kind": "railing",
                    "sync_key": "railing/parapet_01",
                    "level": "Level 1",
                    "type_name": "Railing_Glass_Parapet",
                    "path": [{ "type": "line", "start": [0.0, 0.0, 0.0], "end": [3000.0, 0.0, 0.0] }]
                },
                {
                    "kind": "railing",
                    "sync_key": "railing/parapet_coping",
                    "level": "Level 1",
                    "material": "Mat_DarkMetal",
                    "path": [{ "type": "line", "start": [0.0, 1500.0, 0.0], "end": [3000.0, 1500.0, 0.0] }]
                }
            ]
        });

        let scene = ir_to_viewer_scene(&ir, None, None, &SceneOptions::default());
        let els = scene["elements"].as_array().unwrap();
        let glass_rl = els.iter().find(|e| e["sync_key"] == "railing/parapet_01").unwrap();
        assert_eq!(glass_rl["color_rgb"], json!([42, 46, 52]));
        assert_eq!(glass_rl["material"], "Mat_DarkMetal");

        let meshes = glass_rl["meshes"].as_array().unwrap();
        assert_eq!(meshes.len(), 2, "expected dark metal rail part + translucent glass panel part");
        assert!(meshes.iter().any(|m| m["color_rgb"] == json!([42, 46, 52]) && m["opacity"].as_f64().unwrap() > 0.95));
        assert!(meshes.iter().any(|m| m["color_rgb"] == json!([180, 218, 236]) && m["opacity"].as_f64().unwrap() < 0.45));
        assert!(meshes.iter().all(|m| m["color_rgb"] != json!([120, 145, 168])));

        let coping_rl = els.iter().find(|e| e["sync_key"] == "railing/parapet_coping").unwrap();
        assert_eq!(coping_rl["color_rgb"], json!([42, 46, 52]));
        assert_eq!(coping_rl["meshes"][0]["color_rgb"], json!([42, 46, 52]));
    }
}
