//! BIMCraft `toposolid` <-> Scene/BIM IR v0.3 conversion (ARC-165).
//!
//! Converts BIMCraft `Toposolid` elements with their outline, holes (including shaft cuts),
//! elevation points (`shape.points`), split lines (`shape.lines`), type thickness/layers,
//! top layer material, name, and custom parameters into IR v0.3 `kind: "toposolid"`,
//! and writes IR `toposolid` elements and types back to `.bimc`.

use crate::shafts::{
    cut_slab_by_shafts, extract_ir_openings, push_shaft_cut_diagnostics,
    resolve_bimc_slab_thickness, CutSlabPart, ShaftInfo, SlabCutResult, SlabWriteAction, SlabZSpec,
    WriteBaseShaftContext,
};
use serde_json::{json, Map, Value};
use std::collections::HashMap;

fn parse_pt2(v: Option<&Value>) -> Option<[f64; 2]> {
    let arr = v?.as_array()?;
    if arr.len() >= 2 {
        let x = arr[0].as_f64()?;
        let y = arr[1].as_f64()?;
        if x.is_finite() && y.is_finite() {
            return Some([x, y]);
        }
    }
    None
}

fn parse_pt3(v: Option<&Value>, unit_scale: f64) -> Option<[f64; 3]> {
    let arr = v?.as_array()?;
    if arr.len() >= 3 {
        let x = arr[0].as_f64()? * unit_scale;
        let y = arr[1].as_f64()? * unit_scale;
        let z = arr[2].as_f64()? * unit_scale;
        if x.is_finite() && y.is_finite() && z.is_finite() {
            return Some([x, y, z]);
        }
    }
    None
}

fn point_in_ring(p: [f64; 2], ring: &[[f64; 2]]) -> bool {
    let n = ring.len();
    if n < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = n - 1;
    for i in 0..n {
        let pi = ring[i];
        let pj = ring[j];
        let hit = ((pi[1] > p[1]) != (pj[1] > p[1]))
            && (p[0] < (pj[0] - pi[0]) * (p[1] - pi[1]) / (pj[1] - pi[1]) + pi[0]);
        if hit {
            inside = !inside;
        }
        j = i;
    }
    inside
}

fn near_ring(p: [f64; 2], ring: &[[f64; 2]], tol: f64) -> bool {
    let n = ring.len();
    for i in 0..n {
        let a = ring[i];
        let b = ring[(i + 1) % n];
        let abx = b[0] - a[0];
        let aby = b[1] - a[1];
        let len_sq = abx * abx + aby * aby;
        let d = if len_sq < 1e-12 {
            (p[0] - a[0]).hypot(p[1] - a[1])
        } else {
            let t = (((p[0] - a[0]) * abx + (p[1] - a[1]) * aby) / len_sq).clamp(0.0, 1.0);
            (p[0] - (a[0] + t * abx)).hypot(p[1] - (a[1] + t * aby))
        };
        if d <= tol {
            return true;
        }
    }
    false
}

/// Resolve primary (top-layer) material name for a BIMCraft `types.toposolid` entry.
pub fn resolve_toposolid_material(
    root: &Map<String, Value>,
    el: &Value,
    type_name: &str,
    guid_to_name: &HashMap<String, String>,
) -> Option<String> {
    if let Some(m_ref) = el.get("material").and_then(Value::as_str).map(str::trim) {
        if !m_ref.is_empty() {
            return Some(
                guid_to_name
                    .get(m_ref)
                    .cloned()
                    .unwrap_or_else(|| m_ref.to_string()),
            );
        }
    }
    let topo_types = root
        .get("types")
        .and_then(|t| t.get("toposolid"))
        .and_then(Value::as_object)?;
    let t_val = topo_types.get(type_name)?;
    let layers = t_val.get("layers").and_then(Value::as_array)?;
    for layer in layers {
        if let Some(m_ref) = layer.get("material").and_then(Value::as_str).map(str::trim) {
            if !m_ref.is_empty() {
                return Some(
                    guid_to_name
                        .get(m_ref)
                        .cloned()
                        .unwrap_or_else(|| m_ref.to_string()),
                );
            }
        }
    }
    None
}

