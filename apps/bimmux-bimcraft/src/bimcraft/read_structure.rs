use super::family_emit::{
    attach_revit_adoption_hint, extract_component_adaptive_points, extract_component_face_host,
};
use super::family_sketch::mirror_axis_adjusted_angle_deg;
use super::helpers::{
    attach_bimc_room_bounding, get_point2, polygon_to_curve_loop, resolve_bimc_height,
    sanitize_key_token, stable_datum_slug, strip_family_prefix,
};
use super::openings::{is_plain_opening_family, resolve_opening_width_height};
use super::read::{ReadCtx, ReadElem};
use super::read_post::{attach_bimcraft_params, split_curtain_part_params, SkippedBimcElement};
use super::roofs::{compute_bimc_roof_slopes_for_read, convert_bimc_roof_extrusion_for_read};
use super::wall_profile::{convert_bimc_wall_profile, Arc2d, BimcWallProfileResult};
use super::wall_sweeps::{
    collect_bimc_wall_sweeps_for_wall, handle_standalone_wall_sweep_element,
};
use serde_json::{json, Map, Value};

pub(super) fn convert_structural_element<'a>(
    ctx: &mut ReadCtx<'_>,
    elem: ReadElem<'a>,
) -> Option<ReadElem<'a>> {
    match elem.cat {
        "level"
        | "grid"
        | "wall"
        | "wall_sweep"
        | "wallsweep"
        | "wall_reveal"
        | "wallreveal"
        | "floor"
        | "roof"
        | "ceiling"
        | "toposolid"
        | "door"
        | "window"
        | "component"
        | "column"
        | "structuralcolumn"
        | "beam"
        | "pipe"
        | "duct"
        | "cabletray"
        | "conduit" => {}
        _ => return Some(elem),
    }
    let ReadElem {
        id_str,
        el,
        cat,
        guid,
        slug,
        rt_sync_key,
        rt_unique_id,
    } = elem;
    let origin_shift = ctx.origin_shift;
    let default_level_elev = ctx.default_level_elev;
    let ReadCtx {
        root,
        source_id,
        guid_to_name,
        column_type_dims_mm,
        structural_column_type_dims_mm,
        project_door_types,
        project_door_type_by_guid,
        project_window_types,
        project_window_type_by_guid,
        levels_by_guid,
        default_level_name,
        grid_keys_by_guid,
        curtain_plans,
        walls_by_guid,
        host_sync_keys_by_guid,
        elements_out,
        referenced_families,
        referenced_project_door_types,
        referenced_project_window_types,
        face_hosted_families,
        cell_families,
        curtain_fam_to_orig,
        curtain_variants_by_orig,
        families_in,
        project_door_fam_name,
        project_window_fam_name,
        diagnostics_out,
        slab_type_thick_mm,
        model_shafts,
        skipped_elements,
        intentionally_consumed,
        ..
    } = ctx;

    match cat {
            "level" => {
                let info = &levels_by_guid[guid];
                let mut obj = Map::new();
                obj.insert("sync_key".to_string(), json!(info.sync_key));
                obj.insert("kind".to_string(), json!("level"));
                obj.insert("name".to_string(), json!(info.name));
                obj.insert("elevation".to_string(), json!(info.elevation - origin_shift[2]));
                attach_revit_adoption_hint(&mut obj, rt_unique_id.as_deref());
                obj.insert(
                    "extensions".to_string(),
                    json!({ "bimcraft_id": id_str, "bimcraft_guid": guid }),
                );
                elements_out.push(Value::Object(obj));
            }
            "grid" => {
                if let (Some(s), Some(e)) = (get_point2(el.get("start")), get_point2(el.get("end")))
                {
                    let name = el.get("name").and_then(Value::as_str).unwrap_or(id_str);
                    let sk = grid_keys_by_guid
                        .get(guid)
                        .cloned()
                        .or(rt_sync_key)
                        .unwrap_or_else(|| format!("bimcraft/grid/{}", stable_datum_slug(name)));
                    let mut obj = Map::new();
                    obj.insert("sync_key".to_string(), json!(sk));
                    obj.insert("kind".to_string(), json!("grid"));
                    obj.insert("name".to_string(), json!(name));
                    obj.insert(
                        "curve".to_string(),
                        json!({
                            "type": "line",
                            "start": [s[0] - origin_shift[0], s[1] - origin_shift[1], 0.0],
                            "end": [e[0] - origin_shift[0], e[1] - origin_shift[1], 0.0],
                        }),
                    );
                    attach_revit_adoption_hint(&mut obj, rt_unique_id.as_deref());
                    obj.insert(
                        "extensions".to_string(),
                        json!({ "bimcraft_id": id_str, "bimcraft_guid": guid }),
                    );
                    elements_out.push(Value::Object(obj));
                }
            }
            "wall" => {
                if get_point2(el.get("start")).is_some() && get_point2(el.get("end")).is_some() {
                    let winfo = &walls_by_guid[guid];
                    let (s, e) = (winfo.start, winfo.end);
                    let type_guid = el.get("type").and_then(Value::as_str).unwrap_or("");
                    let type_name = guid_to_name
                        .get(type_guid)
                        .cloned()
                        .or_else(|| (!type_guid.is_empty()).then(|| type_guid.to_string()))
                        .unwrap_or_else(|| "Generic - 200mm".to_string());
                    let top_level_info = el
                        .get("top_level")
                        .and_then(Value::as_str)
                        .and_then(|g| levels_by_guid.get(g));
                    let base_offset = el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0);
                    let top_offset = el.get("top_offset").and_then(Value::as_f64).unwrap_or(0.0);
                    let base_z = winfo.level_elev + base_offset;
                    let (height, bad_height) = resolve_bimc_height(el, base_z, levels_by_guid, 3000.0);
                    if let Some(raw_h) = bad_height {
                        let reason = format!("non-positive height ({:.3} mm)", raw_h);
                        diagnostics_out.push(json!({
                            "filter": "bimmux-bimcraft",
                            "level": "warn",
                            "code": "BIMCRAFT_NON_POSITIVE_HEIGHT",
                            "message": format!(
                                "Wall {} ({}) has non-positive height ({:.3} mm); skipped.",
                                id_str, winfo.sync_key, raw_h
                            ),
                            "metrics": {
                                "kind": "wall",
                                "sync_key": winfo.sync_key,
                                "bimcraft_id": id_str,
                                "height_mm": raw_h,
                            }
                        }));
                        skipped_elements.push(SkippedBimcElement {
                            bimcraft_id: id_str.clone(),
                            kind: "wall".to_string(),
                            sync_key: Some(winfo.sync_key.clone()),
                            reason,
                        });
                        return None;
                    }
                    let z = base_z - origin_shift[2];

                    let mut obj = Map::new();
                    obj.insert("sync_key".to_string(), json!(winfo.sync_key));
                    obj.insert("kind".to_string(), json!("wall"));
                    obj.insert("name".to_string(), json!(format!("Wall {}", id_str)));
                    obj.insert("level".to_string(), json!(winfo.level_name));
                    if let Some(tl) = top_level_info {
                        obj.insert("top_level".to_string(), json!(tl.name));
                    }
                    obj.insert("top_offset".to_string(), json!(top_offset));
                    obj.insert("height".to_string(), json!(height));
                    obj.insert("base_offset".to_string(), json!(base_offset));
                    obj.insert("top_offset".to_string(), json!(top_offset));
                    obj.insert("type_name".to_string(), json!(type_name));
                    let bimc_join = el.get("join").and_then(Value::as_bool).unwrap_or(true);
                    let is_panel_wall = el.get("panel_of").is_some_and(|v| !v.is_null());
                    if bimc_join && !is_panel_wall && !curtain_plans.contains_key(guid) {
                        obj.insert("join_ends".to_string(), json!(true));
                    }
                    attach_bimc_room_bounding(&mut obj, el);
                    let arc_opt = Arc2d::from_start_end_turn(s, e, winfo.arc_deg);
                    if let Some(arc) = arc_opt {
                        let m = arc.mid();
                        obj.insert(
                            "curve".to_string(),
                            json!({
                                "type": "arc",
                                "start": [s[0] - origin_shift[0], s[1] - origin_shift[1], z],
                                "mid": [m[0] - origin_shift[0], m[1] - origin_shift[1], z],
                                "end": [e[0] - origin_shift[0], e[1] - origin_shift[1], z],
                            }),
                        );
                    } else {
                        obj.insert(
                            "curve".to_string(),
                            json!({
                                "type": "line",
                                "start": [s[0] - origin_shift[0], s[1] - origin_shift[1], z],
                                "end": [e[0] - origin_shift[0], e[1] - origin_shift[1], z],
                            }),
                        );
                    }

                    match convert_bimc_wall_profile(el, s, e, winfo.arc_deg, base_z, origin_shift) {
                        BimcWallProfileResult::None => {}
                        BimcWallProfileResult::Loops { outer, openings } => {
                            obj.insert("profile".to_string(), Value::Array(outer));
                            if !openings.is_empty() {
                                obj.insert(
                                    "profile_openings".to_string(),
                                    Value::Array(openings.into_iter().map(Value::Array).collect()),
                                );
                            }
                        }
                        BimcWallProfileResult::Unsupported { reason, loop_count } => {
                            let mut metrics = json!({
                                "kind": "wall",
                                "sync_key": winfo.sync_key,
                                "bimcraft_id": id_str,
                                "reason": reason,
                            });
                            if let Some(lc) = loop_count {
                                metrics["loop_count"] = json!(lc);
                            }
                            diagnostics_out.push(json!({
                                "filter": "bimmux-bimcraft",
                                "level": "warn",
                                "code": "BIMCRAFT_WALL_PROFILE_UNSUPPORTED",
                                "message": format!(
                                    "Wall {} ({}) has an unsupported profile that could not be exported: {}.",
                                    id_str, winfo.sync_key, reason
                                ),
                                "metrics": metrics
                            }));
                        }
                    }

                    let wall_slant = el
                        .get("slant")
                        .and_then(Value::as_f64)
                        .filter(|v| v.is_finite())
                        .unwrap_or(0.0);
                    let wall_sweeps = collect_bimc_wall_sweeps_for_wall(
                        root,
                        el,
                        id_str,
                        guid,
                        &winfo.sync_key,
                        &type_name,
                        winfo.arc_deg,
                        wall_slant,
                        guid_to_name,
                        diagnostics_out,
                    );
                    if !wall_sweeps.is_empty() {
                        obj.insert("sweeps".to_string(), Value::Array(wall_sweeps));
                    }

                    if let Some(plan) = curtain_plans.get(guid) {
                        obj.insert("curtain".to_string(), plan.spec.clone());
                        if !plan.notes.is_empty() {
                            diagnostics_out.push(json!({
                                "filter": "bimmux-bimcraft",
                                "level": "warn",
                                "code": "BIMCRAFT_CURTAIN_SIMPLIFIED",
                                "message": format!("Curtain wall {}: {}.", id_str, plan.notes.join("; ")),
                                "metrics": { "bimcraft_id": id_str, "notes": plan.notes }
                            }));
                        }
                    }

                    attach_bimcraft_params(&mut obj, el, guid_to_name);
                    split_curtain_part_params(&mut obj, root);
                    attach_revit_adoption_hint(&mut obj, rt_unique_id.as_deref());
                    let mut wall_ext = json!({ "bimcraft_id": id_str, "bimcraft_guid": guid });
                    if let Some(sl) = el
                        .get("slant")
                        .and_then(Value::as_f64)
                        .filter(|s| s.is_finite() && s.abs() > 1e-6)
                    {
                        wall_ext["bimcraft_slant"] = json!(sl);
                    }
                    if !bimc_join {
                        wall_ext["bimcraft_join"] = json!(false);
                    }
                    if let Some(edits) = obj
                        .get("curtain")
                        .and_then(|spec| crate::curtain_source::wall_edits(root, el, spec))
                    {
                        wall_ext[crate::curtain_source::WALL_KEY] = edits;
                    }
                    obj.insert("extensions".to_string(), wall_ext);
                    elements_out.push(Value::Object(obj));
                }
            }
            "wall_sweep" | "wallsweep" | "wall_reveal" | "wallreveal" => {
                if let Some(reason) = handle_standalone_wall_sweep_element(
                    root,
                    id_str,
                    el,
                    guid,
                    walls_by_guid,
                    diagnostics_out,
                ) {
                    skipped_elements.push(SkippedBimcElement {
                        bimcraft_id: id_str.to_string(),
                        kind: cat.to_string(),
                        sync_key: None,
                        reason,
                    });
                } else {
                    *intentionally_consumed = true;
                }
            }
            "floor" | "roof" | "ceiling" => {
                let lvl_guid = el.get("level").and_then(Value::as_str).unwrap_or("");
                let (lvl_name, lvl_elev) = levels_by_guid
                    .get(lvl_guid)
                    .map(|l| (l.name.clone(), l.elevation))
                    .unwrap_or_else(|| (default_level_name.clone(), default_level_elev));
                let offset = el.get("offset").and_then(Value::as_f64).unwrap_or(0.0);
                let z = lvl_elev + offset - origin_shift[2];
                let type_guid = el.get("type").and_then(Value::as_str).unwrap_or("");
                let type_name = guid_to_name
                    .get(type_guid)
                    .cloned()
                    .unwrap_or_else(|| {
                        if !type_guid.is_empty() {
                            type_guid.to_string()
                        } else {
                            format!("Generic - {}", cat)
                        }
                    });
                let sk = rt_sync_key.unwrap_or_else(|| format!("bimcraft/{}/{}", cat, slug));
                let slab_thick = crate::shafts::resolve_bimc_slab_thickness(
                    slab_type_thick_mm,
                    guid_to_name,
                    cat,
                    type_guid,
                );

                // ARC-250: Extrusion roofs are converted cleanly into IR `roof` elements with
                // `extrusion` (never silently dropped or misclassified as unsupported slopes).
                if cat == "roof" && el.get("extrusion").is_some_and(|v| !v.is_null()) {
                    match convert_bimc_roof_extrusion_for_read(el, lvl_elev, offset, origin_shift) {
                        Ok(ir_extrusion) => {
                            let mut obj = Map::new();
                            obj.insert("sync_key".to_string(), json!(sk));
                            obj.insert("kind".to_string(), json!("roof"));
                            obj.insert("name".to_string(), json!(format!("roof {}", id_str)));
                            obj.insert("level".to_string(), json!(lvl_name));
                            obj.insert("offset".to_string(), json!(offset));
                            obj.insert("type_name".to_string(), json!(type_name));
                            if slab_thick.is_finite() && slab_thick > 0.0 {
                                obj.insert("thickness_mm".to_string(), json!(slab_thick));
                            }
                            obj.insert("extrusion".to_string(), ir_extrusion);
                            attach_bimc_room_bounding(&mut obj, el);
                            attach_bimcraft_params(&mut obj, el, guid_to_name);
                            attach_revit_adoption_hint(&mut obj, rt_unique_id.as_deref());
                            obj.insert(
                                "extensions".to_string(),
                                json!({ "bimcraft_id": id_str, "bimcraft_guid": guid }),
                            );
                            elements_out.push(Value::Object(obj));
                        }
                        Err(reason) => {
                            skipped_elements.push(SkippedBimcElement {
                                bimcraft_id: id_str.clone(),
                                kind: "roof".to_string(),
                                sync_key: Some(sk),
                                reason: format!("invalid extrusion roof geometry ({reason})"),
                            });
                        }
                    }
                    return None;
                }

                let pts: Vec<[f64; 2]> = el
                    .get("boundary")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|p| get_point2(Some(p)))
                            .map(|p| [p[0] - origin_shift[0], p[1] - origin_shift[1]])
                            .collect()
                    })
                    .unwrap_or_default();
                let existing_openings: Vec<Vec<[f64; 2]>> = el
                    .get("openings")
                    .and_then(Value::as_array)
                    .map(|openings| {
                        openings
                            .iter()
                            .filter_map(Value::as_array)
                            .map(|a| {
                                a.iter()
                                    .filter_map(|p| get_point2(Some(p)))
                                    .map(|p| [p[0] - origin_shift[0], p[1] - origin_shift[1]])
                                    .collect::<Vec<[f64; 2]>>()
                            })
                            .filter(|r| r.len() >= 3)
                            .collect()
                    })
                    .unwrap_or_default();
                let slab_z = crate::shafts::slab_z_spec_from_bimc(
                    cat,
                    el,
                    lvl_elev,
                    offset,
                    slab_thick,
                    &pts,
                    [origin_shift[0], origin_shift[1]],
                );
                let raw_pts_for_roof = if cat == "roof" {
                    pts.clone()
                } else {
                    Vec::new()
                };
                let cut_result =
                    crate::shafts::cut_slab_by_shafts(&pts, &existing_openings, slab_z, model_shafts);
                let removed_by_shaft = matches!(
                    &cut_result,
                    crate::shafts::SlabCutResult::Cut { parts, .. } if parts.is_empty()
                );
                let (parts_to_emit, shaft_guids): (Vec<crate::shafts::CutSlabPart>, Vec<String>) =
                    match cut_result {
                        crate::shafts::SlabCutResult::Unchanged => (
                            vec![crate::shafts::CutSlabPart {
                                boundary: pts,
                                openings: existing_openings,
                            }],
                            Vec::new(),
                        ),
                        crate::shafts::SlabCutResult::Cut {
                            parts,
                            shaft_guids,
                            had_touching_loops,
                        } => {
                            crate::shafts::push_shaft_cut_diagnostics(
                                &mut *diagnostics_out,
                                cat,
                                id_str,
                                &sk,
                                parts.len(),
                                had_touching_loops,
                                &shaft_guids,
                            );
                            (parts, shaft_guids)
                        }
                    };
                let mut emitted_any_part = false;
                let split_count = parts_to_emit.len();
                for (part_idx, part) in parts_to_emit.into_iter().enumerate() {
                    if let Some(loop_curves) = polygon_to_curve_loop(&part.boundary, z) {
                        emitted_any_part = true;
                        let part_sk = if part_idx == 0 {
                            sk.clone()
                        } else {
                            format!("{}/part_{}", sk, part_idx + 1)
                        };
                        let mut obj = Map::new();
                        obj.insert("sync_key".to_string(), json!(part_sk));
                        obj.insert("kind".to_string(), json!(cat));
                        obj.insert("name".to_string(), json!(format!("{} {}", cat, id_str)));
                        obj.insert("level".to_string(), json!(lvl_name));
                        obj.insert("offset".to_string(), json!(offset));
                        obj.insert("type_name".to_string(), json!(type_name));
                        obj.insert("boundary".to_string(), Value::Array(loop_curves));
                        if cat == "floor" {
                            let is_structural = el
                                .get("structural")
                                .and_then(Value::as_bool)
                                .unwrap_or(false);
                            obj.insert("structural".to_string(), json!(is_structural));
                        }
                        attach_bimc_room_bounding(&mut obj, el);
                        if cat == "roof" {
                            let roof_slopes = compute_bimc_roof_slopes_for_read(
                                el,
                                &raw_pts_for_roof,
                                &part.boundary,
                            );
                            if let Some(slope) = roof_slopes.slope_deg {
                                obj.insert("slope_deg".to_string(), json!(slope));
                            }
                            if let Some(edge_slopes) = roof_slopes.edge_slopes {
                                obj.insert("edge_slopes".to_string(), Value::Array(edge_slopes));
                            }
                            if part_idx == 0 {
                                for reason in roof_slopes.unsupported_reasons {
                                    diagnostics_out.push(json!({
                                        "filter": "bimmux-bimcraft",
                                        "level": "warn",
                                        "code": "BIMCRAFT_ROOF_SLOPE_UNSUPPORTED",
                                        "sync_key": part_sk,
                                        "reason": reason,
                                        "message": format!(
                                            "Roof '{}' uses unsupported slope feature ({}); boundary edge_slopes alone cannot fully represent it.",
                                            part_sk, reason
                                        ),
                                        "metrics": {
                                            "kind": "roof",
                                            "sync_key": part_sk,
                                            "reason": reason,
                                        }
                                    }));
                                }
                            }
                        }
                        let mut out_ops = Vec::new();
                        for opts in &part.openings {
                            if let Some(op_loop) = polygon_to_curve_loop(opts, z) {
                                out_ops.push(Value::Array(op_loop));
                            }
                        }
                        if !out_ops.is_empty() {
                            obj.insert("openings".to_string(), Value::Array(out_ops));
                        }
                        attach_bimcraft_params(&mut obj, el, guid_to_name);
                        if part_idx == 0 {
                            attach_revit_adoption_hint(&mut obj, rt_unique_id.as_deref());
                        }
                        let mut ext = json!({ "bimcraft_id": id_str, "bimcraft_guid": guid });
                        if cat == "roof" {
                            if let Some(ov) = el
                                .get("overhang")
                                .and_then(Value::as_f64)
                                .filter(|v| v.is_finite() && v.abs() > 1e-6)
                            {
                                ext["bimcraft_roof_overhang"] = json!(ov);
                            }
                            if el.get("gable").and_then(Value::as_bool) == Some(true) {
                                ext["bimcraft_roof_gable"] = json!(true);
                            }
                            if let Some(gs) = el
                                .get("gables")
                                .and_then(Value::as_array)
                                .filter(|a| !a.is_empty())
                            {
                                ext["bimcraft_roof_gables"] = Value::Array(gs.clone());
                            }
                            if let Some(sls) = el
                                .get("slopes")
                                .and_then(Value::as_array)
                                .filter(|a| !a.is_empty())
                            {
                                ext["bimcraft_roof_slopes"] = Value::Array(sls.clone());
                            }
                            if let Some(cs) = el
                                .get("courtyards")
                                .and_then(Value::as_array)
                                .filter(|a| !a.is_empty())
                            {
                                let shifted: Vec<Value> = cs
                                    .iter()
                                    .filter_map(Value::as_array)
                                    .map(|ring| {
                                        Value::Array(
                                            ring.iter()
                                                .filter_map(|p| get_point2(Some(p)))
                                                .map(|p| {
                                                    json!([
                                                        p[0] - origin_shift[0],
                                                        p[1] - origin_shift[1]
                                                    ])
                                                })
                                                .collect(),
                                        )
                                    })
                                    .collect();
                                if !shifted.is_empty() {
                                    ext["bimcraft_roof_courtyards"] = Value::Array(shifted);
                                }
                            }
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
                if !emitted_any_part {
                    if removed_by_shaft {
                        *intentionally_consumed = true;
                    } else {
                        if cat == "roof" {
                            let roof_slopes =
                                compute_bimc_roof_slopes_for_read(el, &raw_pts_for_roof, &[]);
                            for reason in roof_slopes.unsupported_reasons {
                                diagnostics_out.push(json!({
                                    "filter": "bimmux-bimcraft",
                                    "level": "warn",
                                    "code": "BIMCRAFT_ROOF_SLOPE_UNSUPPORTED",
                                    "sync_key": sk,
                                    "reason": reason,
                                    "message": format!(
                                        "Roof '{}' uses unsupported slope feature ({}); boundary edge_slopes alone cannot fully represent it.",
                                        sk, reason
                                    ),
                                    "metrics": {
                                        "kind": "roof",
                                        "sync_key": sk,
                                        "reason": reason,
                                    }
                                }));
                            }
                        }
                        skipped_elements.push(SkippedBimcElement {
                            bimcraft_id: id_str.clone(),
                            kind: cat.to_string(),
                            sync_key: Some(sk),
                            reason: "missing or degenerate boundary polygon (< 3 valid vertices)"
                                .to_string(),
                        });
                    }
                }
            }
            "toposolid" => {
                let lvl_guid = el.get("level").and_then(Value::as_str).unwrap_or("");
                let (lvl_name, lvl_elev) = levels_by_guid
                    .get(lvl_guid)
                    .map(|l| (l.name.clone(), l.elevation))
                    .unwrap_or_else(|| (default_level_name.clone(), default_level_elev));
                crate::toposolid::read_toposolid(
                    crate::toposolid::ReadToposolidCtx {
                        root,
                        id_str,
                        guid,
                        slug,
                        el,
                        lvl_name: &lvl_name,
                        lvl_elev,
                        origin_shift,
                        rt_sync_key,
                        rt_unique_id,
                        guid_to_name,
                        slab_type_thick_mm,
                        model_shafts,
                        polygon_to_curve_loop,
                        attach_params: attach_bimcraft_params,
                        attach_adoption_hint: attach_revit_adoption_hint,
                    },
                    &mut *elements_out,
                    &mut *diagnostics_out,
                );
            }
            "door" | "window" => {
                let host_guid = el.get("host").and_then(Value::as_str).unwrap_or("");
                let cell_ref = el.get("cell").and_then(|c| {
                    Some((c.get("column")?.as_i64()?, c.get("row")?.as_i64()?))
                });
                let cell = cell_ref.and_then(|(c, r)| curtain_plans.get(host_guid)?.cell(c, r));
                if let (Some((c, r)), None) = (cell_ref, cell) {
                    diagnostics_out.push(json!({
                        "filter": "bimmux-bimcraft",
                        "level": "warn",
                        "code": "BIMCRAFT_CURTAIN_CELL_NOT_FOUND",
                        "message": format!("Skipped {} {}: its curtain wall has no cell column {}, row {}.", cat, id_str, c, r),
                        "metrics": { "bimcraft_id": id_str, "column": c, "row": r }
                    }));
                    skipped_elements.push(SkippedBimcElement {
                        bimcraft_id: id_str.clone(),
                        kind: cat.to_string(),
                        sync_key: rt_sync_key,
                        reason: format!("curtain wall has no cell at column {c}, row {r}"),
                    });
                    return None;
                }
                if let Some(wall) = walls_by_guid.get(host_guid) {
                    let (px, py, ux, uy) =
                        if let Some(arc) = Arc2d::from_start_end_turn(wall.start, wall.end, wall.arc_deg) {
                            let offset = cell
                                .map(|c| c.left + c.width * 0.5)
                                .or_else(|| {
                                    el.get("offset")
                                        .and_then(Value::as_f64)
                                        .map(|o| o * wall.loc_to_mid_ratio)
                                })
                                .unwrap_or(arc.arc_length() * 0.5);
                            let (pt, tang) = arc.point_and_tangent_at_offset(offset);
                            (
                                pt[0] - origin_shift[0],
                                pt[1] - origin_shift[1],
                                tang[0],
                                tang[1],
                            )
                        } else {
                            let dx = wall.end[0] - wall.start[0];
                            let dy = wall.end[1] - wall.start[1];
                            let len = dx.hypot(dy).max(1e-6);
                            let ux = dx / len;
                            let uy = dy / len;
                            let offset = cell
                                .map(|c| c.left + c.width * 0.5)
                                .or_else(|| el.get("offset").and_then(Value::as_f64))
                                .unwrap_or(len * 0.5);
                            (
                                wall.start[0] + ux * offset - origin_shift[0],
                                wall.start[1] + uy * offset - origin_shift[1],
                                ux,
                                uy,
                            )
                        };
                    let fam_guid = el.get("family").and_then(Value::as_str).unwrap_or("");
                    let type_guid = el.get("type").and_then(Value::as_str).unwrap_or("");
                    let explicit_fam_name = if !fam_guid.is_empty() {
                        guid_to_name.get(fam_guid).cloned().or_else(|| {
                            families_in
                                .and_then(|f| f.contains_key(fam_guid).then(|| fam_guid.to_string()))
                        })
                    } else {
                        None
                    };
                    let raw_type = guid_to_name
                        .get(type_guid)
                        .cloned()
                        .or_else(|| {
                            if cat == "door" {
                                project_door_type_by_guid.get(type_guid).cloned()
                            } else {
                                project_window_type_by_guid.get(type_guid).cloned()
                            }
                        })
                        .or_else(|| (!type_guid.is_empty()).then(|| type_guid.to_string()))
                        .unwrap_or_else(|| "Default".to_string());

                    let proj_opening = if explicit_fam_name.is_none() && cell.is_none() {
                        let map = if cat == "door" {
                            &project_door_types
                        } else {
                            &project_window_types
                        };
                        map.get(&raw_type).map(|spec| (raw_type.clone(), spec))
                    } else {
                        None
                    };

                    let sill = cell
                        .map(|c| c.bottom)
                        .or_else(|| el.get("sill").and_then(Value::as_f64))
                        .or_else(|| proj_opening.as_ref().and_then(|(_, spec)| spec.sill_mm))
                        .unwrap_or(0.0);
                    let sill_above_level = wall.base_offset + sill;
                    let pz = wall.level_elev + sill_above_level - origin_shift[2];

                    let (fam_name, type_name, is_project_opening) =
                        if let Some((ref pt_name, _)) = proj_opening {
                            let synth_fam = if cat == "door" {
                                referenced_project_door_types.insert(pt_name.clone());
                                project_door_fam_name.clone()
                            } else {
                                referenced_project_window_types.insert(pt_name.clone());
                                project_window_fam_name.clone()
                            };
                            (synth_fam, pt_name.clone(), true)
                        } else {
                            let fname = explicit_fam_name.unwrap_or_else(|| {
                                if cat == "door" {
                                    "Single Door".to_string()
                                } else {
                                    "Fixed Window".to_string()
                                }
                            });
                            let tname = strip_family_prefix(&fname, &raw_type).to_string();
                            (fname, tname, false)
                        };

                    // ARC-135: a door/window family without forms in a plain straight wall is a plain opening.
                    let is_plain_straight_wall = !is_project_opening
                        && cell.is_none()
                        && !curtain_plans.contains_key(host_guid)
                        && Arc2d::from_start_end_turn(wall.start, wall.end, wall.arc_deg).is_none();
                    if is_plain_straight_wall {
                        if let Some(fam_val) = families_in.and_then(|f| f.get(&fam_name)) {
                            if is_plain_opening_family(fam_val) {
                                if let Some((width, height)) = resolve_opening_width_height(
                                    fam_val,
                                    &fam_name,
                                    &raw_type,
                                    &type_name,
                                    el,
                                    guid_to_name,
                                ) {
                                    let hw = width * 0.5;
                                    let p0 = [px - ux * hw, py - uy * hw, pz];
                                    let p1 = [px + ux * hw, py + uy * hw, pz];
                                    let p2 = [px + ux * hw, py + uy * hw, pz + height];
                                    let p3 = [px - ux * hw, py - uy * hw, pz + height];
                                    let boundary = json!([
                                        { "type": "line", "start": p0, "end": p1 },
                                        { "type": "line", "start": p1, "end": p2 },
                                        { "type": "line", "start": p2, "end": p3 },
                                        { "type": "line", "start": p3, "end": p0 },
                                    ]);
                                    let sk = rt_sync_key
                                        .unwrap_or_else(|| format!("bimcraft/opening/{}", slug));
                                    let mut obj = Map::new();
                                    obj.insert("sync_key".to_string(), json!(sk));
                                    obj.insert("kind".to_string(), json!("opening"));
                                    obj.insert(
                                        "name".to_string(),
                                        json!(format!("{} {}", fam_name, type_name)),
                                    );
                                    obj.insert("host_sync_key".to_string(), json!(wall.sync_key));
                                    obj.insert("boundary".to_string(), boundary);
                                    attach_bimcraft_params(&mut obj, el, guid_to_name);
                                    attach_revit_adoption_hint(&mut obj, rt_unique_id.as_deref());
                                    let mut open_ext = json!({
                                        "bimcraft_id": id_str,
                                        "bimcraft_guid": guid,
                                        "bimcraft_category": cat,
                                        "bimcraft_family": fam_name,
                                        "bimcraft_type": type_name
                                    });
                                    if el.get("flip_facing").and_then(Value::as_bool) == Some(true)
                                    {
                                        open_ext["bimcraft_flip_facing"] = json!(true);
                                    }
                                    if el.get("flip_hand").and_then(Value::as_bool) == Some(true) {
                                        open_ext["bimcraft_flip_hand"] = json!(true);
                                    }
                                    if el.get("slanted").and_then(Value::as_bool) == Some(true) {
                                        open_ext["bimcraft_slanted"] = json!(true);
                                    }
                                    obj.insert("extensions".to_string(), open_ext);
                                    elements_out.push(Value::Object(obj));
                                    return None;
                                }
                            }
                        }
                    }

                    let orig_cell_fam_type = cell
                        .is_some()
                        .then(|| (fam_name.clone(), type_name.clone()));
                    let (fam_name, type_name) = match (cell, curtain_plans.get(host_guid)) {
                        (Some(c), Some(plan)) => {
                            let fam_val = families_in.and_then(|f| f.get(&fam_name));
                            let (cw_fam, cw_ty) = cell_families.add(
                                &fam_name,
                                fam_val,
                                &type_name,
                                &c,
                                plan.thickness,
                            );
                            curtain_fam_to_orig.insert(cw_fam.clone(), fam_name.clone());
                            curtain_variants_by_orig
                                .entry(fam_name.clone())
                                .or_default()
                                .insert(cw_fam.clone());
                            (cw_fam, cw_ty)
                        }
                        _ => {
                            if !is_project_opening {
                                referenced_families.insert(fam_name.clone());
                            }
                            (fam_name, type_name)
                        }
                    };
                    let fam_ref = format!("{}/{}", source_id, sanitize_key_token(&fam_name));

                    let flip_facing = el.get("flip_facing").and_then(Value::as_bool).unwrap_or(false);
                    let flip_hand = el.get("flip_hand").and_then(Value::as_bool).unwrap_or(false);
                    let is_mirrored = el.get("mirrored").and_then(Value::as_bool).unwrap_or(false);
                    // Right-handed vs mirrored convention for hosted doors/windows (ARC-248):
                    //   - Wall direction u = (ux, uy), exterior normal n = (-uy, ux), with u x n = +Z.
                    //   - `facing = [-uy * f_sign, ux * f_sign, 0.0]`.
                    //   - For unmirrored openings (`mirrored == false`), emit the right-handed `hand`
                    //     aligned with `facing`: `hand = [facing_y, -facing_x, 0.0]` (`hand x facing = +Z`)
                    //     so Revit places the instance unmirrored (`Mirrored == false`, never calling an
                    //     unbalanced `flipHand()`).
                    //   - When explicit `mirrored == true` is set, negate `hand` to `[-facing_y, facing_x, 0.0]`
                    //     (`hand x facing = -Z`) and emit `mirrored: true` so Revit mirrors the instance.
                    //   - BIMCraft hinge/swing side (`flip_hand`) is preserved in `extensions.hinge_side`
                    //     ("start" / "end") and `extensions.bimcraft_flip_hand` for lossless round-trip.
                    let f_sign = if flip_facing { -1.0 } else { 1.0 };
                    let facing_x = -uy * f_sign;
                    let facing_y = ux * f_sign;
                    let (hand_x, hand_y) = if is_mirrored {
                        (-facing_y, facing_x)
                    } else {
                        (facing_y, -facing_x)
                    };
                    let sk = rt_sync_key.unwrap_or_else(|| format!("bimcraft/{}/{}", cat, slug));

                    let mut obj = Map::new();
                    obj.insert("sync_key".to_string(), json!(sk));
                    obj.insert("kind".to_string(), json!("family_instance"));
                    obj.insert("name".to_string(), json!(format!("{} {}", fam_name, type_name)));
                    obj.insert("family_ref".to_string(), json!(fam_ref));
                    obj.insert("type_ref".to_string(), json!(type_name));
                    obj.insert("family_name".to_string(), json!(fam_name));
                    obj.insert("type_name".to_string(), json!(type_name));
                    obj.insert("level".to_string(), json!(wall.level_name));
                    obj.insert("host_sync_key".to_string(), json!(wall.sync_key));
                    obj.insert("location".to_string(), json!([px, py, pz]));
                    if let Some(c) = cell {
                        obj.insert("cell".to_string(), json!({ "column": c.column, "row": c.row }));
                    } else {
                        obj.insert("sill_height".to_string(), json!(sill_above_level));
                    }
                    obj.insert("facing".to_string(), json!([facing_x, facing_y, 0.0]));
                    obj.insert("hand".to_string(), json!([hand_x, hand_y, 0.0]));
                    if is_mirrored {
                        obj.insert("mirrored".to_string(), json!(true));
                    }
                    attach_bimcraft_params(&mut obj, el, guid_to_name);
                    attach_revit_adoption_hint(&mut obj, rt_unique_id.as_deref());
                    let mut op_ext = json!({
                        "bimcraft_id": id_str,
                        "bimcraft_guid": guid,
                        "bimcraft_category": cat,
                        "hinge_side": if flip_hand { "end" } else { "start" },
                        "bimcraft_flip_hand": flip_hand
                    });
                    if is_project_opening {
                        op_ext["bimcraft_project_type"] = json!(true);
                        if let Some(op_s) = proj_opening
                            .as_ref()
                            .and_then(|(_, spec)| spec.operation.as_deref())
                        {
                            op_ext["bimcraft_operation"] = json!(op_s);
                        }
                    }
                    if let Some((orig_fam, orig_ty)) = orig_cell_fam_type {
                        op_ext["bimcraft_family"] = json!(orig_fam);
                        op_ext["bimcraft_type"] = json!(orig_ty);
                    }
                    if el.get("slanted").and_then(Value::as_bool) == Some(true) {
                        op_ext["bimcraft_slanted"] = json!(true);
                    }
                    obj.insert("extensions".to_string(), op_ext);
                    elements_out.push(Value::Object(obj));
                }
            }
            "component" => {
                let adaptive_pts = extract_component_adaptive_points(el, origin_shift);
                let at_opt = get_point2(el.get("at"));
                if at_opt.is_some() || !adaptive_pts.is_empty() {
                    let lvl_guid = el.get("level").and_then(Value::as_str).unwrap_or("");
                    let (lvl_name, lvl_elev) = levels_by_guid
                        .get(lvl_guid)
                        .map(|l| (l.name.clone(), l.elevation))
                        .unwrap_or_else(|| (default_level_name.clone(), default_level_elev));
                    let offset = el.get("offset").and_then(Value::as_f64).unwrap_or(0.0);
                    let angle = el.get("angle").and_then(Value::as_f64).unwrap_or(0.0);

                    let fam_guid = el.get("family").and_then(Value::as_str).unwrap_or("");
                    let type_guid = el.get("type").and_then(Value::as_str).unwrap_or("");
                    let fam_name = guid_to_name
                        .get(fam_guid)
                        .cloned()
                        .or_else(|| el.get("family").and_then(Value::as_str).filter(|s| !s.contains('-')).map(str::to_string))
                        .unwrap_or_else(|| "GenericComponent".to_string());
                    let raw_type = guid_to_name
                        .get(type_guid)
                        .cloned()
                        .or_else(|| el.get("type").and_then(Value::as_str).filter(|s| !s.contains('-')).map(str::to_string))
                        .unwrap_or_else(|| "Default".to_string());
                    let type_name = strip_family_prefix(&fam_name, &raw_type).to_string();
                    let fam_ref = format!("{}/{}", source_id, sanitize_key_token(&fam_name));
                    referenced_families.insert(fam_name.clone());

                    let sk = rt_sync_key.unwrap_or_else(|| format!("bimcraft/comp/{}", slug));
                    let mut obj = Map::new();
                    obj.insert("sync_key".to_string(), json!(sk));
                    obj.insert("kind".to_string(), json!("family_instance"));
                    obj.insert("name".to_string(), json!(format!("{} {}", fam_name, type_name)));
                    obj.insert("family_ref".to_string(), json!(fam_ref));
                    obj.insert("type_ref".to_string(), json!(type_name));
                    obj.insert("family_name".to_string(), json!(fam_name));
                    obj.insert("type_name".to_string(), json!(type_name));
                    obj.insert("level".to_string(), json!(lvl_name));

                    // HostRef::Face support (`host: { host: { face: { element, face } }, uv, offset }` or direct `{ face: ... }`)
                    let resolved_face_host = extract_component_face_host(el).and_then(
                        |(host_guid, face_role, uv, host_offset)| {
                            host_sync_keys_by_guid
                                .get(&host_guid)
                                .cloned()
                                .map(|host_sk| (host_sk, face_role, uv, host_offset))
                        },
                    );
                    let is_mirrored = el.get("mirrored").and_then(Value::as_bool).unwrap_or(false);

                    if !adaptive_pts.is_empty() {
                        obj.insert("adaptive_points".to_string(), json!(adaptive_pts));
                    } else if let Some(at) = at_opt {
                        obj.insert(
                            "location".to_string(),
                            json!([
                                at[0] - origin_shift[0],
                                at[1] - origin_shift[1],
                                lvl_elev + offset - origin_shift[2]
                            ]),
                        );
                        // Unhosted BIMCraft components with `mirrored: true` reflect across local Y
                        // (`Rot(angle) * MirrorY`), whereas IR / bimmux-geom / Revit mirror across
                        // local X (`Rot(rotation_deg) * MirrorX`). Shift by 180 deg so both match:
                        // `Rot(angle) * MirrorY == Rot(angle + 180 deg) * MirrorX`.
                        let ir_rot = if resolved_face_host.is_none() {
                            mirror_axis_adjusted_angle_deg(angle, is_mirrored)
                        } else {
                            angle
                        };
                        obj.insert("rotation_deg".to_string(), json!(ir_rot));
                    }

                    if let Some((host_sk, face_role, uv, host_offset)) = resolved_face_host {
                        face_hosted_families.insert(fam_name.clone());
                        obj.insert("host_sync_key".to_string(), json!(host_sk));
                        let mut hf = Map::new();
                        hf.insert("face".to_string(), json!(face_role));
                        if let Some(uv_arr) = uv {
                            hf.insert("uv".to_string(), json!(uv_arr));
                        }
                        if host_offset.abs() > 1e-6 {
                            hf.insert("offset".to_string(), json!(host_offset));
                        }
                        obj.insert("host_face".to_string(), Value::Object(hf));
                    }

                    if is_mirrored {
                        obj.insert("mirrored".to_string(), json!(true));
                    }
                    attach_bimcraft_params(&mut obj, el, guid_to_name);
                    attach_revit_adoption_hint(&mut obj, rt_unique_id.as_deref());
                    obj.insert(
                        "extensions".to_string(),
                        json!({ "bimcraft_id": id_str, "bimcraft_guid": guid, "bimcraft_category": "component" }),
                    );
                    elements_out.push(Value::Object(obj));
                }
            }
            "column" | "structuralcolumn" => {
                if let Some(at) = get_point2(el.get("at")) {
                    let lvl_guid = el.get("level").and_then(Value::as_str).unwrap_or("");
                    let (lvl_name, lvl_elev) = levels_by_guid
                        .get(lvl_guid)
                        .map(|l| (l.name.clone(), l.elevation))
                        .unwrap_or_else(|| (default_level_name.clone(), default_level_elev));
                    let top_level_info = el
                        .get("top_level")
                        .and_then(Value::as_str)
                        .and_then(|g| levels_by_guid.get(g));
                    let base_offset = el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0);
                    let top_offset = el.get("top_offset").and_then(Value::as_f64).unwrap_or(0.0);
                    let base_z = lvl_elev + base_offset;
                    let sk = rt_sync_key.unwrap_or_else(|| format!("bimcraft/col/{}", slug));
                    let (height, bad_height) = resolve_bimc_height(el, base_z, levels_by_guid, 3000.0);
                    if let Some(raw_h) = bad_height {
                        let reason = format!("non-positive height ({:.3} mm)", raw_h);
                        diagnostics_out.push(json!({
                            "filter": "bimmux-bimcraft",
                            "level": "warn",
                            "code": "BIMCRAFT_NON_POSITIVE_HEIGHT",
                            "message": format!(
                                "Column {} ({}) has non-positive height ({:.3} mm); skipped.",
                                id_str, sk, raw_h
                            ),
                            "metrics": {
                                "kind": "column",
                                "sync_key": sk,
                                "bimcraft_id": id_str,
                                "height_mm": raw_h,
                            }
                        }));
                        skipped_elements.push(SkippedBimcElement {
                            bimcraft_id: id_str.clone(),
                            kind: "column".to_string(),
                            sync_key: Some(sk),
                            reason,
                        });
                        return None;
                    }
                    let angle = el.get("angle").and_then(Value::as_f64).unwrap_or(0.0);
                    let type_guid = el.get("type").and_then(Value::as_str).unwrap_or("");
                    let type_name = guid_to_name
                        .get(type_guid)
                        .cloned()
                        .or_else(|| {
                            (!type_guid.is_empty()
                                && (structural_column_type_dims_mm.contains_key(type_guid)
                                    || column_type_dims_mm.contains_key(type_guid)))
                            .then(|| type_guid.to_string())
                        })
                        .unwrap_or_else(|| "Rectangular 400 x 400".to_string());

                    let mut obj = Map::new();
                    obj.insert("sync_key".to_string(), json!(sk));
                    obj.insert("kind".to_string(), json!("column"));
                    obj.insert("name".to_string(), json!(format!("Column {}", id_str)));
                    obj.insert("level".to_string(), json!(lvl_name));
                    if let Some(tl) = top_level_info {
                        obj.insert("top_level".to_string(), json!(tl.name));
                    }
                    obj.insert("top_offset".to_string(), json!(top_offset));
                    obj.insert("height".to_string(), json!(height));
                    obj.insert("rotation_deg".to_string(), json!(angle));
                    obj.insert("type_name".to_string(), json!(type_name));
                    let col_dims = if cat == "structuralcolumn" {
                        structural_column_type_dims_mm
                            .get(type_guid)
                            .or_else(|| structural_column_type_dims_mm.get(&type_name))
                            .or_else(|| column_type_dims_mm.get(type_guid))
                            .or_else(|| column_type_dims_mm.get(&type_name))
                    } else {
                        column_type_dims_mm
                            .get(type_guid)
                            .or_else(|| column_type_dims_mm.get(&type_name))
                            .or_else(|| structural_column_type_dims_mm.get(type_guid))
                            .or_else(|| structural_column_type_dims_mm.get(&type_name))
                    };
                    let mut col_is_round = false;
                    if let Some(&(cw, cd, is_round)) = col_dims {
                        obj.insert("width_mm".to_string(), json!(cw));
                        obj.insert("depth_mm".to_string(), json!(cd));
                        col_is_round = is_round;
                    } else {
                        diagnostics_out.push(json!({
                            "filter": "bimmux-bimcraft",
                            "level": "warn",
                            "code": "BIMCRAFT_COLUMN_SIZE_UNKNOWN",
                            "message": format!(
                                "Column '{}' (bimcraft_id: {}, type: '{}') has no section width/depth in project types.",
                                sk, id_str, type_name
                            ),
                            "metrics": {
                                "sync_key": sk,
                                "bimcraft_id": id_str,
                                "category": cat,
                                "type_name": type_name,
                            }
                        }));
                    }
                    obj.insert("structural".to_string(), json!(cat == "structuralcolumn"));
                    attach_bimc_room_bounding(&mut obj, el);
                    obj.insert(
                        "base_point".to_string(),
                        json!([
                            at[0] - origin_shift[0],
                            at[1] - origin_shift[1],
                            lvl_elev + base_offset - origin_shift[2]
                        ]),
                    );
                    attach_bimcraft_params(&mut obj, el, guid_to_name);
                    attach_revit_adoption_hint(&mut obj, rt_unique_id.as_deref());
                    let mut col_ext = json!({ "bimcraft_id": id_str, "bimcraft_guid": guid });
                    if col_is_round {
                        col_ext["bimcraft_round"] = json!(true);
                    }
                    obj.insert("extensions".to_string(), col_ext);
                    elements_out.push(Value::Object(obj));
                }
            }
            "beam" => {
                if let (Some(s), Some(e)) = (get_point2(el.get("start")), get_point2(el.get("end")))
                {
                    let lvl_guid = el.get("level").and_then(Value::as_str).unwrap_or("");
                    let (lvl_name, lvl_elev) = levels_by_guid
                        .get(lvl_guid)
                        .map(|l| (l.name.clone(), l.elevation))
                        .unwrap_or_else(|| (default_level_name.clone(), default_level_elev));
                    let z0 = lvl_elev + el.get("offset").and_then(Value::as_f64).unwrap_or(0.0) - origin_shift[2];
                    let z1 = lvl_elev
                        + el.get("end_offset")
                            .and_then(Value::as_f64)
                            .unwrap_or_else(|| el.get("offset").and_then(Value::as_f64).unwrap_or(0.0))
                        - origin_shift[2];
                    let type_guid = el.get("type").and_then(Value::as_str).unwrap_or("");
                    let type_name = guid_to_name
                        .get(type_guid)
                        .cloned()
                        .unwrap_or_else(|| "Steel Beam".to_string());
                    let sk = rt_sync_key.unwrap_or_else(|| format!("bimcraft/beam/{}", slug));

                    let mut obj = Map::new();
                    obj.insert("sync_key".to_string(), json!(sk));
                    obj.insert("kind".to_string(), json!("beam"));
                    obj.insert("name".to_string(), json!(format!("Beam {}", id_str)));
                    obj.insert("level".to_string(), json!(lvl_name));
                    obj.insert("type_name".to_string(), json!(type_name));
                    obj.insert(
                        "curve".to_string(),
                        json!({
                            "type": "line",
                            "start": [s[0] - origin_shift[0], s[1] - origin_shift[1], z0],
                            "end": [e[0] - origin_shift[0], e[1] - origin_shift[1], z1],
                        }),
                    );
                    attach_bimcraft_params(&mut obj, el, guid_to_name);
                    attach_revit_adoption_hint(&mut obj, rt_unique_id.as_deref());
                    obj.insert(
                        "extensions".to_string(),
                        json!({ "bimcraft_id": id_str, "bimcraft_guid": guid }),
                    );
                    elements_out.push(Value::Object(obj));
                }
            }
            "pipe" | "duct" | "cabletray" | "conduit" => {
                if let (Some(s), Some(e)) = (get_point2(el.get("start")), get_point2(el.get("end")))
                {
                    let lvl_guid = el.get("level").and_then(Value::as_str).unwrap_or("");
                    let (lvl_name, lvl_elev) = levels_by_guid
                        .get(lvl_guid)
                        .map(|l| (l.name.clone(), l.elevation))
                        .unwrap_or_else(|| (default_level_name.clone(), default_level_elev));
                    let off0 = el.get("offset").and_then(Value::as_f64).unwrap_or(2600.0);
                    let off1 = el.get("end_offset").and_then(Value::as_f64).unwrap_or(off0);
                    let type_guid = el.get("type").and_then(Value::as_str).unwrap_or("");
                    let type_name = guid_to_name
                        .get(type_guid)
                        .cloned()
                        .unwrap_or_else(|| "Default".to_string());
                    let ir_kind = if cat == "cabletray" { "cable_tray" } else { cat };
                    let sk = rt_sync_key.unwrap_or_else(|| format!("bimcraft/{}/{}", ir_kind, slug));

                    let mut obj = Map::new();
                    obj.insert("sync_key".to_string(), json!(sk));
                    obj.insert("kind".to_string(), json!(ir_kind));
                    obj.insert("name".to_string(), json!(format!("{} {}", ir_kind, id_str)));
                    obj.insert("level".to_string(), json!(lvl_name));
                    obj.insert("type_name".to_string(), json!(type_name));
                    if let Some(sys) = el.get("system").and_then(Value::as_str) {
                        if !sys.is_empty() {
                            obj.insert("system_type".to_string(), json!(sys));
                        }
                    }
                    if let Some(diam) = el.get("diameter").and_then(Value::as_f64) {
                        if diam > 0.0 {
                            obj.insert("diameter_mm".to_string(), json!(diam));
                        }
                    }
                    obj.insert(
                        "curve".to_string(),
                        json!({
                            "type": "line",
                            "start": [s[0] - origin_shift[0], s[1] - origin_shift[1], lvl_elev + off0 - origin_shift[2]],
                            "end": [e[0] - origin_shift[0], e[1] - origin_shift[1], lvl_elev + off1 - origin_shift[2]],
                        }),
                    );
                    attach_bimcraft_params(&mut obj, el, guid_to_name);
                    attach_revit_adoption_hint(&mut obj, rt_unique_id.as_deref());
                    obj.insert(
                        "extensions".to_string(),
                        json!({ "bimcraft_id": id_str, "bimcraft_guid": guid }),
                    );
                    elements_out.push(Value::Object(obj));
                }
            }
            _ => unreachable!(),
        }
    None
}
