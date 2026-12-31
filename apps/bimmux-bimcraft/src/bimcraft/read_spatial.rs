use super::family_emit::attach_revit_adoption_hint;
use super::helpers::{
    get_point2, polygon_to_curve_loop, resolve_bimc_height, LevelInfo,
};
use super::read::{ReadCtx, ReadElem};
use super::read_post::{attach_bimcraft_params, SkippedBimcElement};
use super::rooms_stairs::{
    bimc_pts2_to_curve_loop, compute_room_boundary_polygon, extract_bimc_stair_flights,
    extract_points2_mm, polygon_area_xy_mm2, room_polygon_to_curve_loop,
};
use std::collections::HashMap;
use serde_json::{json, Map, Value};

pub(super) fn convert_spatial_element(ctx: &mut ReadCtx<'_>, elem: ReadElem<'_>) {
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
    let room_area_at_finish = ctx.room_area_at_finish;
    let has_project_ramp_types = ctx.has_project_ramp_types;
    let ReadCtx {
        guid_to_name,
        ramp_types,
        stair_type_waist_mm,
        levels_by_guid,
        default_level_name,
        railing_types,
        flight_hosts_by_guid,
        host_sync_keys_by_guid,
        room_bounds_by_level,
        area_bounds_by_level_scheme,
        room_arcs_by_level,
        elements_out,
        diagnostics_out,
        skipped_non_model,
        skipped_nested_elements,
        skipped_unsupported_3d,
        skipped_elements,
        intentionally_consumed,
        unenclosed_rooms,
        unenclosed_areas,
        ..
    } = ctx;

    match cat {
            "room" => {
                if let Some(pt) = get_point2(el.get("point")) {
                    let lvl_guid = el.get("level").and_then(Value::as_str).unwrap_or("");
                    let (lvl_name, lvl_elev) = levels_by_guid
                        .get(lvl_guid)
                        .map(|l| (l.name.clone(), l.elevation))
                        .unwrap_or_else(|| (default_level_name.clone(), default_level_elev));
                    let sk = rt_sync_key.unwrap_or_else(|| format!("bimcraft/room/{}", slug));
                    let room_name = el.get("name").and_then(Value::as_str).unwrap_or("Room");
                    let room_num = el.get("number").and_then(Value::as_str).unwrap_or(id_str);
                    let mut obj = Map::new();
                    obj.insert("sync_key".to_string(), json!(sk));
                    obj.insert("kind".to_string(), json!("room"));
                    obj.insert("name".to_string(), json!(room_name));
                    obj.insert("number".to_string(), json!(room_num));
                    if let Some(t_ref) = el.get("type").and_then(Value::as_str) {
                        let t_name = guid_to_name
                            .get(t_ref)
                            .map(String::as_str)
                            .unwrap_or(t_ref);
                        if !t_name.is_empty() {
                            obj.insert("type_name".to_string(), json!(t_name));
                        }
                    }
                    obj.insert("level".to_string(), json!(lvl_name));
                    let z_base = lvl_elev + el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0);
                    obj.insert(
                        "location".to_string(),
                        json!([
                            pt[0] - origin_shift[0],
                            pt[1] - origin_shift[1],
                            z_base - origin_shift[2]
                        ]),
                    );

                    // Compute exact enclosed room polygon & net area from surrounding walls + roomseparators
                    let enclosed = room_bounds_by_level.get(lvl_guid).and_then(|segs| {
                        compute_room_boundary_polygon(pt, segs, room_area_at_finish).or_else(|| {
                            if room_area_at_finish {
                                compute_room_boundary_polygon(pt, segs, false)
                            } else {
                                None
                            }
                        })
                    });
                    if let Some((poly_xy, area_m2)) = enclosed {
                        let rounded_a = (area_m2 * 1000.0).round() / 1000.0;
                        obj.insert("area_m2".to_string(), json!(rounded_a));
                        let arc_circles = room_arcs_by_level
                            .get(lvl_guid)
                            .map(Vec::as_slice)
                            .unwrap_or(&[]);
                        if let Some(loop_curves) = room_polygon_to_curve_loop(
                            &poly_xy,
                            z_base - origin_shift[2],
                            origin_shift,
                            arc_circles,
                        ) {
                            obj.insert("boundary".to_string(), Value::Array(loop_curves));
                        }

                        // Compute height & volume_m3 when upper limit / limit_offset yields positive height
                        let top_z = el
                            .get("top_level")
                            .and_then(Value::as_str)
                            .and_then(|tg| levels_by_guid.get(tg).map(|l| l.elevation))
                            .unwrap_or(lvl_elev)
                            + el.get("limit_offset").and_then(Value::as_f64).unwrap_or(2800.0);
                        let h_mm = top_z - z_base;
                        let h_m = h_mm * 0.001;
                        if h_m > 0.1 {
                            obj.insert("height".to_string(), json!(h_mm.round()));
                            let vol = (area_m2 * h_m * 1000.0).round() / 1000.0;
                            obj.insert("volume_m3".to_string(), json!(vol));
                        }
                    } else {
                        unenclosed_rooms.push(json!({
                            "sync_key": sk,
                            "bimcraft_id": id_str,
                            "name": room_name,
                            "number": room_num,
                            "level": lvl_name,
                        }));
                    }

                    attach_bimcraft_params(&mut obj, el, guid_to_name);
                    attach_revit_adoption_hint(&mut obj, rt_unique_id.as_deref());
                    obj.insert(
                        "extensions".to_string(),
                        json!({ "bimcraft_id": id_str, "bimcraft_guid": guid }),
                    );
                    elements_out.push(Value::Object(obj));
                }
            }
            "area" => {
                let lvl_guid = el.get("level").and_then(Value::as_str).unwrap_or("");
                let (lvl_name, lvl_elev) = levels_by_guid
                    .get(lvl_guid)
                    .map(|l| (l.name.clone(), l.elevation))
                    .unwrap_or_else(|| (default_level_name.clone(), default_level_elev));
                let z_base = lvl_elev + el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0);
                let z_out = z_base - origin_shift[2];
                let area_name = el.get("name").and_then(Value::as_str).unwrap_or("Area");
                let area_num = el.get("number").and_then(Value::as_str).unwrap_or(id_str);
                let explicit_bnd = extract_points2_mm(el.get("boundary"));
                let pt_opt = get_point2(el.get("point"));
                if pt_opt.is_some() || explicit_bnd.len() >= 3 {
                    let sk = rt_sync_key.unwrap_or_else(|| format!("bimcraft/area/{}", slug));
                    let mut obj = Map::new();
                    obj.insert("sync_key".to_string(), json!(sk));
                    obj.insert("kind".to_string(), json!("area"));
                    obj.insert("name".to_string(), json!(area_name));
                    obj.insert("number".to_string(), json!(area_num));
                    obj.insert("level".to_string(), json!(lvl_name));

                    let mut scheme_name = el
                        .get("area_scheme")
                        .or_else(|| el.get("scheme"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(String::from);
                    if let Some(t_ref) = el.get("type").and_then(Value::as_str) {
                        let t_name = guid_to_name
                            .get(t_ref)
                            .map(String::as_str)
                            .unwrap_or(t_ref)
                            .trim();
                        if !t_name.is_empty() {
                            obj.insert("type_name".to_string(), json!(t_name));
                            if scheme_name.is_none() {
                                scheme_name = Some(t_name.to_string());
                            }
                        }
                    }

                    let mut resolved_poly_xy: Option<Vec<[f64; 2]>> = None;
                    let mut resolved_area_m2: Option<f64> = el.get("area_m2").and_then(Value::as_f64).filter(|a| *a > 0.0);

                    if explicit_bnd.len() >= 3 {
                        let shifted: Vec<[f64; 2]> = explicit_bnd
                            .iter()
                            .map(|p| [p[0] - origin_shift[0], p[1] - origin_shift[1]])
                            .collect();
                        let mut net_mm2 = polygon_area_xy_mm2(&explicit_bnd);
                        if let Some(openings) = el.get("openings").and_then(Value::as_array) {
                            let mut out_ops = Vec::new();
                            for op in openings {
                                let opts = extract_points2_mm(Some(op));
                                if opts.len() >= 3 {
                                    net_mm2 = (net_mm2 - polygon_area_xy_mm2(&opts)).max(0.0);
                                    let shifted_op: Vec<[f64; 2]> = opts
                                        .iter()
                                        .map(|p| [p[0] - origin_shift[0], p[1] - origin_shift[1]])
                                        .collect();
                                    if let Some(op_loop) = polygon_to_curve_loop(&shifted_op, z_out) {
                                        out_ops.push(Value::Array(op_loop));
                                    }
                                }
                            }
                            if !out_ops.is_empty() {
                                obj.insert("openings".to_string(), Value::Array(out_ops));
                            }
                        }
                        if let Some(loop_curves) = polygon_to_curve_loop(&shifted, z_out) {
                            obj.insert("boundary".to_string(), Value::Array(loop_curves));
                        }
                        if resolved_area_m2.is_none() && net_mm2 > 1.0 {
                            resolved_area_m2 = Some(net_mm2 * 1e-6);
                        }
                        resolved_poly_xy = Some(explicit_bnd);
                    } else if let Some(pt) = pt_opt {
                        let scheme_key = scheme_name
                            .as_deref()
                            .unwrap_or("")
                            .trim()
                            .to_lowercase();
                        let segs_opt = area_bounds_by_level_scheme
                            .get(&(lvl_guid.to_string(), scheme_key))
                            .or_else(|| {
                                area_bounds_by_level_scheme
                                    .get(&(lvl_guid.to_string(), String::new()))
                            })
                            .or_else(|| room_bounds_by_level.get(lvl_guid));
                        if let Some(segs) = segs_opt {
                            if let Some((poly_xy, area_m2)) =
                                compute_room_boundary_polygon(pt, segs, false)
                            {
                                let shifted: Vec<[f64; 2]> = poly_xy
                                    .iter()
                                    .map(|p| [p[0] - origin_shift[0], p[1] - origin_shift[1]])
                                    .collect();
                                if let Some(loop_curves) = polygon_to_curve_loop(&shifted, z_out) {
                                    obj.insert("boundary".to_string(), Value::Array(loop_curves));
                                }
                                if resolved_area_m2.is_none() {
                                    resolved_area_m2 = Some(area_m2);
                                }
                                resolved_poly_xy = Some(poly_xy);
                            }
                        }
                    }

                    if let Some(pt) = pt_opt {
                        obj.insert(
                            "location".to_string(),
                            json!([pt[0] - origin_shift[0], pt[1] - origin_shift[1], z_out]),
                        );
                    } else if let Some(ref poly) = resolved_poly_xy {
                        if !poly.is_empty() {
                            let n = poly.len() as f64;
                            let cx = poly.iter().map(|p| p[0]).sum::<f64>() / n;
                            let cy = poly.iter().map(|p| p[1]).sum::<f64>() / n;
                            obj.insert(
                                "location".to_string(),
                                json!([cx - origin_shift[0], cy - origin_shift[1], z_out]),
                            );
                        }
                    }

                    if let Some(a) = resolved_area_m2 {
                        let rounded_a = (a * 1000.0).round() / 1000.0;
                        obj.insert("area_m2".to_string(), json!(rounded_a));
                    } else if !obj.contains_key("boundary") {
                        unenclosed_areas.push(json!({
                            "sync_key": sk,
                            "bimcraft_id": id_str,
                            "name": area_name,
                            "number": area_num,
                            "level": lvl_name,
                            "area_scheme": scheme_name.clone().unwrap_or_default(),
                        }));
                    }

                    attach_bimcraft_params(&mut obj, el, guid_to_name);
                    if scheme_name.is_none() {
                        scheme_name = obj
                            .get("parameters")
                            .and_then(Value::as_object)
                            .and_then(|pm| pm.get("AreaScheme").or_else(|| pm.get("area_scheme")))
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(String::from);
                    }
                    if let Some(ref s_name) = scheme_name {
                        obj.insert("area_scheme".to_string(), json!(s_name));
                        let params_entry = obj
                            .entry("parameters".to_string())
                            .or_insert_with(|| Value::Object(Map::new()));
                        if let Some(pm) = params_entry.as_object_mut() {
                            pm.entry("AreaScheme".to_string())
                                .or_insert_with(|| json!(s_name));
                        }
                    }

                    attach_revit_adoption_hint(&mut obj, rt_unique_id.as_deref());
                    obj.insert(
                        "extensions".to_string(),
                        json!({ "bimcraft_id": id_str, "bimcraft_guid": guid }),
                    );
                    elements_out.push(Value::Object(obj));
                }
            }
            "stair" => {
                let (
                    lvl_name,
                    lvl_elev,
                    base_offset,
                    top_offset,
                    top_lvl_name,
                    height,
                    width,
                    riser_count,
                    tread_depth,
                    waist_thickness,
                    flights,
                ) = extract_bimc_stair_flights(
                    el,
                    levels_by_guid,
                    guid_to_name,
                    stair_type_waist_mm,
                    default_level_name,
                    default_level_elev,
                );
                let sk = flight_hosts_by_guid
                    .get(guid)
                    .map(|f| f.sync_key.clone())
                    .or(rt_sync_key)
                    .unwrap_or_else(|| format!("bimcraft/stair/{}", slug));
                let z_base = lvl_elev + base_offset;
                let mut obj = Map::new();
                obj.insert("sync_key".to_string(), json!(sk));
                obj.insert("kind".to_string(), json!("stair"));
                obj.insert(
                    "name".to_string(),
                    json!(el.get("name").and_then(Value::as_str).unwrap_or("Stair")),
                );
                obj.insert("level".to_string(), json!(lvl_name));
                if let Some(tl) = top_lvl_name {
                    obj.insert("top_level".to_string(), json!(tl));
                }
                if base_offset.abs() > 1e-6 {
                    obj.insert("base_offset".to_string(), json!(base_offset));
                }
                if top_offset.abs() > 1e-6 {
                    obj.insert("top_offset".to_string(), json!(top_offset));
                }
                obj.insert("height".to_string(), json!(height));
                obj.insert("width".to_string(), json!(width));
                obj.insert("riser_count".to_string(), json!(riser_count));
                obj.insert("tread_depth".to_string(), json!(tread_depth));
                obj.insert("waist_thickness".to_string(), json!(waist_thickness));
                if let Some(ar) = el.get("auto_railings").and_then(Value::as_bool) {
                    obj.insert("auto_railings".to_string(), json!(ar));
                }
                if let Some(tg) = el.get("type").and_then(Value::as_str) {
                    if let Some(tn) = guid_to_name.get(tg) {
                        obj.insert("type_name".to_string(), json!(tn));
                    }
                }

                let st_layout = crate::railings::extract_bimc_stair_layout(
                    el,
                    z_base,
                    height,
                    width,
                    riser_count,
                    tread_depth,
                    &flights,
                );
                let flights = st_layout.flights;

                if st_layout.is_bimc_landings {
                    let mut ir_runs = Vec::with_capacity(flights.len());
                    for (ri, (p0, p1, rw)) in flights.iter().enumerate() {
                        let rc = st_layout.run_risers.get(ri).copied().unwrap_or(1);
                        let s = [
                            p0[0] - origin_shift[0],
                            p0[1] - origin_shift[1],
                            p0[2] - origin_shift[2],
                        ];
                        let e = [
                            p1[0] - origin_shift[0],
                            p1[1] - origin_shift[1],
                            p0[2] - origin_shift[2],
                        ];
                        ir_runs.push(json!({
                            "type": "straight",
                            "start": s,
                            "end": e,
                            "width": rw,
                            "riser_count": rc,
                            "base_elevation": p0[2] - origin_shift[2]
                        }));
                    }
                    if !ir_runs.is_empty() {
                        obj.insert("runs".to_string(), Value::Array(ir_runs));
                    }
                    let mut ir_landings = Vec::with_capacity(st_layout.landings.len());
                    for (ring, elev) in &st_layout.landings {
                        if ring.len() >= 3 {
                            let mut bnd = Vec::with_capacity(ring.len());
                            for i in 0..ring.len() {
                                let a = ring[i];
                                let b = ring[(i + 1) % ring.len()];
                                bnd.push(json!({
                                    "type": "line",
                                    "start": [
                                        a[0] - origin_shift[0],
                                        a[1] - origin_shift[1],
                                        elev - origin_shift[2]
                                    ],
                                    "end": [
                                        b[0] - origin_shift[0],
                                        b[1] - origin_shift[1],
                                        elev - origin_shift[2]
                                    ]
                                }));
                            }
                            ir_landings.push(json!({
                                "elevation": elev - origin_shift[2],
                                "thickness": waist_thickness,
                                "boundary": bnd
                            }));
                        }
                    }
                    if !ir_landings.is_empty() {
                        obj.insert("landings".to_string(), Value::Array(ir_landings));
                    }
                } else if let Some(raw_runs) = el.get("runs").and_then(Value::as_array).filter(|a| !a.is_empty()) {
                    let mut ir_runs = Vec::with_capacity(raw_runs.len());
                    for (ri, run) in raw_runs.iter().enumerate() {
                        let rtype = run
                            .get("type")
                            .and_then(Value::as_str)
                            .unwrap_or("straight");
                        let mut ro = Map::new();
                        ro.insert("type".to_string(), json!(rtype));
                        if rtype.eq_ignore_ascii_case("sketched") {
                            let be = run
                                .get("base_elevation")
                                .and_then(Value::as_f64)
                                .unwrap_or(z_base);
                            ro.insert("base_elevation".to_string(), json!(be - origin_shift[2]));
                            let bnd = bimc_pts2_to_curve_loop(run.get("boundary"), be, origin_shift);
                            if !bnd.is_empty() {
                                ro.insert("boundary".to_string(), Value::Array(bnd));
                            }
                        } else if let Some((p0, p1, rw)) = flights.get(ri) {
                            ro.insert(
                                "start".to_string(),
                                json!([
                                    p0[0] - origin_shift[0],
                                    p0[1] - origin_shift[1],
                                    p0[2] - origin_shift[2]
                                ]),
                            );
                            ro.insert(
                                "end".to_string(),
                                json!([
                                    p1[0] - origin_shift[0],
                                    p1[1] - origin_shift[1],
                                    p1[2] - origin_shift[2]
                                ]),
                            );
                            ro.insert("width".to_string(), json!(rw));
                            ro.insert("base_elevation".to_string(), json!(p0[2] - origin_shift[2]));
                            if let Some(just) = run.get("justification").and_then(Value::as_str) {
                                ro.insert("justification".to_string(), json!(just));
                            }
                            if let Some(rc) = run.get("riser_count").and_then(Value::as_u64) {
                                ro.insert("riser_count".to_string(), json!(rc));
                            }
                        }
                        ir_runs.push(Value::Object(ro));
                    }
                    obj.insert("runs".to_string(), Value::Array(ir_runs));
                } else if let Some((p0, p1, rw)) = flights.first() {
                    let s = [
                        p0[0] - origin_shift[0],
                        p0[1] - origin_shift[1],
                        p0[2] - origin_shift[2],
                    ];
                    let e = [
                        p1[0] - origin_shift[0],
                        p1[1] - origin_shift[1],
                        p0[2] - origin_shift[2],
                    ];
                    let len = (p1[0] - p0[0]).hypot(p1[1] - p0[1]);
                    let ang_deg = el
                        .get("angle_deg")
                        .or_else(|| el.get("angle"))
                        .and_then(Value::as_f64)
                        .unwrap_or_else(|| (p1[1] - p0[1]).atan2(p1[0] - p0[0]).to_degrees());
                    obj.insert("start".to_string(), json!(s));
                    obj.insert("end".to_string(), json!(e));
                    obj.insert("angle_deg".to_string(), json!(ang_deg));
                    obj.insert("length".to_string(), json!(len));
                    obj.insert(
                        "runs".to_string(),
                        json!([{
                            "type": "straight",
                            "start": s,
                            "end": e,
                            "width": rw,
                            "riser_count": riser_count,
                            "base_elevation": p0[2] - origin_shift[2]
                        }]),
                    );
                }

                if !obj.contains_key("landings") {
                    if let Some(raw_landings) = el.get("landings").and_then(Value::as_array) {
                        let mut ir_landings = Vec::new();
                        for landing in raw_landings {
                            let elev = landing
                                .get("elevation")
                                .and_then(Value::as_f64)
                                .unwrap_or(z_base + height * 0.5);
                            let bnd =
                                bimc_pts2_to_curve_loop(landing.get("boundary"), elev, origin_shift);
                            if !bnd.is_empty() {
                                let mut lo = Map::new();
                                lo.insert("elevation".to_string(), json!(elev - origin_shift[2]));
                                let lt = landing
                                    .get("thickness")
                                    .and_then(Value::as_f64)
                                    .unwrap_or(waist_thickness);
                                lo.insert("thickness".to_string(), json!(lt));
                                lo.insert("boundary".to_string(), Value::Array(bnd));
                                ir_landings.push(Value::Object(lo));
                            }
                        }
                        if !ir_landings.is_empty() {
                            obj.insert("landings".to_string(), Value::Array(ir_landings));
                        }
                    }
                }

                if obj.contains_key("runs") || obj.contains_key("start") {
                    attach_bimcraft_params(&mut obj, el, guid_to_name);
                    attach_revit_adoption_hint(&mut obj, rt_unique_id.as_deref());
                    let mut st_ext = json!({
                        "bimcraft_id": id_str,
                        "bimcraft_guid": guid,
                        "ifc": { "class": "IfcStair" }
                    });
                    if let Some(r) = el
                        .get("riser")
                        .and_then(Value::as_f64)
                        .filter(|v| v.is_finite() && *v > 0.0)
                    {
                        st_ext["bimcraft_stair_riser"] = json!(r);
                    }
                    let mut extra = Map::new();
                    for k in [
                        "landings",
                        "line",
                        "offset",
                        "spiral",
                        "path",
                        "sketch",
                        "multistorey",
                        "edges",
                        "lock_going",
                    ] {
                        if let Some(v) = el.get(k) {
                            let is_bimc_landings = k == "landings"
                                && v.as_array()
                                    .is_some_and(|a| !a.is_empty() && a.iter().all(|l| l.get("at").is_some()));
                            if k != "landings" || is_bimc_landings {
                                extra.insert(k.to_string(), v.clone());
                            }
                        }
                    }
                    if !extra.is_empty() {
                        st_ext["bimcraft_stair_extra"] = Value::Object(extra);
                    }
                    obj.insert("extensions".to_string(), st_ext);
                    elements_out.push(Value::Object(obj));
                }
            }
            "ramp" => {
                let sk = flight_hosts_by_guid
                    .get(guid)
                    .map(|f| f.sync_key.clone())
                    .or(rt_sync_key)
                    .unwrap_or_else(|| format!("bimcraft/ramp/{}", slug));
                let levels_map: HashMap<String, (String, f64)> = levels_by_guid
                    .iter()
                    .map(|(k, v)| (k.clone(), (v.name.clone(), v.elevation)))
                    .collect();
                let extracted = crate::ramps::extract_bimc_ramp(
                    id_str,
                    &sk,
                    el,
                    &levels_map,
                    guid_to_name,
                    ramp_types,
                     has_project_ramp_types,
                                default_level_name,
                    default_level_elev,
                );
                diagnostics_out.extend(extracted.warnings.clone());

                let mut obj = Map::new();
                obj.insert("sync_key".to_string(), json!(sk));
                obj.insert("kind".to_string(), json!("ramp"));
                obj.insert(
                    "name".to_string(),
                    json!(el.get("name").and_then(Value::as_str).unwrap_or("Ramp")),
                );
                obj.insert("level".to_string(), json!(extracted.level_name));
                if let Some(ref tl) = extracted.top_level_name {
                    obj.insert("top_level".to_string(), json!(tl));
                }
                if extracted.base_offset.abs() > 1e-6 {
                    obj.insert("base_offset".to_string(), json!(extracted.base_offset));
                }
                if extracted.top_level_name.is_some() && extracted.top_offset.abs() > 1e-6 {
                    obj.insert("top_offset".to_string(), json!(extracted.top_offset));
                }
                obj.insert("height".to_string(), json!(extracted.height));
                obj.insert("width".to_string(), json!(extracted.width));
                obj.insert("thickness".to_string(), json!(extracted.thickness));
                obj.insert("slope".to_string(), json!(extracted.slope));
                if let Some(rep) = el.get("representation").and_then(Value::as_str) {
                    obj.insert("representation".to_string(), json!(rep));
                }
                if let Some(ref tn) = extracted.type_name {
                    obj.insert("type_name".to_string(), json!(tn));
                }

                let has_geom =
                    crate::ramps::populate_ir_ramp_geometry(&mut obj, &extracted, el, origin_shift);

                if has_geom {
                    attach_bimcraft_params(&mut obj, el, guid_to_name);
                    attach_revit_adoption_hint(&mut obj, rt_unique_id.as_deref());
                    obj.insert(
                        "extensions".to_string(),
                        json!({
                            "bimcraft_id": id_str,
                            "bimcraft_guid": guid,
                            "ifc": { "class": "IfcRamp" }
                        }),
                    );
                    elements_out.push(Value::Object(obj));
                }
            }
            "railing" => {
                let defs = bimmux_ir::defaults::geometry_defaults();
                let sk = rt_sync_key.unwrap_or_else(|| format!("bimcraft/railing/{}", slug));
                let rail_name = el.get("name").and_then(Value::as_str).unwrap_or("Railing");
                let host_guid = el.get("host").and_then(Value::as_str).unwrap_or("");
                let flight_host = (!host_guid.is_empty())
                    .then(|| flight_hosts_by_guid.get(host_guid))
                    .flatten();
                let host_sk = flight_host
                    .map(|fh| fh.sync_key.clone())
                    .or_else(|| {
                        (!host_guid.is_empty())
                            .then(|| host_sync_keys_by_guid.get(host_guid).cloned())
                            .flatten()
                    });

                let lvl_guid = el.get("level").and_then(Value::as_str).unwrap_or("");
                let (lvl_name, lvl_elev) = levels_by_guid
                    .get(lvl_guid)
                    .map(|l| (l.name.clone(), l.elevation))
                    .or_else(|| flight_host.map(|fh| (fh.level_name.clone(), fh.level_elev)))
                    .unwrap_or_else(|| (default_level_name.clone(), default_level_elev));
                // Railing `base_offset` in BIMCraft is mm ABOVE its level/host (same sign as IR/Revit).
                // Keep path Z on the level/host datum so downstream consumers (bimmux-geom, Revit)
                // apply `base_offset` once rather than double-adding it.
                let base_offset = el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0);

                let raw_type_ref = el
                    .get("type")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty());
                let resolved_type = raw_type_ref
                    .and_then(|tg| railing_types.resolve(tg, guid_to_name));
                if let Some(tg) = raw_type_ref {
                    if resolved_type.is_none() {
                        let tname = railing_types.resolve_name(tg, guid_to_name);
                        let code = if railing_types.invalid_types.contains(&tname) {
                            "BIMCRAFT_RAILING_TYPE_INVALID"
                        } else {
                            "BIMCRAFT_RAILING_TYPE_MISSING"
                        };
                        diagnostics_out.push(json!({
                            "filter": "bimmux-bimcraft",
                            "level": "warn",
                            "code": code,
                            "message": format!(
                                "Railing '{}' ({}, bimcraft_id: {}) references railing type '{}' which could not be resolved; using default railing dimensions.",
                                rail_name, sk, id_str, tname
                            ),
                            "metrics": {
                                "kind": "railing",
                                "sync_key": sk,
                                "bimcraft_id": id_str,
                                "type_name": tname
                            }
                        }));
                    }
                }
                if let Some(extra_hosts) = el
                    .get("hosts")
                    .and_then(Value::as_array)
                    .filter(|a| !a.is_empty())
                {
                    diagnostics_out.push(json!({
                        "filter": "bimmux-bimcraft",
                        "level": "warn",
                        "code": "BIMCRAFT_RAILING_EXTRA_HOSTS_UNSUPPORTED",
                        "message": format!(
                            "Railing '{}' ({}, bimcraft_id: {}) has {} extra surface host(s) (`hosts`); surface-height following across extra hosts is not represented in IR.",
                            rail_name, sk, id_str, extra_hosts.len()
                        ),
                        "metrics": {
                            "kind": "railing",
                            "sync_key": sk,
                            "bimcraft_id": id_str,
                            "extra_hosts_count": extra_hosts.len()
                        }
                    }));
                }
                if !host_guid.is_empty() && flight_host.is_none() && host_sk.is_some() {
                    diagnostics_out.push(json!({
                        "filter": "bimmux-bimcraft",
                        "level": "warn",
                        "code": "BIMCRAFT_RAILING_SURFACE_HOST_UNSUPPORTED",
                        "message": format!(
                            "Railing '{}' ({}, bimcraft_id: {}) is hosted on non-flight element '{}'; surface slope following is not represented in IR.",
                            rail_name, sk, id_str, host_sk.as_deref().unwrap_or(host_guid)
                        ),
                        "metrics": {
                            "kind": "railing",
                            "sync_key": sk,
                            "bimcraft_id": id_str
                        }
                    }));
                }
                if let Some(reason) = flight_host.and_then(|fh| fh.stair_unsupported_reason.as_deref()) {
                    diagnostics_out.push(json!({
                        "filter": "bimmux-bimcraft",
                        "level": "warn",
                        "code": "BIMCRAFT_RAILING_STAIR_HOST_APPROXIMATED",
                        "message": format!(
                            "Railing '{}' ({}, bimcraft_id: {}) is hosted on an unsupported {} and was approximated as straight flights.",
                            rail_name, sk, id_str, reason
                        ),
                        "metrics": {
                            "kind": "railing",
                            "sync_key": sk,
                            "bimcraft_id": id_str
                        }
                    }));
                }

                let default_spec = bimmux_geom::railings::RailingTypeSpec::default();
                let active_spec = resolved_type.as_ref().map(|(_, s)| *s).unwrap_or(&default_spec);
                let height = resolved_type
                    .as_ref()
                    .map(|(_, s)| s.effective_height_mm())
                    .filter(|h| *h > 1.0)
                    .or_else(|| el.get("height").and_then(Value::as_f64).filter(|h| *h > 10.0))
                    .unwrap_or(defs.railing_height_mm);
                let thickness_mm = resolved_type
                    .as_ref()
                    .map(|(_, s)| s.representative_thickness_mm())
                    .filter(|t| *t > 1.0)
                    .or_else(|| {
                        el.get("thickness_mm")
                            .or_else(|| el.get("thickness"))
                            .and_then(Value::as_f64)
                            .filter(|t| *t > 1.0)
                    })
                    .unwrap_or(defs.railing_thickness_mm);
                let side = el.get("side").and_then(Value::as_str).map(str::to_string);
                let flip = el.get("flip").and_then(Value::as_bool).unwrap_or(false);
                let part_edits = crate::railings::convert_bimc_railing_part_edits(el, guid_to_name);

                let mut path_curves: Vec<Value> = Vec::new();
                if let Some(raw_path) = el.get("path").and_then(Value::as_array).filter(|a| !a.is_empty()) {
                    if raw_path[0].is_object() {
                        for seg in raw_path {
                            let mut s = seg.clone();
                            if let Some(so) = s.as_object_mut() {
                                for k in ["start", "mid", "end"] {
                                    if let Some(pv) = so.get(k) {
                                        if let Some(p2) = get_point2(Some(pv)) {
                                            let pz = pv
                                                .as_array()
                                                .and_then(|a| a.get(2))
                                                .and_then(Value::as_f64)
                                                .unwrap_or(lvl_elev);
                                            so.insert(
                                                k.to_string(),
                                                json!([
                                                    p2[0] - origin_shift[0],
                                                    p2[1] - origin_shift[1],
                                                    pz - origin_shift[2]
                                                ]),
                                            );
                                        }
                                    }
                                }
                            }
                            path_curves.push(s);
                        }
                    } else {
                        let pts3: Vec<[f64; 3]> = raw_path
                            .iter()
                            .filter_map(|pv| {
                                let p2 = get_point2(Some(pv))?;
                                let pz = pv
                                    .as_array()
                                    .and_then(|a| a.get(2))
                                    .and_then(Value::as_f64)
                                    .unwrap_or(lvl_elev);
                                Some([p2[0], p2[1], pz])
                            })
                            .collect();
                        crate::railings::emit_polyline_curves(&pts3, origin_shift, &mut path_curves);
                    }
                } else if let Some(fh) = flight_host {
                    let side_low = side.as_deref().unwrap_or("both").trim().to_ascii_lowercase();
                    let want_left = side_low != "right";
                    let want_right = side_low != "left";
                    if let Some(ref st_ground) = fh.stair_ground {
                        if want_left {
                            let pts = crate::railings::derive_stair_railing_line(
                                &fh.stair_walk,
                                fh.stair_width,
                                st_ground,
                                true,
                                lvl_elev,
                                active_spec,
                            );
                            crate::railings::emit_polyline_curves(&pts, origin_shift, &mut path_curves);
                        }
                        if want_right {
                            let pts = crate::railings::derive_stair_railing_line(
                                &fh.stair_walk,
                                fh.stair_width,
                                st_ground,
                                false,
                                lvl_elev,
                                active_spec,
                            );
                            crate::railings::emit_polyline_curves(&pts, origin_shift, &mut path_curves);
                        }
                    } else if !fh.left_rail_line.is_empty() || !fh.right_rail_line.is_empty() {
                        if want_left {
                            crate::railings::emit_polyline_curves(
                                &fh.left_rail_line,
                                origin_shift,
                                &mut path_curves,
                            );
                        }
                        if want_right {
                            crate::railings::emit_polyline_curves(
                                &fh.right_rail_line,
                                origin_shift,
                                &mut path_curves,
                            );
                        }
                    } else {
                        for &(p0, p1, fw) in &fh.flights {
                            let dx = p1[0] - p0[0];
                            let dy = p1[1] - p0[1];
                            let len = dx.hypot(dy);
                            if len < 1.0 {
                                continue;
                            }
                            let left_n = [-dy / len, dx / len];
                            let lat = (fw * 0.5 - active_spec.edge_inset_mm).max(0.0);
                            if want_left {
                                path_curves.push(json!({
                                    "type": "line",
                                    "start": [
                                        p0[0] + lat * left_n[0] - origin_shift[0],
                                        p0[1] + lat * left_n[1] - origin_shift[1],
                                        p0[2] - origin_shift[2]
                                    ],
                                    "end": [
                                        p1[0] + lat * left_n[0] - origin_shift[0],
                                        p1[1] + lat * left_n[1] - origin_shift[1],
                                        p1[2] - origin_shift[2]
                                    ]
                                }));
                            }
                            if want_right {
                                path_curves.push(json!({
                                    "type": "line",
                                    "start": [
                                        p0[0] - lat * left_n[0] - origin_shift[0],
                                        p0[1] - lat * left_n[1] - origin_shift[1],
                                        p0[2] - origin_shift[2]
                                    ],
                                    "end": [
                                        p1[0] - lat * left_n[0] - origin_shift[0],
                                        p1[1] - lat * left_n[1] - origin_shift[1],
                                        p1[2] - origin_shift[2]
                                    ]
                                }));
                            }
                        }
                    }
                }

                if host_sk.is_some() || !path_curves.is_empty() {
                    let mut obj = Map::new();
                    obj.insert("sync_key".to_string(), json!(sk));
                    obj.insert("kind".to_string(), json!("railing"));
                    obj.insert("name".to_string(), json!(rail_name));
                    obj.insert("level".to_string(), json!(lvl_name));
                    if base_offset.abs() > 1e-6 {
                        obj.insert("base_offset".to_string(), json!(base_offset));
                    }
                    obj.insert("height".to_string(), json!(height));
                    obj.insert("thickness_mm".to_string(), json!(thickness_mm));
                    if flight_host.is_some() {
                        obj.insert("edge_inset_mm".to_string(), json!(active_spec.edge_inset_mm));
                    }
                    if flip {
                        obj.insert("flip".to_string(), json!(true));
                    }
                    if let Some(hsk) = host_sk {
                        obj.insert("host_sync_key".to_string(), json!(hsk));
                    }
                    if let Some(s) = side {
                        obj.insert("side".to_string(), json!(s));
                    }
                    if let Some(pp) = el.get("placement_position").and_then(Value::as_str) {
                        obj.insert("placement_position".to_string(), json!(pp));
                    }
                    if !path_curves.is_empty() {
                        obj.insert("path".to_string(), Value::Array(path_curves));
                    }
                    if !part_edits.is_empty() {
                        obj.insert("part_edits".to_string(), Value::Array(part_edits));
                    }
                    if let Some((tn, _)) = resolved_type {
                        obj.insert("type_name".to_string(), json!(tn));
                    } else if let Some(tg) = raw_type_ref {
                        let tn = railing_types.resolve_name(tg, guid_to_name);
                        obj.insert("type_name".to_string(), json!(tn));
                    }
                    attach_bimcraft_params(&mut obj, el, guid_to_name);
                    attach_revit_adoption_hint(&mut obj, rt_unique_id.as_deref());
                    obj.insert(
                        "extensions".to_string(),
                        json!({
                            "bimcraft_id": id_str,
                            "bimcraft_guid": guid,
                            "ifc": { "class": "IfcRailing" }
                        }),
                    );
                    elements_out.push(Value::Object(obj));
                }
            }
            "mass" => {
                let bnd_xy = extract_points2_mm(el.get("boundary"));
                if bnd_xy.len() >= 3 {
                    let lvl_guid = el.get("level").and_then(Value::as_str).unwrap_or("");
                    let (lvl_name, lvl_elev) = levels_by_guid
                        .get(lvl_guid)
                        .map(|l| (l.name.clone(), l.elevation))
                        .unwrap_or_else(|| (default_level_name.clone(), default_level_elev));
                    let base_off = el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0);
                    let z_base = lvl_elev + base_off;
                    let top_lvl_info = el
                        .get("top_level")
                        .and_then(Value::as_str)
                        .and_then(|tg| levels_by_guid.get(tg));
                    let sk = rt_sync_key.unwrap_or_else(|| format!("bimcraft/mass/{}", slug));
                    let (height_mm, bad_height) = resolve_bimc_height(el, z_base, levels_by_guid, 3000.0);
                    if let Some(raw_h) = bad_height {
                        diagnostics_out.push(json!({
                            "filter": "bimmux-bimcraft",
                            "level": "warn",
                            "code": "BIMCRAFT_NON_POSITIVE_HEIGHT",
                            "message": format!(
                                "Mass {} ({}) has non-positive height ({:.3} mm); skipped.",
                                id_str, sk, raw_h
                            ),
                            "metrics": {
                                "kind": "mass",
                                "sync_key": sk,
                                "bimcraft_id": id_str,
                                "height_mm": raw_h,
                            }
                        }));
                        return;
                    }
                    let z_top = z_base + height_mm;
                    let top_xy = extract_points2_mm(el.get("top"));
                    let a_base_m2 = polygon_area_xy_mm2(&bnd_xy) * 1e-6;
                    let a_top_m2 = if top_xy.len() == bnd_xy.len() && top_xy.len() >= 3 {
                        polygon_area_xy_mm2(&top_xy) * 1e-6
                    } else {
                        a_base_m2
                    };
                    let h_m = height_mm * 0.001;
                    let vol_m3 = (h_m / 3.0) * (a_base_m2 + a_top_m2 + (a_base_m2 * a_top_m2).sqrt());

                    // Compute per-level mass slices between z_base and z_top (BIMCraft `mass_slices` parity)
                    let mut sorted_lvls: Vec<&LevelInfo> = levels_by_guid.values().collect();
                    sorted_lvls.sort_by(|a, b| {
                        a.elevation
                            .partial_cmp(&b.elevation)
                            .unwrap_or(std::cmp::Ordering::Equal)
                    });
                    let mut slices_out: Vec<Value> = Vec::new();
                    let mut total_slice_m2 = 0.0f64;
                    for lv in sorted_lvls {
                        if lv.elevation >= z_base - 1.0 && lv.elevation < z_top - 100.0 {
                            let t = ((lv.elevation - z_base) / height_mm).clamp(0.0, 1.0);
                            let slice_a = if top_xy.len() == bnd_xy.len() && top_xy.len() >= 3 {
                                let interp: Vec<[f64; 2]> = bnd_xy
                                    .iter()
                                    .zip(top_xy.iter())
                                    .map(|(p0, p1)| {
                                        [p0[0] + (p1[0] - p0[0]) * t, p0[1] + (p1[1] - p0[1]) * t]
                                    })
                                    .collect();
                                polygon_area_xy_mm2(&interp) * 1e-6
                            } else {
                                a_base_m2
                            };
                            total_slice_m2 += slice_a;
                            slices_out.push(json!({
                                "level": lv.name,
                                "storey": format!("{} ({:+.1}m)", lv.name, lv.elevation * 0.001),
                                "area_m2": (slice_a * 1000.0).round() / 1000.0,
                            }));
                        }
                    }

                    let mut obj = Map::new();
                    obj.insert("sync_key".to_string(), json!(sk));
                    obj.insert("kind".to_string(), json!("mass"));
                    obj.insert(
                        "name".to_string(),
                        json!(el.get("name").and_then(Value::as_str).unwrap_or("Mass")),
                    );
                    obj.insert("level".to_string(), json!(lvl_name));
                    if let Some(tl) = top_lvl_info {
                        obj.insert("top_level".to_string(), json!(tl.name));
                    }
                    obj.insert("height".to_string(), json!(height_mm));
                    obj.insert(
                        "area_m2".to_string(),
                        json!(((if total_slice_m2 > 1e-4 { total_slice_m2 } else { a_base_m2 }) * 1000.0).round() / 1000.0),
                    );
                    obj.insert(
                        "volume_m3".to_string(),
                        json!((vol_m3 * 1000.0).round() / 1000.0),
                    );
                    let bnd_3d: Vec<Value> = bnd_xy
                        .iter()
                        .map(|p| {
                            json!([
                                p[0] - origin_shift[0],
                                p[1] - origin_shift[1],
                                z_base - origin_shift[2]
                            ])
                        })
                        .collect();
                    obj.insert("boundary".to_string(), Value::Array(bnd_3d));
                    if !slices_out.is_empty() {
                        obj.insert("mass_slices".to_string(), Value::Array(slices_out));
                    }
                    attach_bimcraft_params(&mut obj, el, guid_to_name);
                    attach_revit_adoption_hint(&mut obj, rt_unique_id.as_deref());
                    obj.insert(
                        "extensions".to_string(),
                        json!({ "bimcraft_id": id_str, "bimcraft_guid": guid }),
                    );
                    elements_out.push(Value::Object(obj));
                }
            }
            "propertyline" => {
                let pts = extract_points2_mm(el.get("points"));
                if pts.len() >= 3 {
                    let lvl_guid = el.get("level").and_then(Value::as_str).unwrap_or("");
                    let (lvl_name, lvl_elev) = levels_by_guid
                        .get(lvl_guid)
                        .map(|l| (l.name.clone(), l.elevation))
                        .unwrap_or_else(|| (default_level_name.clone(), default_level_elev));
                    let area_m2 = (polygon_area_xy_mm2(&pts) * 1e-6 * 1000.0).round() / 1000.0;
                    let sk = rt_sync_key.unwrap_or_else(|| format!("bimcraft/property_line/{}", slug));
                    let mut obj = Map::new();
                    obj.insert("sync_key".to_string(), json!(sk));
                    obj.insert("kind".to_string(), json!("property_line"));
                    obj.insert(
                        "name".to_string(),
                        json!(el.get("name").and_then(Value::as_str).unwrap_or("Property Line")),
                    );
                    obj.insert("level".to_string(), json!(lvl_name));
                    obj.insert("area_m2".to_string(), json!(area_m2));
                    let bnd_3d: Vec<Value> = pts
                        .iter()
                        .map(|p| {
                            json!([
                                p[0] - origin_shift[0],
                                p[1] - origin_shift[1],
                                lvl_elev - origin_shift[2]
                            ])
                        })
                        .collect();
                    obj.insert("boundary".to_string(), Value::Array(bnd_3d));
                    attach_bimcraft_params(&mut obj, el, guid_to_name);
                    obj.insert(
                        "extensions".to_string(),
                        json!({ "bimcraft_id": id_str, "bimcraft_guid": guid }),
                    );
                    elements_out.push(Value::Object(obj));
                }
            }
            // Shafts are applied directly as boolean cuts to crossed floors/ceilings/roofs/toposolids.
            "shaft" => {
                *intentionally_consumed = true;
            }
            // Deliberately skip Element::Nested (avoid 2x schedule double-counting in Revit)
            // and 2D view/sheet/annotation objects (authored natively in Revit/bimplot).
            "nested" => {
                *skipped_nested_elements += 1;
                *skipped_non_model += 1;
            }
            "roomseparator" => {
                let lvl_guid = el.get("level").and_then(Value::as_str).unwrap_or("");
                let (lvl_name, lvl_elev) = levels_by_guid
                    .get(lvl_guid)
                    .map(|l| (l.name.clone(), l.elevation))
                    .unwrap_or_else(|| (default_level_name.clone(), default_level_elev));
                if let Some(rs_el) = crate::room_separators::read_bimc_room_separator(
                    id_str,
                    guid,
                    slug,
                    el,
                    rt_sync_key,
                    rt_unique_id.as_deref(),
                    &lvl_name,
                    lvl_elev,
                    origin_shift,
                ) {
                    elements_out.push(rs_el);
                }
            }
            "dimension" | "tag" | "elevation" | "section" | "sheet" | "annotation"
            | "viewport" | "text" | "spot" | "schedule" | "view3d" | "view" | "plan"
            | "ceilingplan" | "detailline" | "detail_line"
            | "filledregion" | "maskingregion" | "callout" | "legend" | "drafting"
            | "scopebox" | "referenceplane" | "refplane" | "group" | "picture"
            // Tags of BIMCraft's `Element` enum; those above without a match there come from older files.
            | "line" | "region" | "planview" | "detail" | "image" | "table" | "detailgroup"
            | "repeatingdetail" | "northarrow" | "dimension3d" | "rebardetail"
            | "panelschedule" | "project" => {
                *skipped_non_model += 1;
            }
            other => {
                let cat_label = if other.is_empty() { "unknown" } else { other };
                skipped_unsupported_3d
                    .entry(cat_label.to_string())
                    .or_default()
                    .push((*id_str).clone());
                skipped_elements.push(SkippedBimcElement {
                    bimcraft_id: (*id_str).clone(),
                    kind: cat_label.to_string(),
                    sync_key: rt_sync_key,
                    reason: format!("unsupported 3D BIMCraft category '{cat_label}'"),
                });
            }
        }
}