pub type PolygonToCurveLoopFn = fn(&[[f64; 2]], f64) -> Option<Vec<Value>>;
pub type AttachParamsFn = fn(&mut Map<String, Value>, &Value, &HashMap<String, String>);
pub type AttachAdoptionHintFn = fn(&mut Map<String, Value>, Option<&str>);
pub type ResolveOrAllocSlotFn = fn(
    &mut Map<String, Value>,
    &mut u64,
    &str,
    &Value,
    &HashMap<String, String>,
    &HashMap<String, String>,
    &str,
) -> (String, String, bool);
pub type StampRoundtripParamsFn = fn(&mut Map<String, Value>, &str, Option<&str>, Option<&Value>);

/// Parameters passed from `convert_bimc_project` to read a single BIMCraft `toposolid` element.
pub struct ReadToposolidCtx<'a> {
    pub root: &'a Map<String, Value>,
    pub id_str: &'a str,
    pub guid: &'a str,
    pub slug: &'a str,
    pub el: &'a Value,
    pub lvl_name: &'a str,
    pub lvl_elev: f64,
    pub origin_shift: [f64; 3],
    pub rt_sync_key: Option<String>,
    pub rt_unique_id: Option<String>,
    pub guid_to_name: &'a HashMap<String, String>,
    pub slab_type_thick_mm: &'a HashMap<(String, String), f64>,
    pub model_shafts: &'a [ShaftInfo],
    pub polygon_to_curve_loop: PolygonToCurveLoopFn,
    pub attach_params: AttachParamsFn,
    pub attach_adoption_hint: AttachAdoptionHintFn,
}

