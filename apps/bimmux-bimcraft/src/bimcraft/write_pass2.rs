use super::helpers::{apply_ir_room_bounding_to_bimc, curve_loop_to_pts2, read_point3_mm};
use super::roofs::{apply_ir_roof_extrusion_to_bimc_rec, apply_ir_roof_slopes_to_bimc_rec};
use super::rooms_stairs::{extract_points2_mm, polygon_area_xy_mm2, signed_area_xy};
use super::wall_profile::{
    base_profile_incompatibility_reason, convert_ir_wall_profile_openings_to_bimc,
    convert_ir_wall_profile_to_bimc, derive_wall_span_from_profile, offset_wall_line,
    plain_wall_middle_offset, wall_length, IrWallProfileWriteCtx,
};
use super::wall_sweeps::write_ir_wall_sweeps_to_bimc;
use super::write::{resolve_level, WriteCtx};
use super::write_params::{
    ensure_library_entry, resolve_or_alloc_bimc_slot, resolve_or_alloc_datum_slot,
    stamp_bimc_curtain_part_params, stamp_bimc_roundtrip_params,
};
use super::write_types::{
    ensure_bimc_material, ensure_bimc_surface_type, resolve_curtain_wall_envelope,
    resolve_plain_wall_type_geom,
};
use crate::curtain::grid_plane_offset;
use crate::json_mut::object_mut;
use serde_json::{json, Map, Value};

