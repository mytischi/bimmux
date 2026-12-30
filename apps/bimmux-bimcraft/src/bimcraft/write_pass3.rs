use super::family_sketch::mirror_axis_adjusted_angle_deg;
use super::family_write::{
    category_str_is_door, category_str_is_window, ensure_bimc_family_and_type,
    resolve_bimc_component_category,
};
use super::helpers::{apply_ir_room_bounding_to_bimc, read_point3_mm};
use super::openings::{extract_opening_dims_from_ir_def, resolve_opening_flip_hand};
use super::wall_profile::Arc2d;
use super::write::{resolve_level, WriteCtx};
use super::write_params::{
    bimc_element, ensure_library_entry, find_base_record_id, resolve_or_alloc_bimc_slot,
    stamp_bimc_roundtrip_params,
};
use crate::json_mut::object_mut;
use serde_json::{json, Map, Value};

pub(super) fn run_pass3(ctx: &mut WriteCtx<'_>) {
    let unit_scale = ctx.unit_scale;
    let WriteCtx {
        ir_obj,
        diagnostics,
        project,
        coord_xform,
        next_id,
        existing_id_by_sync_key,
        existing_id_by_guid,
        level_guid_by_name,
        wall_info_by_sync_key,
        host_guid_by_sync_key,
        curtain_openings_by_wall_id,
        base_guid_to_name,
        ir_elements,
        family_def_by_key,
        family_def_by_name,
        written_count,
        updated_count,
        written_elem_id_by_ir_idx,
        ..
    } = ctx;

    // Pass 3: Hosted Doors/Windows, Leafless Openings, Components, Columns, Beams, MEP, Rooms, Railings
    for (ir_idx, el) in ir_elements.iter().enumerate() {
        let kind = el.get("kind").and_then(Value::as_str).unwrap_or("");
        let sk = el.get("sync_key").and_then(Value::as_str).unwrap_or("");
        let revit_uid = el
            .get("revit")
            .and_then(|r| r.get("unique_id"))
            .and_then(Value::as_str);

        match kind {
            "family_instance" | "mep_equipment" => {
                let fam_name = el
                    .get("family_name")
                    .and_then(Value::as_str)
                    .unwrap_or("GenericComponent");
                let type_name = el
                    .get("type_name")
                    .or_else(|| el.get("type_ref"))
                    .and_then(Value::as_str)
                    .unwrap_or("Default");
                let top_cat_str = el.get("category").and_then(Value::as_str).unwrap_or("");
                let revit_cat_str = el
                    .get("revit")
                    .and_then(|r| r.get("category"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let ext_bc_cat = el
                    .get("extensions")
                    .and_then(|x| x.get("bimcraft_category"))
                    .and_then(Value::as_str);

                // Revit names categories in its own language; check both the language-invariant
                // top-level category (e.g. `OST_Doors`/`OST_Windows`) and the localized
                // `revit.category` display name using Unicode lowercasing, plus the base project.
                let base_cat =
                    find_base_record_id(sk, el, existing_id_by_sync_key, existing_id_by_guid)
                        .and_then(|id| bimc_element(project, id)?.get("category")?.as_str());

                let is_door = ext_bc_cat == Some("door")
                    || base_cat == Some("door")
                    || category_str_is_door(top_cat_str)
                    || category_str_is_door(revit_cat_str);
                let is_window = ext_bc_cat == Some("window")
                    || base_cat == Some("window")
                    || category_str_is_window(top_cat_str)
                    || category_str_is_window(revit_cat_str);

                let fdef = el
                    .get("family_ref")
                    .and_then(Value::as_str)
                    .and_then(|k| family_def_by_key.get(k).copied())
                    .or_else(|| family_def_by_name.get(fam_name).copied());

                let host_sk = el.get("host_sync_key").and_then(Value::as_str);
                let host_face = el.get("host_face").and_then(Value::as_object);

                if (is_door || is_window) && host_face.is_none() {
                    if let (Some(hsk), Some(loc)) = (
                        host_sk,
                        read_point3_mm(el.get("location"), unit_scale),
                    ) {
                        if let Some((
                            w_id,
                            w_guid,
                            ws,
                            we,
                            w_arc_deg,
                            w_loc_to_mid,
                            w_base_z,
                            w_base_offset,
                            w_is_curtain,
                        )) = wall_info_by_sync_key.get(hsk).cloned()
                        {
                            let cat_s = if is_door { "door" } else { "window" };
                            let (id_str, guid, is_upd) = resolve_or_alloc_bimc_slot(
                                &mut *project,
                                &mut *next_id,
                                sk,
                                el,
                                existing_id_by_sync_key,
                                existing_id_by_guid,
                                cat_s,
                            );
                            let mut rec = project
                                .get("elements")
                                .and_then(Value::as_object)
                                .and_then(|m| m.get(&id_str))
                                .and_then(Value::as_object)
                                .cloned()
                                .unwrap_or_default();
                            rec.insert("guid".to_string(), json!(guid));
                            rec.insert("category".to_string(), json!(cat_s));

                            // Compute wall tangent, along offset, sill, and flips.
                            let (along, ux, uy) = if let Some(arc) =
                                Arc2d::from_start_end_turn(ws, we, w_arc_deg)
                            {
                                let ang = (loc[1] - arc.center[1]).atan2(loc[0] - arc.center[0]);
                                let mut d_ang = ang - arc.start_ang;
                                while d_ang > std::f64::consts::PI {
                                    d_ang -= 2.0 * std::f64::consts::PI;
                                }
                                while d_ang < -std::f64::consts::PI {
                                    d_ang += 2.0 * std::f64::consts::PI;
                                }
                                let t = if arc.sweep.abs() > 1e-6 {
                                    (d_ang / arc.sweep).clamp(0.0, 1.0)
                                } else {
                                    0.5
                                };
                                let along_loc = t * arc.arc_length();
                                let (_, tang) = arc.point_and_tangent_at_offset(along_loc);
                                (along_loc, tang[0], tang[1])
                            } else {
                                let dx = we[0] - ws[0];
                                let dy = we[1] - ws[1];
                                let len = dx.hypot(dy).max(1e-6);
                                let ux = dx / len;
                                let uy = dy / len;
                                let along = ((loc[0] - ws[0]) * ux + (loc[1] - ws[1]) * uy)
                                    / w_loc_to_mid.max(1e-6);
                                (along, ux, uy)
                            };
                            let sill = el
                                .get("sill_height")
                                .and_then(Value::as_f64)
                                .map(|v| (v * unit_scale - w_base_offset).max(0.0))
                                .unwrap_or_else(|| (loc[2] - w_base_z).max(0.0));
                            let flip_facing = el
                                .get("facing")
                                .and_then(Value::as_array)
                                .and_then(|a| Some((a.first()?.as_f64()?, a.get(1)?.as_f64()?)))
                                .is_some_and(|(fx, fy)| fx * (-uy) + fy * ux < 0.0);
                            let flip_hand = resolve_opening_flip_hand(el, ux, uy);

                            let ir_cell = el.get("cell").and_then(Value::as_object).and_then(|c| {
                                Some((c.get("column")?.as_i64()?, c.get("row")?.as_i64()?))
                            });

                            if ir_cell.is_some() && rec.contains_key("cell") {
                                // Existing curtain-cell door/window in --base: keep its native family,
                                // type, host, cell, offset, sill, and flips without polluting project.families.
                            } else if let Some((col, row)) = ir_cell {
                                // Curtain-cell door/window without --base (or new): build valid BIMCraft family
                                // with Width & Height length parameters and register cell in host curtain.openings.
                                let bimc_fam = el
                                    .get("extensions")
                                    .and_then(|x| x.get("bimcraft_family"))
                                    .and_then(Value::as_str)
                                    .filter(|s| !s.is_empty())
                                    .unwrap_or(fam_name);
                                let bimc_ty = el
                                    .get("extensions")
                                    .and_then(|x| x.get("bimcraft_type"))
                                    .and_then(Value::as_str)
                                    .filter(|s| !s.is_empty())
                                    .unwrap_or(type_name);
                                let [ir_ux, ir_uy] = coord_xform.unrotate_dir2([ux, uy]);
                                let dims = extract_opening_dims_from_ir_def(
                                    fdef,
                                    bimc_fam,
                                    bimc_ty,
                                    el,
                                    is_window,
                                    unit_scale,
                                    project,
                                    base_guid_to_name,
                                    is_upd.then_some(&rec),
                                    ir_ux,
                                    ir_uy,
                                    sk,
                                    &mut *diagnostics,
                                );
                                let (fam_guid, ft_guid) = ensure_bimc_family_and_type(
                                    &mut *project,
                                    &mut *next_id,
                                    bimc_fam,
                                    bimc_ty,
                                    cat_s,
                                    fdef,
                                    Some(dims),
                                    false,
                                );
                                rec.insert("family".to_string(), json!(fam_guid));
                                rec.insert("type".to_string(), json!(ft_guid));
                                rec.insert("host".to_string(), json!(w_guid));
                                rec.insert("offset".to_string(), json!(along));
                                rec.insert("sill".to_string(), json!(sill));
                                rec.insert("flip_facing".to_string(), json!(flip_facing));
                                rec.insert("flip_hand".to_string(), json!(flip_hand));
                                rec.insert(
                                    "cell".to_string(),
                                    json!({ "column": col, "row": row }),
                                );
                                if w_is_curtain {
                                    curtain_openings_by_wall_id
                                        .entry(w_id.clone())
                                        .or_default()
                                        .push([col, row]);
                                }
                            } else {
                                // Ordinary wall-hosted door/window: decide between BIMCraft project opening type
                                // (`family: None`, `types.door`/`types.window`) vs a BIMCraft family.
                                let base_is_project_type =
                                    is_upd && rec.get("family").is_none_or(Value::is_null);
                                let base_has_project_type = project
                                    .get("types")
                                    .and_then(|t| t.get(cat_s))
                                    .and_then(Value::as_object)
                                    .is_some_and(|m| m.contains_key(type_name));
                                let base_has_family = project
                                    .get("families")
                                    .and_then(Value::as_object)
                                    .is_some_and(|m| m.contains_key(fam_name));
                                let ir_marked_project_type = el
                                    .get("extensions")
                                    .and_then(|x| x.get("bimcraft_project_type"))
                                    .and_then(Value::as_bool)
                                    == Some(true)
                                    || fam_name == "Project Door"
                                    || fam_name.starts_with("Project Door ")
                                    || fam_name == "Project Window"
                                    || fam_name.starts_with("Project Window ");
                                let has_custom_forms = fdef
                                    .and_then(|fd| fd.get("parametric"))
                                    .and_then(|p| p.get("forms"))
                                    .and_then(Value::as_array)
                                    .is_some_and(|a| !a.is_empty())
                                    || fdef
                                        .and_then(|fd| fd.get("baked"))
                                        .and_then(Value::as_object)
                                        .is_some_and(|b| !b.is_empty());

                                let use_project_opening_type = base_is_project_type
                                    || ir_marked_project_type
                                    || (base_has_project_type && !base_has_family)
                                    || (!base_has_family && !has_custom_forms);

                                let [ir_ux, ir_uy] = coord_xform.unrotate_dir2([ux, uy]);
                                let dims = extract_opening_dims_from_ir_def(
                                    fdef,
                                    fam_name,
                                    type_name,
                                    el,
                                    is_window,
                                    unit_scale,
                                    project,
                                    base_guid_to_name,
                                    is_upd.then_some(&rec),
                                    ir_ux,
                                    ir_uy,
                                    sk,
                                    &mut *diagnostics,
                                );

                                if use_project_opening_type {
                                    let op_str = el
                                        .get("extensions")
                                        .and_then(|x| x.get("bimcraft_operation"))
                                        .and_then(Value::as_str);
                                    let types_map = object_mut(object_mut(&mut *project, "types"), cat_s);
                                    types_map.entry(type_name.to_string()).or_insert_with(|| {
                                        let mut to = Map::new();
                                        to.insert("width".to_string(), json!(dims.0));
                                        to.insert("height".to_string(), json!(dims.1));
                                        to.insert("sill".to_string(), json!(dims.2));
                                        if let Some(op) = op_str {
                                            to.insert("operation".to_string(), json!(op));
                                        }
                                        Value::Object(to)
                                    });
                                    let lib = object_mut(&mut *project, "library");
                                    let type_guid = ensure_library_entry(
                                        lib,
                                        &mut *next_id,
                                        &format!("type:{}", cat_s),
                                        type_name,
                                    );
                                    rec.remove("family");
                                    rec.insert("type".to_string(), json!(type_guid));
                                } else {
                                    let (fam_guid, ft_guid) = ensure_bimc_family_and_type(
                                        &mut *project,
                                        &mut *next_id,
                                        fam_name,
                                        type_name,
                                        cat_s,
                                        fdef,
                                        Some(dims),
                                        false,
                                    );
                                    rec.insert("family".to_string(), json!(fam_guid));
                                    rec.insert("type".to_string(), json!(ft_guid));
                                }
                                rec.insert("host".to_string(), json!(w_guid));
                                rec.insert("offset".to_string(), json!(along));
                                rec.insert("sill".to_string(), json!(sill));
                                rec.insert("flip_facing".to_string(), json!(flip_facing));
                                rec.insert("flip_hand".to_string(), json!(flip_hand));
                                if el
                                    .get("extensions")
                                    .and_then(|x| x.get("bimcraft_slanted"))
                                    .and_then(Value::as_bool)
                                    == Some(true)
                                {
                                    rec.insert("slanted".to_string(), json!(true));
                                }
                            }
                            stamp_bimc_roundtrip_params(&mut rec, sk, revit_uid, el.get("parameters"));
                            written_elem_id_by_ir_idx.insert(ir_idx, id_str.clone());
                            object_mut(&mut *project, "elements").insert(id_str, Value::Object(rec));
                            *written_count += 1;
                            if is_upd {
                                *updated_count += 1;
                            }
                            continue;
                        }
                    }
                }

                if matches!(base_cat, Some("door" | "window")) {
                    // The input has no wall to place it in, for example after a pull of some categories only. The
                    // record of the base project stays as it is; the audit below reports the element.
                    continue;
                }

                // General / Face-hosted / Adaptive component
                let comp_cat = resolve_bimc_component_category(fdef);
                let (fam_guid, ft_guid) = ensure_bimc_family_and_type(
                    &mut *project,
                    &mut *next_id,
                    fam_name,
                    type_name,
                    comp_cat,
                    fdef,
                    None,
                    host_face.is_some(),
                );
                let (lvl_guid, lvl_elev) =
                    resolve_level(level_guid_by_name, el.get("level").and_then(Value::as_str));
                let (id_str, guid, is_upd) = resolve_or_alloc_bimc_slot(
                    &mut *project,
                    &mut *next_id,
                    sk,
                    el,
                    existing_id_by_sync_key,
                    existing_id_by_guid,
                    "component",
                );
                let mut rec = project
                    .get("elements")
                    .and_then(Value::as_object)
                    .and_then(|m| m.get(&id_str))
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                rec.insert("guid".to_string(), json!(guid));
                rec.insert("category".to_string(), json!("component"));
                rec.insert("family".to_string(), json!(fam_guid));
                rec.insert("type".to_string(), json!(ft_guid));
                rec.insert("level".to_string(), json!(lvl_guid));

                if let Some(ap_arr) = el.get("adaptive_points").and_then(Value::as_array) {
                    let mut frames = Map::new();
                    for (idx, pt_val) in ap_arr.iter().enumerate() {
                        if let Some(p) = read_point3_mm(Some(pt_val), unit_scale) {
                            frames.insert(
                                (idx + 1).to_string(),
                                json!({
                                    "origin": p,
                                    "x": [1.0, 0.0, 0.0],
                                    "y": [0.0, 1.0, 0.0],
                                    "z": [0.0, 0.0, 1.0]
                                }),
                            );
                        }
                    }
                    if !frames.is_empty() {
                        rec.insert("adaptive".to_string(), json!({ "frames": Value::Object(frames) }));
                    }
                }
                if let Some(loc) = read_point3_mm(el.get("location"), unit_scale) {
                    rec.insert("at".to_string(), json!([loc[0], loc[1]]));
                    rec.insert("offset".to_string(), json!(loc[2] - lvl_elev));
                } else if !rec.contains_key("at") {
                    rec.insert("at".to_string(), json!([0.0, 0.0]));
                }
                let is_mirrored = el.get("mirrored").and_then(Value::as_bool).unwrap_or(false);
                let mut has_face_host = false;
                if let (Some(hsk), Some(hf)) = (host_sk, host_face) {
                    if let Some(h_guid) = host_guid_by_sync_key.get(hsk) {
                        has_face_host = true;
                        let face_role = hf.get("face").and_then(Value::as_str).unwrap_or("exterior");
                        let uv = hf.get("uv").cloned().unwrap_or_else(|| json!([0.0, 0.0]));
                        let off = hf.get("offset").and_then(Value::as_f64).unwrap_or(0.0);
                        rec.insert(
                            "host".to_string(),
                            json!({
                                "host": { "face": { "element": h_guid, "face": face_role } },
                                "uv": uv,
                                "offset": off
                            }),
                        );
                    }
                }
                if let Some(rot) = el.get("rotation_deg").and_then(Value::as_f64) {
                    let bimc_angle = if !has_face_host {
                        mirror_axis_adjusted_angle_deg(rot, is_mirrored)
                    } else {
                        rot
                    };
                    rec.insert("angle".to_string(), json!(bimc_angle));
                } else if is_mirrored && !has_face_host {
                    rec.insert("angle".to_string(), json!(180.0));
                }
                if is_mirrored {
                    rec.insert("mirrored".to_string(), json!(true));
                } else {
                    rec.remove("mirrored");
                }
                stamp_bimc_roundtrip_params(&mut rec, sk, revit_uid, el.get("parameters"));
                written_elem_id_by_ir_idx.insert(ir_idx, id_str.clone());
                object_mut(&mut *project, "elements").insert(id_str, Value::Object(rec));
                *written_count += 1;
                if is_upd {
                    *updated_count += 1;
                }
            }
            "opening" => {
                // Leafless wall opening (e.g. BIMCraft door/window family with empty forms).
                let Some(hsk) = el.get("host_sync_key").and_then(Value::as_str) else {
                    continue;
                };
                let Some((
                    _w_id,
                    w_guid,
                    ws,
                    we,
                    w_arc_deg,
                    w_loc_to_mid,
                    w_base_z,
                    _w_base_offset,
                    _w_is_curtain,
                )) = wall_info_by_sync_key.get(hsk).cloned()
                else {
                    continue;
                };
                let mut pts3: Vec<[f64; 3]> = Vec::new();
                if let Some(bnd_arr) = el.get("boundary").and_then(Value::as_array) {
                    for item in bnd_arr {
                        if let Some(p) = read_point3_mm(Some(item), unit_scale) {
                            pts3.push(p);
                        } else {
                            if let Some(p) = read_point3_mm(item.get("start"), unit_scale) {
                                pts3.push(p);
                            }
                            if let Some(p) = read_point3_mm(item.get("end"), unit_scale) {
                                pts3.push(p);
                            }
                        }
                    }
                }
                if pts3.len() < 3 {
                    continue;
                }
                let mut min_z = f64::INFINITY;
                let mut max_z = f64::NEG_INFINITY;
                for p in &pts3 {
                    min_z = min_z.min(p[2]);
                    max_z = max_z.max(p[2]);
                }
                let height = max_z - min_z;
                if !height.is_finite() || height <= 1.0 {
                    continue;
                }

                let dx = we[0] - ws[0];
                let dy = we[1] - ws[1];
                let wlen = dx.hypot(dy).max(1e-6);
                let (ux, uy) = (dx / wlen, dy / wlen);
                let (width, along) =
                    if let Some(arc) = Arc2d::from_start_end_turn(ws, we, w_arc_deg) {
                        let mut min_t = f64::INFINITY;
                        let mut max_t = f64::NEG_INFINITY;
                        for p in &pts3 {
                            let ang = (p[1] - arc.center[1]).atan2(p[0] - arc.center[0]);
                            let mut d_ang = ang - arc.start_ang;
                            while d_ang > std::f64::consts::PI {
                                d_ang -= 2.0 * std::f64::consts::PI;
                            }
                            while d_ang < -std::f64::consts::PI {
                                d_ang += 2.0 * std::f64::consts::PI;
                            }
                            let frac = if arc.sweep.abs() > 1e-6 {
                                (d_ang / arc.sweep).clamp(0.0, 1.0)
                            } else {
                                0.5
                            };
                            let t = frac * arc.arc_length();
                            min_t = min_t.min(t);
                            max_t = max_t.max(t);
                        }
                        (max_t - min_t, 0.5 * (min_t + max_t))
                    } else {
                        let mut min_t = f64::INFINITY;
                        let mut max_t = f64::NEG_INFINITY;
                        for p in &pts3 {
                            let t = ((p[0] - ws[0]) * ux + (p[1] - ws[1]) * uy)
                                / w_loc_to_mid.max(1e-6);
                            min_t = min_t.min(t);
                            max_t = max_t.max(t);
                        }
                        (max_t - min_t, 0.5 * (min_t + max_t))
                    };
                if !width.is_finite() || width <= 1.0 {
                    continue;
                }
                let sill = (min_z - w_base_z).max(0.0);

                let ext_bc_cat = el
                    .get("extensions")
                    .and_then(|x| x.get("bimcraft_category"))
                    .and_then(Value::as_str);
                let base_cat =
                    find_base_record_id(sk, el, existing_id_by_sync_key, existing_id_by_guid)
                        .and_then(|id| bimc_element(project, id)?.get("category")?.as_str());
                let cat_s = match ext_bc_cat.or(base_cat) {
                    Some("window") => "window",
                    Some("door") => "door",
                    _ if sill > 10.0 => "window",
                    _ => "door",
                };

                let (id_str, guid, is_upd) = resolve_or_alloc_bimc_slot(
                    &mut *project,
                    &mut *next_id,
                    sk,
                    el,
                    existing_id_by_sync_key,
                    existing_id_by_guid,
                    cat_s,
                );
                let mut rec = project
                    .get("elements")
                    .and_then(Value::as_object)
                    .and_then(|m| m.get(&id_str))
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                rec.insert("guid".to_string(), json!(guid));
                rec.insert("category".to_string(), json!(cat_s));

                // If updating an existing --base opening record that already binds family/type, keep it.
                let keep_base_binding = is_upd
                    && rec.get("family").and_then(Value::as_str).is_some()
                    && rec.get("type").and_then(Value::as_str).is_some();
                if !keep_base_binding {
                    let default_fam = if cat_s == "window" {
                        "Window Opening"
                    } else {
                        "Door Opening"
                    };
                    let fam_name = el
                        .get("extensions")
                        .and_then(|x| x.get("bimcraft_family"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(default_fam);
                    let default_type = format!("{} x {}", width.round() as i64, height.round() as i64);
                    let type_name = el
                        .get("extensions")
                        .and_then(|x| x.get("bimcraft_type"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(default_type.as_str());
                    let (fam_guid, ft_guid) = ensure_bimc_family_and_type(
                        &mut *project,
                        &mut *next_id,
                        fam_name,
                        type_name,
                        cat_s,
                        None,
                        Some((width, height, sill)),
                        false,
                    );
                    rec.insert("family".to_string(), json!(fam_guid));
                    rec.insert("type".to_string(), json!(ft_guid));
                }
                rec.insert("host".to_string(), json!(w_guid));
                rec.insert("offset".to_string(), json!(along));
                rec.insert("sill".to_string(), json!(sill));
                let flip_facing = el
                    .get("extensions")
                    .and_then(|x| x.get("bimcraft_flip_facing"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let flip_hand = el
                    .get("extensions")
                    .and_then(|x| x.get("bimcraft_flip_hand"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                rec.insert("flip_facing".to_string(), json!(flip_facing));
                rec.insert("flip_hand".to_string(), json!(flip_hand));
                if el
                    .get("extensions")
                    .and_then(|x| x.get("bimcraft_slanted"))
                    .and_then(Value::as_bool)
                    == Some(true)
                {
                    rec.insert("slanted".to_string(), json!(true));
                }
                stamp_bimc_roundtrip_params(&mut rec, sk, revit_uid, el.get("parameters"));
                written_elem_id_by_ir_idx.insert(ir_idx, id_str.clone());
                object_mut(&mut *project, "elements").insert(id_str, Value::Object(rec));
                *written_count += 1;
                if is_upd {
                    *updated_count += 1;
                }
            }
            "column" => {
                let Some(bp) = read_point3_mm(el.get("base_point"), unit_scale) else {
                    continue;
                };
                let (lvl_guid, lvl_elev) =
                    resolve_level(level_guid_by_name, el.get("level").and_then(Value::as_str));
                let is_struct = el.get("structural").and_then(Value::as_bool).unwrap_or(true);
                let cat_s = if is_struct { "structuralcolumn" } else { "column" };
                let type_name = el
                    .get("type_name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Rectangular 400 x 400");
                let is_round = el
                    .get("extensions")
                    .and_then(|x| x.get("bimcraft_round"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                    || el.get("round").and_then(Value::as_bool).unwrap_or(false)
                    || el.get("section_shape").and_then(Value::as_str) == Some("round")
                    || (el.get("diameter_mm").and_then(Value::as_f64).is_some()
                        && el.get("width_mm").is_none());
                let col_w_mm = el
                    .get("width_mm")
                    .or_else(|| el.get("diameter_mm"))
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .or_else(|| {
                        el.get("width")
                            .and_then(Value::as_f64)
                            .map(|v| v * unit_scale)
                            .filter(|v| v.is_finite() && *v > 0.0)
                    });
                let col_d_mm = el
                    .get("depth_mm")
                    .or_else(|| if is_round { el.get("diameter_mm").or_else(|| el.get("width_mm")) } else { None })
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .or_else(|| {
                        el.get("depth")
                            .and_then(Value::as_f64)
                            .map(|v| v * unit_scale)
                            .filter(|v| v.is_finite() && *v > 0.0)
                    });
                let types_bucket = if is_struct { "structural_column" } else { "column" };
                let (cw, cd) = match (col_w_mm, col_d_mm) {
                    (Some(w), Some(d)) => (w, if is_round { w } else { d }),
                    (Some(w), None) => (w, w),
                    (None, Some(d)) => (d, d),
                    (None, None) => {
                        let exists_in_types = project
                            .get("types")
                            .and_then(|t| t.get(types_bucket))
                            .and_then(Value::as_object)
                            .is_some_and(|m| m.contains_key(type_name));
                        if !exists_in_types {
                            diagnostics.push(json!({
                                "filter": "bimmux-bimcraft",
                                "level": "warn",
                                "code": "BIMCRAFT_COLUMN_DEFAULT_SIZE",
                                "message": format!(
                                    "Column '{}' (type '{}') has no width/depth; defaulted to 400 x 400 mm.",
                                    sk, type_name
                                ),
                                "metrics": { "sync_key": sk, "type_name": type_name }
                            }));
                        }
                        (400.0, 400.0)
                    }
                };
                let types_map = object_mut(object_mut(&mut *project, "types"), types_bucket);
                types_map
                    .entry(type_name.to_string())
                    .or_insert_with(|| json!({ "width": cw, "depth": cd, "round": is_round }));

                let lib = object_mut(&mut *project, "library");
                let type_guid =
                    ensure_library_entry(lib, &mut *next_id, &format!("type:{}", cat_s), type_name);

                let (id_str, guid, is_upd) = resolve_or_alloc_bimc_slot(
                    &mut *project,
                    &mut *next_id,
                    sk,
                    el,
                    existing_id_by_sync_key,
                    existing_id_by_guid,
                    cat_s,
                );
                let mut rec = project
                    .get("elements")
                    .and_then(Value::as_object)
                    .and_then(|m| m.get(&id_str))
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                rec.insert("guid".to_string(), json!(guid));
                rec.insert("category".to_string(), json!(cat_s));
                rec.insert("type".to_string(), json!(type_guid));
                rec.insert("level".to_string(), json!(lvl_guid));
                rec.insert("at".to_string(), json!([bp[0], bp[1]]));
                rec.insert("base_offset".to_string(), json!(bp[2] - lvl_elev));
                if let Some(tl) = el.get("top_level").and_then(Value::as_str) {
                    if let Some((tlg, _)) = level_guid_by_name.get(tl) {
                        rec.insert("top_level".to_string(), json!(tlg));
                    }
                } else {
                    rec.insert("top_level".to_string(), Value::Null);
                }
                let top_offset = el
                    .get("top_offset")
                    .and_then(Value::as_f64)
                    .map(|v| v * unit_scale)
                    .unwrap_or(0.0);
                if top_offset.abs() > 1e-6 {
                    rec.insert("top_offset".to_string(), json!(top_offset));
                } else {
                    rec.remove("top_offset");
                }
                rec.insert(
                    "height".to_string(),
                    json!(el.get("height").and_then(Value::as_f64).unwrap_or(3000.0) * unit_scale),
                );
                if let Some(rot) = el.get("rotation_deg").and_then(Value::as_f64) {
                    rec.insert("angle".to_string(), json!(rot));
                }
                apply_ir_room_bounding_to_bimc(&mut rec, el);
                stamp_bimc_roundtrip_params(&mut rec, sk, revit_uid, el.get("parameters"));
                written_elem_id_by_ir_idx.insert(ir_idx, id_str.clone());
                object_mut(&mut *project, "elements").insert(id_str, Value::Object(rec));
                *written_count += 1;
                if is_upd {
                    *updated_count += 1;
                }
            }
            "beam" | "pipe" | "duct" | "cable_tray" | "conduit" => {
                let (Some(s), Some(e)) = (
                    read_point3_mm(el.get("curve").and_then(|c| c.get("start")), unit_scale),
                    read_point3_mm(el.get("curve").and_then(|c| c.get("end")), unit_scale),
                ) else {
                    continue;
                };
                let (lvl_guid, lvl_elev) =
                    resolve_level(level_guid_by_name, el.get("level").and_then(Value::as_str));
                let cat_s = if kind == "cable_tray" { "cabletray" } else { kind };
                let type_name = el
                    .get("type_name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Default");
                let diam_opt = el
                    .get("diameter_mm")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite() && *v > 0.0);
                let rw = diam_opt
                    .or_else(|| {
                        el.get("width_mm")
                            .and_then(Value::as_f64)
                            .filter(|v| v.is_finite() && *v > 0.0)
                    })
                    .unwrap_or(200.0);
                let rd = diam_opt
                    .or_else(|| {
                        el.get("depth_mm")
                            .or_else(|| el.get("height_mm"))
                            .and_then(Value::as_f64)
                            .filter(|v| v.is_finite() && *v > 0.0)
                    })
                    .unwrap_or(rw);
                let is_round = diam_opt.is_some()
                    || matches!(cat_s, "pipe" | "conduit");
                let runs_cat = object_mut(object_mut(object_mut(&mut *project, "types"), "runs"), cat_s);
                runs_cat.entry(type_name.to_string()).or_insert_with(|| {
                    json!({
                        "width": rw,
                        "depth": if is_round { rw } else { rd },
                        "round": is_round
                    })
                });
                let lib = object_mut(&mut *project, "library");
                let type_guid =
                    ensure_library_entry(lib, &mut *next_id, &format!("type:{}", cat_s), type_name);
                let (id_str, guid, is_upd) = resolve_or_alloc_bimc_slot(
                    &mut *project,
                    &mut *next_id,
                    sk,
                    el,
                    existing_id_by_sync_key,
                    existing_id_by_guid,
                    cat_s,
                );
                let mut rec = project
                    .get("elements")
                    .and_then(Value::as_object)
                    .and_then(|m| m.get(&id_str))
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                rec.remove("diameter");
                rec.insert("guid".to_string(), json!(guid));
                rec.insert("category".to_string(), json!(cat_s));
                rec.insert("type".to_string(), json!(type_guid));
                rec.insert("level".to_string(), json!(lvl_guid));
                rec.insert("start".to_string(), json!([s[0], s[1]]));
                rec.insert("end".to_string(), json!([e[0], e[1]]));
                rec.insert("offset".to_string(), json!(s[2] - lvl_elev));
                rec.insert("end_offset".to_string(), json!(e[2] - lvl_elev));
                if let Some(sys) = el.get("system_type").and_then(Value::as_str) {
                    rec.insert("system".to_string(), json!(sys));
                }
                stamp_bimc_roundtrip_params(&mut rec, sk, revit_uid, el.get("parameters"));
                written_elem_id_by_ir_idx.insert(ir_idx, id_str.clone());
                object_mut(&mut *project, "elements").insert(id_str, Value::Object(rec));
                *written_count += 1;
                if is_upd {
                    *updated_count += 1;
                }
            }
            "room_separator" => {
                let (lvl_guid, _) =
                    resolve_level(level_guid_by_name, el.get("level").and_then(Value::as_str));
                if let Some(res) = crate::room_separators::write_ir_room_separator_to_bimc(
                    el,
                    sk,
                    &lvl_guid,
                    unit_scale,
                    &mut *project,
                    &mut *next_id,
                    existing_id_by_sync_key,
                    existing_id_by_guid,
                    resolve_or_alloc_bimc_slot,
                ) {
                    written_elem_id_by_ir_idx.insert(ir_idx, res.primary_id);
                    *written_count += res.written;
                    *updated_count += res.updated;
                }
            }
            "room" => {
                let Some(loc) = read_point3_mm(el.get("location"), unit_scale) else {
                    continue;
                };
                let (lvl_guid, _) =
                    resolve_level(level_guid_by_name, el.get("level").and_then(Value::as_str));
                let (id_str, guid, is_upd) = resolve_or_alloc_bimc_slot(
                    &mut *project,
                    &mut *next_id,
                    sk,
                    el,
                    existing_id_by_sync_key,
                    existing_id_by_guid,
                    "room",
                );
                let mut rec = project
                    .get("elements")
                    .and_then(Value::as_object)
                    .and_then(|m| m.get(&id_str))
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                rec.insert("guid".to_string(), json!(guid));
                rec.insert("category".to_string(), json!("room"));
                rec.insert(
                    "name".to_string(),
                    json!(el.get("name").and_then(Value::as_str).unwrap_or("Room")),
                );
                rec.insert(
                    "number".to_string(),
                    json!(el.get("number").and_then(Value::as_str).unwrap_or("1")),
                );
                rec.insert("level".to_string(), json!(lvl_guid));
                rec.insert("point".to_string(), json!([loc[0], loc[1]]));
                stamp_bimc_roundtrip_params(&mut rec, sk, revit_uid, el.get("parameters"));
                written_elem_id_by_ir_idx.insert(ir_idx, id_str.clone());
                object_mut(&mut *project, "elements").insert(id_str, Value::Object(rec));
                *written_count += 1;
                if is_upd {
                    *updated_count += 1;
                }
            }
            // BIMCraft has no area element: writing one makes the file unreadable. The audit below reports it.
            "area" => {}
            "railing" => {
                let (lvl_guid, _) =
                    resolve_level(level_guid_by_name, el.get("level").and_then(Value::as_str));
                let is_upd = crate::railings::write_ir_railing_to_bimc(
                    ir_obj,
                    el,
                    sk,
                    revit_uid,
                    &lvl_guid,
                    unit_scale,
                    &mut *project,
                    &mut *next_id,
                    existing_id_by_sync_key,
                    existing_id_by_guid,
                    host_guid_by_sync_key,
                    resolve_or_alloc_bimc_slot,
                    stamp_bimc_roundtrip_params,
                    ensure_library_entry,
                );
                written_elem_id_by_ir_idx.insert(ir_idx, String::new());
                *written_count += 1;
                if is_upd {
                    *updated_count += 1;
                }
            }
            _ => {}
        }
    }
}