/// Convert one BIMCraft `toposolid` element into one or more Scene/BIM IR v0.3 elements.
pub fn read_toposolid(
    ctx: ReadToposolidCtx<'_>,
    elements_out: &mut Vec<Value>,
    diagnostics_out: &mut Vec<Value>,
) {
    let shift_xy = [ctx.origin_shift[0], ctx.origin_shift[1]];
    let pts: Vec<[f64; 2]> = ctx
        .el
        .get("boundary")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|p| parse_pt2(Some(p)))
                .map(|p| [p[0] - shift_xy[0], p[1] - shift_xy[1]])
                .collect()
        })
        .unwrap_or_default();
    if pts.len() < 3 {
        return;
    }

    let existing_openings: Vec<Vec<[f64; 2]>> = ctx
        .el
        .get("openings")
        .and_then(Value::as_array)
        .map(|ops| {
            ops.iter()
                .filter_map(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|p| parse_pt2(Some(p)))
                        .map(|p| [p[0] - shift_xy[0], p[1] - shift_xy[1]])
                        .collect::<Vec<[f64; 2]>>()
                })
                .filter(|r| r.len() >= 3)
                .collect()
        })
        .unwrap_or_default();

    let offset = ctx.el.get("offset").and_then(Value::as_f64).unwrap_or(0.0);
    let z_flat_internal = ctx.lvl_elev + offset;
    let z_flat_out = z_flat_internal - ctx.origin_shift[2];

    let type_ref = ctx.el.get("type").and_then(Value::as_str).unwrap_or("");
    let type_name = ctx
        .guid_to_name
        .get(type_ref)
        .cloned()
        .unwrap_or_else(|| {
            if !type_ref.is_empty() {
                type_ref.to_string()
            } else {
                "Generic - toposolid".to_string()
            }
        });
    let thickness = resolve_bimc_slab_thickness(
        ctx.slab_type_thick_mm,
        ctx.guid_to_name,
        "toposolid",
        type_ref,
    );
    let material_opt =
        resolve_toposolid_material(ctx.root, ctx.el, &type_name, ctx.guid_to_name);

    // Elevation points: BIMCraft `shape.points` stores `z` relative to flat top (`lvl_elev + offset`).
    let mut points_3d_out: Vec<[f64; 3]> = Vec::new();
    let mut min_top_internal = f64::INFINITY;
    let mut max_top_internal = f64::NEG_INFINITY;

    if let Some(shape_pts) = ctx
        .el
        .get("shape")
        .and_then(|s| s.get("points"))
        .and_then(Value::as_array)
    {
        for sp in shape_pts {
            if let (Some(at), Some(rel_z)) = (
                parse_pt2(sp.get("at")),
                sp.get("z").and_then(Value::as_f64),
            ) {
                if rel_z.is_finite() {
                    let abs_z_internal = z_flat_internal + rel_z;
                    min_top_internal = min_top_internal.min(abs_z_internal);
                    max_top_internal = max_top_internal.max(abs_z_internal);
                    points_3d_out.push([
                        at[0] - shift_xy[0],
                        at[1] - shift_xy[1],
                        abs_z_internal - ctx.origin_shift[2],
                    ]);
                }
            }
        }
    } else if let Some(raw_pts) = ctx.el.get("points").and_then(Value::as_array) {
        for p in raw_pts {
            if let Some(pt) = parse_pt3(Some(p), 1.0) {
                min_top_internal = min_top_internal.min(pt[2]);
                max_top_internal = max_top_internal.max(pt[2]);
                points_3d_out.push([
                    pt[0] - shift_xy[0],
                    pt[1] - shift_xy[1],
                    pt[2] - ctx.origin_shift[2],
                ]);
            }
        }
    }

    // Any boundary corner without a shape point lies at z_flat_internal.
    let any_unpointed_corner = pts.iter().any(|&c| {
        !points_3d_out
            .iter()
            .any(|p| (p[0] - c[0]).hypot(p[1] - c[1]) <= 1.0)
    });
    if points_3d_out.is_empty() || any_unpointed_corner {
        min_top_internal = min_top_internal.min(z_flat_internal);
        max_top_internal = max_top_internal.max(z_flat_internal);
    }

    // Optional split lines (`shape.lines`).
    let split_lines: Vec<([f64; 2], [f64; 2])> = ctx
        .el
        .get("shape")
        .and_then(|s| s.get("lines"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|l| {
                    let a = parse_pt2(l.get("a"))?;
                    let b = parse_pt2(l.get("b"))?;
                    Some((
                        [a[0] - shift_xy[0], a[1] - shift_xy[1]],
                        [b[0] - shift_xy[0], b[1] - shift_xy[1]],
                    ))
                })
                .collect()
        })
        .unwrap_or_default();

    let sk = ctx
        .rt_sync_key
        .unwrap_or_else(|| format!("bimcraft/toposolid/{}", ctx.slug));
    let elem_name = ctx
        .el
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("toposolid {}", ctx.id_str));
    let interval = ctx.el.get("interval").and_then(Value::as_f64);

    // Apply shafts crossing this toposolid (matches BIMCraft `view3d::slab_solids` for Toposolid).
    let slab_z = SlabZSpec::Flat {
        bottom_z: min_top_internal - thickness.max(0.0),
        top_z: max_top_internal,
    };
    let cut_result = cut_slab_by_shafts(&pts, &existing_openings, slab_z, ctx.model_shafts);
    let was_cut = matches!(cut_result, SlabCutResult::Cut { .. });
    let (parts_to_emit, shaft_guids): (Vec<CutSlabPart>, Vec<String>) = match cut_result {
        SlabCutResult::Unchanged => (
            vec![CutSlabPart {
                boundary: pts.clone(),
                openings: existing_openings,
            }],
            Vec::new(),
        ),
        SlabCutResult::Cut {
            parts,
            shaft_guids,
            had_touching_loops,
        } => {
            push_shaft_cut_diagnostics(
                diagnostics_out,
                "toposolid",
                ctx.id_str,
                &sk,
                parts.len(),
                had_touching_loops,
                &shaft_guids,
            );
            (parts, shaft_guids)
        }
    };

    let split_count = parts_to_emit.len();
    for (part_idx, part) in parts_to_emit.into_iter().enumerate() {
        let Some(loop_curves) = (ctx.polygon_to_curve_loop)(&part.boundary, z_flat_out) else {
            continue;
        };
        let part_sk = if part_idx == 0 {
            sk.clone()
        } else {
            format!("{}/part_{}", sk, part_idx + 1)
        };

        let mut obj = Map::new();
        obj.insert("sync_key".to_string(), json!(part_sk));
        obj.insert("kind".to_string(), json!("toposolid"));
        obj.insert("name".to_string(), json!(elem_name));
        obj.insert("level".to_string(), json!(ctx.lvl_name));
        if offset.abs() > 1e-6 {
            obj.insert("offset".to_string(), json!(offset));
        }
        obj.insert("type_name".to_string(), json!(type_name));
        if let Some(ref mat) = material_opt {
            obj.insert("material".to_string(), json!(mat));
        }
        obj.insert("boundary".to_string(), Value::Array(loop_curves));

        let mut out_ops = Vec::new();
        for op in &part.openings {
            if let Some(op_loop) = (ctx.polygon_to_curve_loop)(op, z_flat_out) {
                out_ops.push(Value::Array(op_loop));
            }
        }
        if !out_ops.is_empty() {
            obj.insert("openings".to_string(), Value::Array(out_ops));
        }

        // Compute elevation points for this part.
        let part_points: Vec<[f64; 3]> = if points_3d_out.is_empty() {
            Vec::new()
        } else if !was_cut {
            points_3d_out.clone()
        } else {
            cut_part_points(&part, &pts, &points_3d_out, &split_lines, z_flat_out)
        };
        if !part_points.is_empty() {
            obj.insert("points".to_string(), json!(part_points));
        }

        (ctx.attach_params)(&mut obj, ctx.el, ctx.guid_to_name);
        if part_idx == 0 {
            (ctx.attach_adoption_hint)(&mut obj, ctx.rt_unique_id.as_deref());
        }

        let mut ext = json!({ "bimcraft_id": ctx.id_str, "bimcraft_guid": ctx.guid });
        if let Some(iv) = interval {
            ext["bimcraft_interval"] = json!(iv);
        }
        if !split_lines.is_empty() {
            let lines_json: Vec<Value> = split_lines
                .iter()
                .map(|(a, b)| json!([[a[0], a[1]], [b[0], b[1]]]))
                .collect();
            ext["bimcraft_split_lines"] = Value::Array(lines_json);
        }
        if !shaft_guids.is_empty() {
            ext["bimcraft_shaft_cuts"] = json!(shaft_guids);
        }
        if split_count > 1 {
            ext["bimcraft_split_part"] = json!(part_idx);
            ext["bimcraft_split_count"] = json!(split_count);
        }
        obj.insert("extensions".to_string(), ext);

        elements_out.push(Value::Object(obj));
    }
}