pub(super) fn run_pass2(ctx: &mut WriteCtx<'_>) {
    let unit_scale = ctx.unit_scale;
    let WriteCtx {
        diagnostics,
        project,
        coord_xform,
        next_id,
        existing_id_by_sync_key,
        existing_id_by_guid,
        existing_grid_id_by_name,
        level_guid_by_name,
        wall_info_by_sync_key,
        host_guid_by_sync_key,
        ir_elements,
        base_type_thickness,
        ir_elem_thickness_by_type,
        ir_sys_type_thickness,
        fallback_warned_types,
        write_shaft_ctx,
        written_count,
        updated_count,
        written_elem_id_by_ir_idx,
        ..
    } = ctx;

    // Pass 2: Grids, Walls, Floors, Roofs, Ceilings, Toposolids, Stairs, Ramps, Property Lines
    for (ir_idx, el) in ir_elements.iter().enumerate() {
        let kind = el.get("kind").and_then(Value::as_str).unwrap_or("");
        let sk = el.get("sync_key").and_then(Value::as_str).unwrap_or("");
        let revit_uid = el
            .get("revit")
            .and_then(|r| r.get("unique_id"))
            .and_then(Value::as_str);

        match kind {
            "grid" => {
                let (Some(s), Some(e)) = (
                    read_point3_mm(el.get("curve").and_then(|c| c.get("start")), unit_scale),
                    read_point3_mm(el.get("curve").and_then(|c| c.get("end")), unit_scale),
                ) else {
                    continue;
                };
                let gname = el.get("name").and_then(Value::as_str).unwrap_or("1");
                let (id_str, guid, is_upd) = resolve_or_alloc_datum_slot(
                    &mut *project,
                    &mut *next_id,
                    gname,
                    sk,
                    el,
                    existing_grid_id_by_name,
                    existing_id_by_sync_key,
                    existing_id_by_guid,
                    "grid",
                );
                let mut rec = project
                    .get("elements")
                    .and_then(Value::as_object)
                    .and_then(|m| m.get(&id_str))
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                rec.insert("guid".to_string(), json!(guid));
                rec.insert("category".to_string(), json!("grid"));
                rec.insert("name".to_string(), json!(gname));
                if !rec
                    .get("type")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty())
                {
                    let default_grid_type = project
                        .get("grid_types")
                        .and_then(Value::as_object)
                        .and_then(|m| m.keys().next())
                        .cloned()
                        .unwrap_or_else(|| "Grid - ISO 128".to_string());
                    rec.insert("type".to_string(), json!(default_grid_type));
                }
                rec.insert("start".to_string(), json!([s[0], s[1]]));
                rec.insert("end".to_string(), json!([e[0], e[1]]));
                // BIMCraft Grid has deny_unknown_fields and no `params` field.
                rec.remove("params");
                existing_grid_id_by_name.insert(gname.to_string(), id_str.clone());
                written_elem_id_by_ir_idx.insert(ir_idx, id_str.clone());
                object_mut(&mut *project, "elements").insert(id_str, Value::Object(rec));
                *written_count += 1;
                if is_upd {
                    *updated_count += 1;
                }
            }
            "property_line" => {
                let mut pts: Vec<[f64; 2]> = bimmux_geom::parse_property_line_ring(el, unit_scale)
                    .iter()
                    .map(|p| [p[0], p[1]])
                    .collect();
                if pts.is_empty() {
                    // Flat [x, y] points.
                    let flat = el.get("boundary").and_then(Value::as_array).into_iter().flatten();
                    for a in flat.filter_map(Value::as_array).filter(|a| a.len() == 2) {
                        if let Some((x, y)) = a[0].as_f64().zip(a[1].as_f64()) {
                            pts.push([x * unit_scale, y * unit_scale]);
                        }
                    }
                    pts.dedup_by(|a, b| (a[0] - b[0]).hypot(a[1] - b[1]) <= 1e-3);
                    if pts.len() >= 2 && (pts[0][0] - pts[pts.len() - 1][0]).hypot(pts[0][1] - pts[pts.len() - 1][1]) <= 1e-3 {
                        pts.pop();
                    }
                }
                // Vertices that only follow the terrain are not part of the plan outline.
                bimmux_geom::drop_collinear_xy(&mut pts, 0.5);
                if pts.len() < 3 || polygon_area_xy_mm2(&pts) <= 1.0 {
                    continue;
                }
                if signed_area_xy(&pts) < 0.0 {
                    pts.reverse();
                }
                let (lvl_guid, _) =
                    resolve_level(level_guid_by_name, el.get("level").and_then(Value::as_str));
                let (id_str, guid, is_upd) = resolve_or_alloc_bimc_slot(
                    &mut *project,
                    &mut *next_id,
                    sk,
                    el,
                    existing_id_by_sync_key,
                    existing_id_by_guid,
                    "propertyline",
                );
                let pl_name = el
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Property Line");
                // BIMCraft PropertyLine has deny_unknown_fields and no `params` field.
                let mut rec = Map::new();
                rec.insert("guid".to_string(), json!(guid));
                rec.insert("category".to_string(), json!("propertyline"));
                rec.insert("name".to_string(), json!(pl_name));
                rec.insert("level".to_string(), json!(lvl_guid));
                rec.insert("points".to_string(), json!(pts));
                written_elem_id_by_ir_idx.insert(ir_idx, id_str.clone());
                object_mut(&mut *project, "elements").insert(id_str, Value::Object(rec));
                *written_count += 1;
                if is_upd {
                    *updated_count += 1;
                }
            }
            "wall" => {
                let (s, e, profile_derived_height) = match (
                    read_point3_mm(el.get("curve").and_then(|c| c.get("start")), unit_scale),
                    read_point3_mm(el.get("curve").and_then(|c| c.get("end")), unit_scale),
                ) {
                    (Some(s), Some(e)) => (s, e, None),
                    _ => match derive_wall_span_from_profile(el.get("profile"), unit_scale) {
                        Some((s, e, h)) => (s, e, Some(h)),
                        None => continue,
                    },
                };
                let (lvl_guid, lvl_elev) =
                    resolve_level(level_guid_by_name, el.get("level").and_then(Value::as_str));
                let type_name = el
                    .get("type_name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Generic - 200mm");
                // Ensure wall type exists in project.types.wall with resolved thickness.
                ensure_bimc_surface_type(
                    &mut *project,
                    "wall",
                    type_name,
                    el,
                    unit_scale,
                    ir_elem_thickness_by_type,
                    ir_sys_type_thickness,
                    base_type_thickness,
                    &mut *fallback_warned_types,
                    &mut *diagnostics,
                );
                let lib = object_mut(&mut *project, "library");
                let type_guid = ensure_library_entry(lib, &mut *next_id, "type:wall", type_name);

                let (id_str, guid, is_upd) = resolve_or_alloc_bimc_slot(
                    &mut *project,
                    &mut *next_id,
                    sk,
                    el,
                    existing_id_by_sync_key,
                    existing_id_by_guid,
                    "wall",
                );
                let base_offset = el
                    .get("base_offset")
                    .and_then(Value::as_f64)
                    .map(|v| v * unit_scale)
                    .unwrap_or(s[2] - lvl_elev);
                let height = el
                    .get("height")
                    .and_then(Value::as_f64)
                    .map(|v| v * unit_scale)
                    .or(profile_derived_height)
                    .unwrap_or(3000.0);

                let mut rec = project
                    .get("elements")
                    .and_then(Value::as_object)
                    .and_then(|m| m.get(&id_str))
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                let arc_deg = if el
                    .get("curve")
                    .and_then(|c| c.get("type"))
                    .and_then(Value::as_str)
                    == Some("arc")
                {
                    read_point3_mm(el.get("curve").and_then(|c| c.get("mid")), unit_scale)
                        .and_then(|m| {
                            bimmux_geom::fit_arc_2d([s[0], s[1]], [m[0], m[1]], [e[0], e[1]])
                        })
                        .map(|a| a.sweep.to_degrees())
                        .unwrap_or(0.0)
                } else {
                    0.0
                };

                if rec.get("curtain").is_none() {
                    match crate::curtain_source::restore_edits(
                        &mut *project,
                        &mut *next_id,
                        el,
                        ensure_bimc_material,
                        ensure_library_entry,
                    ) {
                        Ok(Some(edits)) => {
                            rec.insert("curtain".to_string(), edits);
                        }
                        Ok(None) => {}
                        Err(()) => diagnostics.push(json!({
                            "filter": "bimmux-bimcraft",
                            "level": "warn",
                            "code": "BIMCRAFT_CURTAIN_EDITS_DROPPED",
                            "message": format!(
                                "Curtain wall {} has a changed grid; its removed segments and replaced panels were not written.",
                                sk
                            ),
                            "metrics": { "sync_key": sk }
                        })),
                    }
                }

                // Reverse the read-side wall-line shift so BIMCraft places the wall at the exact same location.
                let curtain_env = resolve_curtain_wall_envelope(project, type_name);
                let is_curtain = curtain_env.is_some();
                if is_curtain {
                    let loc_ok = rec
                        .get("location")
                        .and_then(Value::as_str)
                        .is_some_and(|l| l == "exterior-finish" || l == "interior-finish");
                    if !loc_ok {
                        rec.insert("location".to_string(), json!("exterior-finish"));
                    }
                }
                let ir_len = wall_length([s[0], s[1]], [e[0], e[1]], arc_deg);
                let (bimc_s, bimc_e) = if let Some((cw_thick, cw_front)) = curtain_env {
                    let shift =
                        grid_plane_offset(&Value::Object(rec.clone()), cw_thick, cw_front);
                    if shift.abs() > 1e-6 {
                        offset_wall_line([s[0], s[1]], [e[0], e[1]], arc_deg, -shift)
                    } else {
                        ([s[0], s[1]], [e[0], e[1]])
                    }
                } else {
                    let wgeom = resolve_plain_wall_type_geom(project, type_name);
                    match plain_wall_middle_offset(&Value::Object(rec.clone()), wgeom) {
                        Some(shift) if shift.abs() > 1e-6 => {
                            offset_wall_line([s[0], s[1]], [e[0], e[1]], arc_deg, -shift)
                        }
                        _ => ([s[0], s[1]], [e[0], e[1]]),
                    }
                };
                let bimc_len = wall_length(bimc_s, bimc_e, arc_deg);
                let loc_to_mid_ratio = ir_len / bimc_len.max(1e-6);

                rec.insert("guid".to_string(), json!(guid));
                rec.insert("category".to_string(), json!("wall"));
                rec.insert("type".to_string(), json!(type_guid));
                rec.insert("level".to_string(), json!(lvl_guid));
                rec.insert("start".to_string(), json!(bimc_s));
                rec.insert("end".to_string(), json!(bimc_e));
                if arc_deg.abs() > 1e-4 {
                    rec.insert("arc".to_string(), json!(arc_deg));
                } else {
                    rec.remove("arc");
                }
                rec.insert("height".to_string(), json!(height));
                rec.insert("base_offset".to_string(), json!(base_offset));
                if let Some(to) = el
                    .get("top_offset")
                    .and_then(Value::as_f64)
                    .map(|v| v * unit_scale)
                {
                    if to.abs() > 1e-6 {
                        rec.insert("top_offset".to_string(), json!(to));
                    } else {
                        rec.remove("top_offset");
                    }
                }
                if let Some(tl) = el.get("top_level").and_then(Value::as_str) {
                    if let Some((tlg, _)) = level_guid_by_name.get(tl) {
                        rec.insert("top_level".to_string(), json!(tlg));
                    }
                }
                let slant_deg = el
                    .get("extensions")
                    .and_then(|x| x.get("bimcraft_slant"))
                    .or_else(|| el.get("slant_deg"))
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite() && v.abs() > 1e-6)
                    .unwrap_or(0.0);
                if slant_deg.abs() > 1e-6 {
                    rec.insert("slant".to_string(), json!(slant_deg));
                }
                let effective_slant_deg = rec
                    .get("slant")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite())
                    .unwrap_or(0.0);
                if let Some(raw_profile) = el
                    .get("profile")
                    .filter(|v| !v.is_null() && v.as_array().is_none_or(|a| !a.is_empty()))
                {
                    let pctx = IrWallProfileWriteCtx {
                        start: s,
                        end: e,
                        arc_deg,
                        slant_deg: effective_slant_deg,
                        is_curtain,
                        base_z: lvl_elev + base_offset,
                        unit_scale,
                        coord_xform,
                        rec: &rec,
                    };
                    match convert_ir_wall_profile_to_bimc(raw_profile, &pctx) {
                        Ok(loop_pts) => {
                            let mut all_loops: Vec<Vec<[f64; 2]>> = vec![loop_pts];
                            if let Some(raw_openings) = el
                                .get("profile_openings")
                                .filter(|v| !v.is_null() && v.as_array().is_none_or(|a| !a.is_empty()))
                            {
                                match convert_ir_wall_profile_openings_to_bimc(raw_openings, &pctx) {
                                    Ok(conv) => {
                                        all_loops.extend(conv.loops);
                                        if conv.had_curved {
                                            diagnostics.push(json!({
                                                "filter": "bimmux-bimcraft",
                                                "level": "info",
                                                "code": "BIMCRAFT_WALL_PROFILE_OPENING_TESSELLATED",
                                                "message": format!(
                                                    "Wall {} had curved segments in profile_openings that were tessellated to polyline vertices for BIMCraft.",
                                                    sk
                                                ),
                                                "metrics": {
                                                    "kind": "wall",
                                                    "sync_key": sk,
                                                }
                                            }));
                                        }
                                    }
                                    Err(reason) => {
                                        diagnostics.push(json!({
                                            "filter": "bimmux-bimcraft",
                                            "level": "warn",
                                            "code": "BIMCRAFT_WALL_PROFILE_UNSUPPORTED",
                                            "message": format!(
                                                "Wall {} has profile_openings that could not be written to BIMCraft: {}.",
                                                sk, reason
                                            ),
                                            "metrics": {
                                                "kind": "wall",
                                                "sync_key": sk,
                                                "reason": reason,
                                            }
                                        }));
                                    }
                                }
                            }
                            rec.insert("profile".to_string(), json!(all_loops));
                        }
                        Err(reason) => {
                            if let Some(base_prof) = rec
                                .get("profile")
                                .filter(|v| v.as_array().is_some_and(|a| !a.is_empty()))
                            {
                                if base_profile_incompatibility_reason(
                                    base_prof,
                                    arc_deg,
                                    effective_slant_deg,
                                    is_curtain,
                                    bimc_len,
                                    &rec,
                                )
                                .is_some()
                                {
                                    rec.remove("profile");
                                }
                            }
                            diagnostics.push(json!({
                                "filter": "bimmux-bimcraft",
                                "level": "warn",
                                "code": "BIMCRAFT_WALL_PROFILE_UNSUPPORTED",
                                "message": format!(
                                    "Wall {} has a profile that could not be written to BIMCraft: {}.",
                                    sk, reason
                                ),
                                "metrics": {
                                    "kind": "wall",
                                    "sync_key": sk,
                                    "reason": reason,
                                }
                            }));
                        }
                    }
                } else if let Some(base_prof) = rec
                    .get("profile")
                    .filter(|v| v.as_array().is_some_and(|a| !a.is_empty()))
                {
                    if let Some(reason) = base_profile_incompatibility_reason(
                        base_prof,
                        arc_deg,
                        effective_slant_deg,
                        is_curtain,
                        bimc_len,
                        &rec,
                    ) {
                        rec.remove("profile");
                        diagnostics.push(json!({
                            "filter": "bimmux-bimcraft",
                            "level": "warn",
                            "code": "BIMCRAFT_WALL_PROFILE_UNSUPPORTED",
                            "message": format!(
                                "Wall {} dropped inherited --base profile so BIMCraft can open the file: {}.",
                                sk, reason
                            ),
                            "metrics": {
                                "kind": "wall",
                                "sync_key": sk,
                                "reason": reason,
                            }
                        }));
                    }
                }
                if el
                    .get("extensions")
                    .and_then(|x| x.get("bimcraft_join"))
                    .and_then(Value::as_bool)
                    == Some(false)
                    || el.get("join_ends").and_then(Value::as_bool) == Some(false)
                {
                    rec.insert("join".to_string(), json!(false));
                }
                apply_ir_room_bounding_to_bimc(&mut rec, el);
                stamp_bimc_roundtrip_params(&mut rec, sk, revit_uid, el.get("parameters"));
                stamp_bimc_curtain_part_params(&mut rec, el.get("curtain"));
                let sweeps_written = write_ir_wall_sweeps_to_bimc(
                    &mut *project,
                    &mut *next_id,
                    &mut rec,
                    &guid,
                    sk,
                    type_name,
                    el,
                    unit_scale,
                    existing_id_by_guid,
                    &mut *diagnostics,
                );
                *written_count += sweeps_written;

                wall_info_by_sync_key.insert(
                    sk.to_string(),
                    (
                        id_str.clone(),
                        guid.clone(),
                        bimc_s,
                        bimc_e,
                        arc_deg,
                        loc_to_mid_ratio,
                        lvl_elev + base_offset,
                        base_offset,
                        is_curtain,
                    ),
                );
                host_guid_by_sync_key.insert(sk.to_string(), guid);
                written_elem_id_by_ir_idx.insert(ir_idx, id_str.clone());
                object_mut(&mut *project, "elements").insert(id_str, Value::Object(rec));
                *written_count += 1;
                if is_upd {
                    *updated_count += 1;
                }
            }
            "floor" | "roof" | "ceiling" => {
                // ARC-250: Extrusion roof write/round-trip (no `boundary` required).
                if kind == "roof" && el.get("extrusion").is_some_and(Value::is_object) {
                    let (lvl_guid, lvl_elev) =
                        resolve_level(level_guid_by_name, el.get("level").and_then(Value::as_str));
                    let offset_mm = el
                        .get("offset")
                        .and_then(Value::as_f64)
                        .map(|v| v * unit_scale)
                        .unwrap_or(0.0);
                    let type_name = el
                        .get("type_name")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("Generic - 300mm");
                    ensure_bimc_surface_type(
                        &mut *project,
                        "roof",
                        type_name,
                        el,
                        unit_scale,
                        ir_elem_thickness_by_type,
                        ir_sys_type_thickness,
                        base_type_thickness,
                        &mut *fallback_warned_types,
                        &mut *diagnostics,
                    );
                    let lib = object_mut(&mut *project, "library");
                    let type_guid = ensure_library_entry(lib, &mut *next_id, "type:roof", type_name);
                    let (id_str, guid, is_upd) = resolve_or_alloc_bimc_slot(
                        &mut *project,
                        &mut *next_id,
                        sk,
                        el,
                        existing_id_by_sync_key,
                        existing_id_by_guid,
                        "roof",
                    );
                    let mut rec = project
                        .get("elements")
                        .and_then(Value::as_object)
                        .and_then(|m| m.get(&id_str))
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default();
                    if let Err(reason) =
                        apply_ir_roof_extrusion_to_bimc_rec(&mut rec, el, lvl_elev, offset_mm, unit_scale)
                    {
                        diagnostics.push(json!({
                            "filter": "bimmux-bimcraft",
                            "level": "warn",
                            "code": "BIMCRAFT_ROOF_EXTRUSION_WRITE_SKIPPED",
                            "message": format!(
                                "Extrusion roof '{}' could not be written to BIMCraft: {}.",
                                sk, reason
                            ),
                            "metrics": { "kind": "roof", "sync_key": sk, "reason": reason }
                        }));
                        continue;
                    }
                    rec.insert("guid".to_string(), json!(guid));
                    rec.insert("category".to_string(), json!("roof"));
                    rec.insert("type".to_string(), json!(type_guid));
                    rec.insert("level".to_string(), json!(lvl_guid));
                    if let Some(off) = el.get("offset").and_then(Value::as_f64) {
                        rec.insert("offset".to_string(), json!(off * unit_scale));
                    }
                    apply_ir_room_bounding_to_bimc(&mut rec, el);
                    stamp_bimc_roundtrip_params(&mut rec, sk, revit_uid, el.get("parameters"));
                    host_guid_by_sync_key.insert(sk.to_string(), guid);
                    written_elem_id_by_ir_idx.insert(ir_idx, id_str.clone());
                    object_mut(&mut *project, "elements").insert(id_str, Value::Object(rec));
                    *written_count += 1;
                    if is_upd {
                        *updated_count += 1;
                    }
                    continue;
                }

                let pts = curve_loop_to_pts2(el.get("boundary"), unit_scale);
                if pts.len() < 3 {
                    continue;
                }
                let ir_openings =
                    crate::shafts::extract_ir_openings(el, unit_scale, curve_loop_to_pts2);
                let (lvl_guid, lvl_elev) =
                    resolve_level(level_guid_by_name, el.get("level").and_then(Value::as_str));
                let default_type_name = match kind {
                    "ceiling" => "Generic - 20mm",
                    "roof" => "Generic - 300mm",
                    _ => "Generic - 200mm",
                };
                let type_name = el
                    .get("type_name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(default_type_name);
                let offset_mm = el
                    .get("offset")
                    .and_then(Value::as_f64)
                    .map(|v| v * unit_scale)
                    .unwrap_or(0.0);
                let base_ref = crate::shafts::find_slab_record(
                    el,
                    sk,
                    existing_id_by_sync_key,
                    existing_id_by_guid,
                );
                let existing_rec_opt = base_ref.as_ref().and_then(|r| {
                    project
                        .get("elements")
                        .and_then(Value::as_object)
                        .and_then(|m| m.get(&r.id))
                        .and_then(Value::as_object)
                });
                let ir_roof_pts = if kind == "roof" {
                    pts.clone()
                } else {
                    Vec::new()
                };
                let write_action = write_shaft_ctx.resolve_slab_write(
                    kind,
                    el,
                    existing_rec_opt,
                    base_ref.as_ref().is_some_and(|r| r.own),
                    sk,
                    pts,
                    ir_openings,
                    lvl_elev,
                    offset_mm,
                );
                if matches!(write_action, crate::shafts::SlabWriteAction::SkipSecondarySplitPart) {
                    // The uncut slab and its live shaft already hold this part.
                    if let Some(r) = base_ref {
                        written_elem_id_by_ir_idx.insert(ir_idx, r.id);
                    }
                    continue;
                }
                let split_seed = existing_rec_opt.map(crate::shafts::seed_split_part_record);

                // Ensure slab type exists in project.types[kind] with resolved thickness.
                ensure_bimc_surface_type(
                    &mut *project,
                    kind,
                    type_name,
                    el,
                    unit_scale,
                    ir_elem_thickness_by_type,
                    ir_sys_type_thickness,
                    base_type_thickness,
                    &mut *fallback_warned_types,
                    &mut *diagnostics,
                );

                let lib = object_mut(&mut *project, "library");
                let type_guid =
                    ensure_library_entry(lib, &mut *next_id, &format!("type:{}", kind), type_name);

                let (id_str, guid, is_upd) = resolve_or_alloc_bimc_slot(
                    &mut *project,
                    &mut *next_id,
                    sk,
                    el,
                    existing_id_by_sync_key,
                    existing_id_by_guid,
                    kind,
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
                rec.insert("category".to_string(), json!(kind));
                rec.insert("type".to_string(), json!(type_guid));
                rec.insert("level".to_string(), json!(lvl_guid));
                let mut boundary_reversed = false;
                let mut preserve_base_geom = false;
                let mut bnd_for_roof: Vec<[f64; 2]> = Vec::new();
                if let crate::shafts::SlabWriteAction::WriteGeometry { boundary, openings } =
                    write_action
                {
                    let bnd_ccw = if signed_area_xy(&boundary) < 0.0 {
                        boundary_reversed = true;
                        boundary.into_iter().rev().collect::<Vec<_>>()
                    } else {
                        boundary
                    };
                    if kind == "roof" {
                        bnd_for_roof = bnd_ccw.clone();
                    }
                    rec.insert("boundary".to_string(), json!(bnd_ccw));
                    if openings.is_empty() {
                        rec.remove("openings");
                    } else {
                        rec.insert("openings".to_string(), json!(openings));
                    }
                } else {
                    preserve_base_geom = true;
                    if kind == "roof" {
                        bnd_for_roof = extract_points2_mm(rec.get("boundary"));
                    }
                }
                if kind == "ceiling" {
                    // Ceiling.offset is a required field in BIMCraft.
                    rec.insert("offset".to_string(), json!(offset_mm));
                } else if let Some(off) = el.get("offset").and_then(Value::as_f64) {
                    rec.insert("offset".to_string(), json!(off * unit_scale));
                }
                if kind == "floor" {
                    if el.get("structural").and_then(Value::as_bool) == Some(true) {
                        rec.insert("structural".to_string(), json!(true));
                    } else if el.get("structural").and_then(Value::as_bool) == Some(false) {
                        rec.remove("structural");
                    }
                }
                if kind == "roof" {
                    apply_ir_roof_slopes_to_bimc_rec(
                        &mut rec,
                        el,
                        &ir_roof_pts,
                        &bnd_for_roof,
                        boundary_reversed,
                        preserve_base_geom,
                    );
                }
                apply_ir_room_bounding_to_bimc(&mut rec, el);
                stamp_bimc_roundtrip_params(&mut rec, sk, revit_uid, el.get("parameters"));
                host_guid_by_sync_key.insert(sk.to_string(), guid);
                written_elem_id_by_ir_idx.insert(ir_idx, id_str.clone());
                object_mut(&mut *project, "elements").insert(id_str, Value::Object(rec));
                *written_count += 1;
                if is_upd {
                    *updated_count += 1;
                }
            }
            "toposolid" => {
                let (lvl_guid, lvl_elev) =
                    resolve_level(level_guid_by_name, el.get("level").and_then(Value::as_str));
                let in_file = crate::toposolid::write_toposolid_to_bimc(
                    el,
                    sk,
                    revit_uid,
                    unit_scale,
                    lvl_guid,
                    lvl_elev,
                    &mut *project,
                    &mut *next_id,
                    existing_id_by_sync_key,
                    existing_id_by_guid,
                    write_shaft_ctx,
                    curve_loop_to_pts2,
                    resolve_or_alloc_bimc_slot,
                    stamp_bimc_roundtrip_params,
                    &mut *host_guid_by_sync_key,
                    &mut *written_count,
                    &mut *updated_count,
                    &mut *diagnostics,
                );
                if in_file {
                    written_elem_id_by_ir_idx.insert(ir_idx, String::new());
                }
            }
            "stair" => {
                let (lvl_guid, lvl_elev) =
                    resolve_level(level_guid_by_name, el.get("level").and_then(Value::as_str));
                let (id_str, guid, is_upd) = resolve_or_alloc_bimc_slot(
                    &mut *project,
                    &mut *next_id,
                    sk,
                    el,
                    existing_id_by_sync_key,
                    existing_id_by_guid,
                    "stair",
                );
                let mut rec = project
                    .get("elements")
                    .and_then(Value::as_object)
                    .and_then(|m| m.get(&id_str))
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                // Remove any non-BIMCraft fields that would violate Stair's deny_unknown_fields.
                for legacy_key in [
                    "name",
                    "riser_count",
                    "tread_depth",
                    "waist_thickness",
                    "auto_railings",
                    "end",
                    "length",
                    "runs",
                ] {
                    rec.remove(legacy_key);
                }
                rec.insert("guid".to_string(), json!(guid));
                rec.insert("category".to_string(), json!("stair"));
                rec.insert("level".to_string(), json!(lvl_guid));

                // Stair type (waist / construction) in types.stair.
                let waist_mm = el
                    .get("waist_thickness")
                    .and_then(Value::as_f64)
                    .map(|v| v * unit_scale)
                    .filter(|v| v.is_finite() && *v > 0.0);
                if let Some(tn) = el
                    .get("type_name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    let st_types = object_mut(object_mut(&mut *project, "types"), "stair");
                    st_types.entry(tn.to_string()).or_insert_with(|| {
                        json!({
                            "waist": waist_mm.unwrap_or(150.0),
                            "tread_thickness": 0.0,
                            "riser_thickness": 0.0,
                            "nosing": 0.0,
                            "stringer_width": 0.0,
                            "stringer_depth": 0.0
                        })
                    });
                    let lib = object_mut(&mut *project, "library");
                    let st_guid = ensure_library_entry(lib, &mut *next_id, "type:stair", tn);
                    rec.insert("type".to_string(), json!(st_guid));
                }

                // Convert IR upward offsets back to BIMCraft's downward stair offset convention.
                let ir_base_offset = el
                    .get("base_offset")
                    .and_then(Value::as_f64)
                    .map(|v| v * unit_scale)
                    .unwrap_or(0.0);
                let bimc_base_offset = if ir_base_offset == 0.0 {
                    0.0
                } else {
                    -ir_base_offset
                };
                if bimc_base_offset != 0.0 {
                    rec.insert("base_offset".to_string(), json!(bimc_base_offset));
                } else {
                    rec.remove("base_offset");
                }
                let ir_top_offset = el
                    .get("top_offset")
                    .and_then(Value::as_f64)
                    .map(|v| v * unit_scale)
                    .unwrap_or(0.0);
                let bimc_top_offset = if ir_top_offset == 0.0 {
                    0.0
                } else {
                    -ir_top_offset
                };
                if bimc_top_offset != 0.0 {
                    rec.insert("top_offset".to_string(), json!(bimc_top_offset));
                } else {
                    rec.remove("top_offset");
                }

                let mut top_elev_opt: Option<f64> = None;
                if let Some(tl) = el.get("top_level").and_then(Value::as_str) {
                    if let Some((tlg, telev)) = level_guid_by_name.get(tl) {
                        rec.insert("top_level".to_string(), json!(tlg));
                        top_elev_opt = Some(*telev);
                    }
                } else {
                    rec.insert("top_level".to_string(), Value::Null);
                }

                let explicit_h = el
                    .get("height")
                    .and_then(Value::as_f64)
                    .map(|v| v * unit_scale)
                    .filter(|v| v.is_finite() && *v > 0.0);
                let rise = top_elev_opt
                    .map(|te| (te - bimc_top_offset) - (lvl_elev - bimc_base_offset))
                    .filter(|r| r.is_finite() && *r > 1.0)
                    .or(explicit_h)
                    .unwrap_or(3000.0);
                if top_elev_opt.is_none() {
                    rec.insert("height".to_string(), json!(rise));
                } else if let Some(h) = explicit_h {
                    rec.insert("height".to_string(), json!(h));
                }

                let width = el
                    .get("width")
                    .and_then(Value::as_f64)
                    .map(|v| v * unit_scale)
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .unwrap_or(1000.0);
                rec.insert("width".to_string(), json!(width));

                let tread = el
                    .get("tread_depth")
                    .or_else(|| el.get("tread"))
                    .and_then(Value::as_f64)
                    .map(|v| v * unit_scale)
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .unwrap_or(280.0);
                rec.insert("tread".to_string(), json!(tread));

                // Compute BIMCraft `riser` (max riser height mm) so `ceil(rise / riser - 1e-9)` equals riser_count.
                let target_rc = el
                    .get("riser_count")
                    .and_then(Value::as_u64)
                    .filter(|&n| n >= 2);
                let ext_riser = el
                    .get("extensions")
                    .and_then(|x| x.get("bimcraft_stair_riser"))
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite() && *v > 0.0);
                let riser = if let Some(er) = ext_riser {
                    let n = ((rise / er) - 1e-9).ceil() as u64;
                    if target_rc.is_none_or(|rc| rc == n) && (2..=200).contains(&n) {
                        er
                    } else if let Some(rc) = target_rc {
                        rise / (rc.clamp(2, 200) as f64)
                    } else {
                        er
                    }
                } else if let Some(rc) = target_rc {
                    if rc > 200 {
                        diagnostics.push(json!({
                            "filter": "bimmux-bimcraft",
                            "level": "warn",
                            "code": "BIMCRAFT_STAIR_RISERS_CLAMPED",
                            "message": format!("Stair '{}' has {} risers; BIMCraft allows at most 200.", sk, rc),
                            "metrics": { "sync_key": sk, "riser_count": rc }
                        }));
                    }
                    rise / (rc.clamp(2, 200) as f64)
                } else {
                    let default_r = 180.0;
                    let n = ((rise / default_r) - 1e-9).ceil() as u64;
                    if n < 2 {
                        rise / 2.0
                    } else if n > 200 {
                        rise / 200.0
                    } else {
                        default_r
                    }
                };
                rec.insert("riser".to_string(), json!(riser));

                let start_opt = read_point3_mm(el.get("start"), unit_scale).or_else(|| {
                    el.get("runs")
                        .and_then(Value::as_array)
                        .and_then(|a| a.first())
                        .and_then(|r| read_point3_mm(r.get("start"), unit_scale))
                });
                let end_opt = read_point3_mm(el.get("end"), unit_scale).or_else(|| {
                    el.get("runs")
                        .and_then(Value::as_array)
                        .and_then(|a| a.first())
                        .and_then(|r| read_point3_mm(r.get("end"), unit_scale))
                });
                if let Some(s) = start_opt {
                    rec.insert("start".to_string(), json!([s[0], s[1]]));
                    let ang = el
                        .get("angle_deg")
                        .or_else(|| el.get("angle"))
                        .and_then(Value::as_f64)
                        .filter(|v| v.is_finite())
                        .or_else(|| {
                            end_opt.map(|e| (e[1] - s[1]).atan2(e[0] - s[0]).to_degrees())
                        })
                        .unwrap_or(0.0);
                    rec.insert("angle".to_string(), json!(ang));
                } else if !rec.contains_key("start") {
                    rec.insert("start".to_string(), json!([0.0, 0.0]));
                    rec.insert("angle".to_string(), json!(0.0));
                }

                // Restore BIMCraft-native multi-run/spiral/path/sketch metadata when present.
                let has_extra = el
                    .get("extensions")
                    .and_then(|x| x.get("bimcraft_stair_extra"))
                    .and_then(Value::as_object)
                    .is_some();
                if let Some(extra) = el
                    .get("extensions")
                    .and_then(|x| x.get("bimcraft_stair_extra"))
                    .and_then(Value::as_object)
                {
                    for (k, v) in extra {
                        rec.insert(k.clone(), v.clone());
                    }
                } else if el
                    .get("runs")
                    .and_then(Value::as_array)
                    .is_some_and(|r| r.len() > 1)
                    && !rec.get("landings").and_then(Value::as_array).is_some_and(|a| !a.is_empty())
                    && !rec.get("path").and_then(Value::as_array).is_some_and(|a| !a.is_empty())
                    && !rec.get("sketch").and_then(Value::as_array).is_some_and(|a| !a.is_empty())
                {
                    diagnostics.push(json!({
                        "filter": "bimmux-bimcraft",
                        "level": "warn",
                        "code": "BIMCRAFT_STAIR_MULTI_RUN_SIMPLIFIED",
                        "message": format!(
                            "Stair '{}' has multiple runs without BIMCraft landing metadata; written as a straight flight.",
                            sk
                        ),
                        "metrics": { "sync_key": sk }
                    }));
                }
                let _ = has_extra;

                stamp_bimc_roundtrip_params(&mut rec, sk, revit_uid, el.get("parameters"));
                host_guid_by_sync_key.insert(sk.to_string(), guid);
                written_elem_id_by_ir_idx.insert(ir_idx, id_str.clone());
                object_mut(&mut *project, "elements").insert(id_str, Value::Object(rec));
                *written_count += 1;
                if is_upd {
                    *updated_count += 1;
                }
            }
            "ramp" => {
                let (lvl_guid, lvl_elev) =
                    resolve_level(level_guid_by_name, el.get("level").and_then(Value::as_str));
                let (id_str, guid, is_upd) = resolve_or_alloc_bimc_slot(
                    &mut *project,
                    &mut *next_id,
                    sk,
                    el,
                    existing_id_by_sync_key,
                    existing_id_by_guid,
                    "ramp",
                );
                let mut rec = project
                    .get("elements")
                    .and_then(Value::as_object)
                    .and_then(|m| m.get(&id_str))
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                rec.insert("guid".to_string(), json!(guid));
                crate::ramps::write_ir_ramp_to_bimc(
                    &mut rec,
                    el,
                    &mut *project,
                    level_guid_by_name,
                    &lvl_guid,
                    lvl_elev,
                    unit_scale,
                    &mut *diagnostics,
                );
                stamp_bimc_roundtrip_params(&mut rec, sk, revit_uid, el.get("parameters"));
                host_guid_by_sync_key.insert(sk.to_string(), guid);
                written_elem_id_by_ir_idx.insert(ir_idx, id_str.clone());
                object_mut(&mut *project, "elements").insert(id_str, Value::Object(rec));
                *written_count += 1;
                if is_upd {
                    *updated_count += 1;
                }
            }
            _ => {}
        }
    }
}