/// Sync IR `system_types[]` with `kind == "toposolid"` into `project["types"]["toposolid"]`.
pub fn sync_toposolid_system_types_to_bimc(
    ir_obj: &Map<String, Value>,
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    ensure_library_entry: fn(&mut Map<String, Value>, &mut u64, &str, &str) -> String,
) {
    let Some(stypes) = ir_obj.get("system_types").and_then(Value::as_array) else {
        return;
    };
    for st in stypes {
        if st.get("kind").and_then(Value::as_str) != Some("toposolid") {
            continue;
        }
        let Some(name) = st.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
            continue;
        };
        let mut out_layers = Vec::new();
        let mut layer_sum = 0.0;
        if let Some(layers) = st.get("layers").and_then(Value::as_array) {
            for l in layers {
                let lt = l
                    .get("thickness_mm")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0)
                    .max(0.0);
                layer_sum += lt;
                let func = l
                    .get("function")
                    .and_then(Value::as_str)
                    .unwrap_or("structure");
                let mut lo = Map::new();
                lo.insert("function".to_string(), json!(func));
                lo.insert("thickness".to_string(), json!(lt));
                if let Some(mname) = l.get("material").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    let lib = project
                        .entry("library".to_string())
                        .or_insert_with(|| Value::Object(Map::new()))
                        .as_object_mut()
                        .unwrap();
                    let mat_guid = ensure_library_entry(lib, next_id, "material", mname);
                    let mats_map = project
                        .entry("materials".to_string())
                        .or_insert_with(|| Value::Object(Map::new()))
                        .as_object_mut()
                        .unwrap();
                    mats_map
                        .entry(mname.to_string())
                        .or_insert_with(|| json!({ "color": [180, 180, 180] }));
                    lo.insert("material".to_string(), json!(mat_guid));
                }
                if l.get("variable").and_then(Value::as_bool).unwrap_or(false) {
                    lo.insert("variable".to_string(), json!(true));
                }
                out_layers.push(Value::Object(lo));
            }
        }
        let thick = st
            .get("thickness_mm")
            .and_then(Value::as_f64)
            .filter(|v| *v > 0.0)
            .unwrap_or(layer_sum);

        let types_obj = project
            .entry("types".to_string())
            .or_insert_with(|| {
                json!({
                    "wall": {},
                    "floor": {},
                    "door": {},
                    "window": {},
                    "roof": {},
                    "ceiling": {},
                    "toposolid": {}
                })
            })
            .as_object_mut()
            .unwrap();
        let topo_map = types_obj
            .entry("toposolid".to_string())
            .or_insert_with(|| Value::Object(Map::new()))
            .as_object_mut()
            .unwrap();
        topo_map.entry(name.to_string()).or_insert_with(|| {
            let mut to = Map::new();
            if thick > 0.0 {
                to.insert("thickness".to_string(), json!(thick));
            }
            if !out_layers.is_empty() {
                to.insert("layers".to_string(), Value::Array(out_layers));
            }
            Value::Object(to)
        });
    }
}

/// Elevation points of a part cut out of a terrain: the original points on the part, plus the surface height at every
/// new outline and opening corner.
fn cut_part_points(
    part: &CutSlabPart,
    outline: &[[f64; 2]],
    points: &[[f64; 3]],
    split_lines: &[([f64; 2], [f64; 2])],
    z_flat: f64,
) -> Vec<[f64; 3]> {
    let mut kept: Vec<[f64; 3]> = points
        .iter()
        .copied()
        .filter(|p| {
            let q = [p[0], p[1]];
            let in_outer = point_in_ring(q, &part.boundary) || near_ring(q, &part.boundary, 1.0);
            let in_hole = part.openings.iter().any(|h| point_in_ring(q, h) && !near_ring(q, h, 1.0));
            in_outer && !in_hole
        })
        .collect();
    for corner in part.boundary.iter().chain(part.openings.iter().flatten()) {
        if !kept.iter().any(|p| (p[0] - corner[0]).hypot(p[1] - corner[1]) <= 1.0) {
            let z = bimmux_geom::sample_toposolid_surface_z(outline, points, split_lines, z_flat, *corner);
            kept.push([corner[0], corner[1], z]);
        }
    }
    kept
}

/// Whether the IR terrain has other heights than the same part of the record `base`, whose flat top is at `z_flat`.
pub fn heights_differ(el: &Value, part: &CutSlabPart, unit_scale: f64, base: &Map<String, Value>, z_flat: f64) -> bool {
    let list = |v: Option<&Value>| v.and_then(Value::as_array).cloned().unwrap_or_default();
    let shape = base.get("shape");
    let points: Vec<[f64; 3]> = list(shape.and_then(|s| s.get("points")))
        .iter()
        .filter_map(|p| {
            let at = parse_pt2(p.get("at"))?;
            Some([at[0], at[1], z_flat + p.get("z")?.as_f64()?])
        })
        .collect();
    let ir_points: Vec<[f64; 3]> =
        list(el.get("points")).iter().filter_map(|p| parse_pt3(Some(p), unit_scale)).collect();
    if points.is_empty() || ir_points.is_empty() {
        return points.is_empty() != ir_points.is_empty();
    }
    let split_lines: Vec<_> = list(shape.and_then(|s| s.get("lines")))
        .iter()
        .filter_map(|l| Some((parse_pt2(l.get("a"))?, parse_pt2(l.get("b"))?)))
        .collect();
    let outline: Vec<[f64; 2]> = list(base.get("boundary")).iter().filter_map(|p| parse_pt2(Some(p))).collect();
    let expected = cut_part_points(part, &outline, &points, &split_lines, z_flat);
    let covers = |a: &[[f64; 3]], b: &[[f64; 3]]| {
        b.iter().all(|q| a.iter().any(|p| (0..3).all(|k| (p[k] - q[k]).abs() <= 1.0)))
    };
    !(covers(&expected, &ir_points) && covers(&ir_points, &expected))
}

/// Write an IR `toposolid` element into a BIMCraft `.bimc` project object.
/// Returns whether the file now holds the element, as a record of its own or as a part of an uncut base terrain.
#[allow(clippy::too_many_arguments)]
pub fn write_toposolid_to_bimc(
    el: &Value,
    sk: &str,
    revit_uid: Option<&str>,
    unit_scale: f64,
    lvl_guid: String,
    lvl_elev: f64,
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    existing_id_by_sync_key: &HashMap<String, String>,
    existing_id_by_guid: &HashMap<String, String>,
    write_shaft_ctx: &WriteBaseShaftContext,
    curve_loop_to_pts2: fn(Option<&Value>, f64) -> Vec<[f64; 2]>,
    resolve_or_alloc: ResolveOrAllocSlotFn,
    stamp_params: StampRoundtripParamsFn,
    host_guid_by_sync_key: &mut HashMap<String, String>,
    written_count: &mut usize,
    updated_count: &mut usize,
    diagnostics: &mut Vec<Value>,
) -> bool {
    let pts = curve_loop_to_pts2(el.get("boundary"), unit_scale);
    if pts.len() < 3 {
        return false;
    }
    let ir_openings = extract_ir_openings(el, unit_scale, curve_loop_to_pts2);
    let offset_mm = el
        .get("offset")
        .and_then(Value::as_f64)
        .map(|v| v * unit_scale)
        .unwrap_or(0.0);

    let base_ref =
        crate::shafts::find_slab_record(el, sk, existing_id_by_sync_key, existing_id_by_guid);
    let existing_rec_opt = base_ref.as_ref().and_then(|r| {
        project
            .get("elements")
            .and_then(Value::as_object)
            .and_then(|m| m.get(&r.id))
            .and_then(Value::as_object)
    });

    let write_action = write_shaft_ctx.resolve_slab_write(
        "toposolid",
        el,
        existing_rec_opt,
        base_ref.as_ref().is_some_and(|r| r.own),
        sk,
        pts,
        ir_openings,
        lvl_elev,
        offset_mm,
    );
    if matches!(write_action, SlabWriteAction::SkipSecondarySplitPart) {
        return true;
    }
    let split_seed = existing_rec_opt.map(crate::shafts::seed_split_part_record);

    let type_name = el
        .get("type_name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("Generic - 300mm");
    project
        .entry("types".to_string())
        .or_insert_with(|| {
            json!({
                "wall": {},
                "floor": {},
                "door": {},
                "window": {},
                "roof": {},
                "ceiling": {},
                "toposolid": {}
            })
        })
        .as_object_mut()
        .unwrap()
        .entry("toposolid".to_string())
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .unwrap()
        .entry(type_name.to_string())
        .or_insert_with(|| json!({ "thickness": 300.0 }));

    let (id_str, guid, is_upd) = resolve_or_alloc(
        project,
        next_id,
        sk,
        el,
        existing_id_by_sync_key,
        existing_id_by_guid,
        "toposolid",
    );
    let mut rec = project
        .get("elements")
        .and_then(Value::as_object)
        .and_then(|m| m.get(&id_str))
        .and_then(Value::as_object)
        .cloned()
        .or(split_seed)
        .unwrap_or_default();

    rec.insert("guid".to_string(), json!(guid));
    rec.insert("category".to_string(), json!("toposolid"));
    rec.insert("type".to_string(), json!(type_name));
    rec.insert("level".to_string(), json!(lvl_guid));
    rec.insert("offset".to_string(), json!(offset_mm));
    if let Some(name) = el.get("name").and_then(Value::as_str) {
        rec.insert("name".to_string(), json!(name));
    }
    let interval = el
        .get("extensions")
        .and_then(|x| x.get("bimcraft_interval"))
        .and_then(Value::as_f64)
        .unwrap_or(1000.0);
    rec.insert("interval".to_string(), json!(interval));

    if let SlabWriteAction::WriteGeometry { boundary, openings } = write_action {
        rec.insert("boundary".to_string(), json!(boundary));
        // BIMCraft cuts terrain only with shafts and ignores this field; bimmux reads it back.
        if openings.is_empty() {
            rec.remove("openings");
        } else {
            diagnostics.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": "BIMCRAFT_TERRAIN_OPENINGS_UNSUPPORTED",
                "message": format!(
                    "Terrain '{}' has {} opening(s). BIMCraft cannot keep openings in terrain and shows it without them; draw a shaft there, or write with --base when the shaft is in the source file.",
                    sk, openings.len()
                ),
                "metrics": { "sync_key": sk, "count": openings.len() }
            }));
            rec.insert("openings".to_string(), json!(openings));
        }
        let z_base = lvl_elev + offset_mm;
        let shape_pts: Vec<Value> = el
            .get("points")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|p| parse_pt3(Some(p), unit_scale))
                    .map(|pt| {
                        json!({
                            "at": [pt[0], pt[1]],
                            "z": pt[2] - z_base
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let shape_lines: Vec<Value> = el
            .get("extensions")
            .and_then(|x| x.get("bimcraft_split_lines"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|l| {
                        let pair = l.as_array()?;
                        if pair.len() != 2 {
                            return None;
                        }
                        let a = parse_pt2(Some(&pair[0]))?;
                        let b = parse_pt2(Some(&pair[1]))?;
                        Some(json!({
                            "a": [a[0] * unit_scale, a[1] * unit_scale],
                            "b": [b[0] * unit_scale, b[1] * unit_scale]
                        }))
                    })
                    .collect()
            })
            .unwrap_or_default();
        if !shape_pts.is_empty() || !shape_lines.is_empty() {
            let mut shape = Map::new();
            if !shape_pts.is_empty() {
                shape.insert("points".to_string(), Value::Array(shape_pts));
            }
            if !shape_lines.is_empty() {
                shape.insert("lines".to_string(), Value::Array(shape_lines));
            }
            rec.insert("shape".to_string(), Value::Object(shape));
        } else {
            rec.remove("shape");
        }
    }

    stamp_params(&mut rec, sk, revit_uid, el.get("parameters"));
    host_guid_by_sync_key.insert(sk.to_string(), guid);
    project
        .get_mut("elements")
        .and_then(Value::as_object_mut)
        .unwrap()
        .insert(id_str, Value::Object(rec));
    *written_count += 1;
    if is_upd {
        *updated_count += 1;
    }
    true
}

#[cfg(test)]
mod tests {
    use crate::bimcraft::{convert_bimc_project, convert_ir_to_bimc_project};
    use crate::verify::{build_test_glb, verify_ir_against_glb_bytes, VerifyOptions};
    use bimmux_geom::extruded_toposolid_prism_with_holes;
    use bimmux_ir::ir::validate_and_enrich_ir;
    use serde_json::{json, Value};

    #[test]
    fn arc165_toposolid_reads_outline_points_type_layers_material_name_params_and_holes() {
        let project = json!({
            "uid": 16501,
            "materials": {
                "Soil": { "color": [136, 170, 102] }
            },
            "types": {
                "toposolid": {
                    "Soil_100": {
                        "thickness": 100.0,
                        "layers": [
                            { "function": "structure", "material": "mat-soil", "thickness": 100.0 }
                        ]
                    }
                }
            },
            "library": {
                "1": { "kind": "material", "name": "Soil", "guid": "mat-soil" }
            },
            "elements": {
                "1": { "guid": "lvl-1", "category": "level", "name": "L1", "elevation": 1000.0 },
                "10": {
                    "guid": "ts-flat",
                    "category": "toposolid",
                    "type": "Soil_100",
                    "level": "lvl-1",
                    "boundary": [[0.0, 0.0], [10000.0, 0.0], [10000.0, 8000.0], [0.0, 8000.0]],
                    "offset": 0.0,
                    "interval": 0.0,
                    "name": "Flat Site",
                    "params": { "Comments": "Main terrain" }
                },
                "11": {
                    "guid": "ts-sloped",
                    "category": "toposolid",
                    "type": "Soil_100",
                    "level": "lvl-1",
                    "boundary": [
                        [12000.0, 0.0], [20000.0, 0.0], [20000.0, 8000.0],
                        [16000.0, 8000.0], [16000.0, 4000.0], [12000.0, 4000.0]
                    ],
                    "offset": 200.0,
                    "shape": {
                        "points": [
                            { "at": [12000.0, 0.0], "z": -600.0 },
                            { "at": [20000.0, 0.0], "z": -300.0 },
                            { "at": [20000.0, 8000.0], "z": 0.0 },
                            { "at": [16000.0, 8000.0], "z": 0.0 },
                            { "at": [16000.0, 4000.0], "z": -200.0 },
                            { "at": [12000.0, 4000.0], "z": -500.0 }
                        ]
                    },
                    "interval": 500.0,
                    "name": "Sloped L"
                },
                // Shaft cutting a hole through Flat Site (z in [500, 1500] crosses [900, 1000])
                "20": {
                    "guid": "sh-pit",
                    "category": "shaft",
                    "level": "lvl-1",
                    "base_offset": -500.0,
                    "height": 1000.0,
                    "boundary": [[2000.0, 2000.0], [4000.0, 2000.0], [4000.0, 4000.0], [2000.0, 4000.0]]
                }
            }
        });

        let mut ir = convert_bimc_project(&project, None, None, "internal", None, false).unwrap();
        validate_and_enrich_ir(&mut ir).unwrap();

        // No unsupported warnings for toposolid or shaft
        let diags = ir.get("diagnostics").and_then(Value::as_array);
        assert!(
            diags.is_none_or(|a| !a.iter().any(|d| d["code"] == "BIMCRAFT_UNSUPPORTED_3D_CATEGORY")),
            "unexpected unsupported warning: {:?}",
            diags
        );

        // system_types includes toposolid type with thickness and layers
        let st = ir["system_types"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["kind"] == "toposolid" && s["name"] == "Soil_100")
            .expect("Soil_100 system_type");
        assert_eq!(st["thickness_mm"], 100.0);
        assert_eq!(st["layers"][0]["material"], "Soil");

        let els = ir["elements"].as_array().unwrap();
        let flat = els.iter().find(|e| e["name"] == "Flat Site").unwrap();
        assert_eq!(flat["kind"], "toposolid");
        assert_eq!(flat["type_name"], "Soil_100");
        assert_eq!(flat["material"], "Soil");
        assert_eq!(flat["parameters"]["Comments"], "Main terrain");
        assert_eq!(flat["openings"].as_array().unwrap().len(), 1);

        let sloped = els.iter().find(|e| e["name"] == "Sloped L").unwrap();
        assert_eq!(sloped["kind"], "toposolid");
        assert_eq!(sloped["offset"], 200.0);
        let pts = sloped["points"].as_array().unwrap();
        assert_eq!(pts.len(), 6);
        // lvl_elev (1000) + offset (200) + rel_z (-600) = 600
        assert_eq!(pts[0], json!([12000.0, 0.0, 600.0]));

        // Verify both flat (with hole) and sloped L against GLB
        let flat_mesh = extruded_toposolid_prism_with_holes(
            &[[0.0, 0.0], [10000.0, 0.0], [10000.0, 8000.0], [0.0, 8000.0]],
            &[vec![[2000.0, 2000.0], [4000.0, 2000.0], [4000.0, 4000.0], [2000.0, 4000.0]]],
            &[],
            &[],
            1000.0,
            100.0,
        )
        .unwrap();
        let sloped_mesh = extruded_toposolid_prism_with_holes(
            &[
                [12000.0, 0.0], [20000.0, 0.0], [20000.0, 8000.0],
                [16000.0, 8000.0], [16000.0, 4000.0], [12000.0, 4000.0],
            ],
            &[],
            &[
                [12000.0, 0.0, 600.0], [20000.0, 0.0, 900.0], [20000.0, 8000.0, 1200.0],
                [16000.0, 8000.0, 1200.0], [16000.0, 4000.0, 1000.0], [12000.0, 4000.0, 700.0],
            ],
            &[],
            1200.0,
            100.0,
        )
        .unwrap();
        let glb = build_test_glb(&[
            ("ts-flat", "toposolid", 10, &flat_mesh),
            ("ts-sloped", "toposolid", 11, &sloped_mesh),
        ]);
        let report = verify_ir_against_glb_bytes(&ir, &glb, "topo.glb", &VerifyOptions::default());
        assert!(report.passed, "expected verify pass, got: {:?}", report);
        assert_eq!(report.summary.matched_ok, 2);

        // Round-trip IR -> .bimc preserves toposolid type, name, offset, and relative shape points
        let (written, _, _) = convert_ir_to_bimc_project(&ir, None, Some("site")).unwrap();
        assert!(written["types"]["toposolid"]["Soil_100"]["thickness"] == 100.0);
        let w_sloped = written["elements"]
            .as_object()
            .unwrap()
            .values()
            .find(|e| e["category"] == "toposolid" && e["name"] == "Sloped L")
            .unwrap();
        assert_eq!(w_sloped["shape"]["points"][0]["z"], -600.0);
    }
}
