use super::helpers::{curve_loop_to_pts2, deterministic_guid};
use super::write_params::{
    audit_bimc_write_completeness, base_ids_by_reader_sync_key, check_base_sections,
    deterministic_project_uid, ensure_library_entry, ensure_readonly_roundtrip_parameters,
    resolve_or_alloc_datum_slot, sanitize_and_register_bimc_parameters, source_bimcraft_guid,
};
use super::write_pass2::run_pass2;
use super::write_pass3::run_pass3;
use super::write_types::{
    apply_ir_project_info_to_bimc, build_guid_to_name_from_project, ensure_required_types_buckets,
    extract_ir_project_info, normalize_bimc_color_rgb, normalize_bimc_transparency,
    read_ir_element_thickness_mm, sync_ir_system_types_to_bimc,
};
use crate::json_mut::{array_mut, object_mut};
use bimmux_ir::errors::CliError;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};

pub(super) type WriteWallInfo = (String, String, [f64; 2], [f64; 2], f64, f64, f64, f64, bool);

pub(super) fn resolve_level(
    lvl_map: &HashMap<String, (String, f64)>,
    name: Option<&str>,
) -> (String, f64) {
    if let Some(n) = name {
        if let Some(found) = lvl_map.get(n) {
            return found.clone();
        }
    }
    lvl_map
        .values()
        .next()
        .cloned()
        .unwrap_or_else(|| (deterministic_guid("level", "Level 1"), 0.0))
}

pub(super) struct WriteCtx<'a> {
    pub(super) ir_obj: &'a Map<String, Value>,
    pub(super) unit_scale: f64,
    pub(super) diagnostics: Vec<Value>,
    pub(super) project: Map<String, Value>,
    pub(super) coord_xform: crate::drawings::CoordXform,
    pub(super) next_id: u64,
    pub(super) existing_id_by_sync_key: HashMap<String, String>,
    pub(super) existing_id_by_guid: crate::guids::GuidIndex,
    pub(super) existing_grid_id_by_name: HashMap<String, String>,
    pub(super) level_guid_by_name: HashMap<String, (String, f64)>,
    pub(super) wall_info_by_sync_key: HashMap<String, WriteWallInfo>,
    pub(super) host_guid_by_sync_key: HashMap<String, String>,
    pub(super) curtain_openings_by_wall_id: HashMap<String, Vec<[i64; 2]>>,
    pub(super) base_guid_to_name: HashMap<String, String>,
    pub(super) ir_elements: &'a [Value],
    pub(super) family_def_by_key: HashMap<String, &'a Value>,
    pub(super) family_def_by_name: HashMap<String, &'a Value>,
    pub(super) base_type_thickness: HashMap<(String, String), f64>,
    pub(super) ir_elem_thickness_by_type: HashMap<(String, String), f64>,
    pub(super) ir_sys_type_thickness: HashMap<(String, String), f64>,
    pub(super) fallback_warned_types: HashSet<(String, String)>,
    pub(super) write_shaft_ctx: crate::shafts::WriteBaseShaftContext,
    pub(super) written_count: usize,
    pub(super) updated_count: usize,
    pub(super) written_elem_id_by_ir_idx: HashMap<usize, String>,
}

#[derive(Default)]
pub struct BimcWriteOptions {
    pub base_sidecar: Option<crate::drawings::identity::DrawingSidecar>,
    pub prune_drawings: bool,
}

pub struct BimcWriteResult {
    pub project: Value,
    pub written: usize,
    pub updated: usize,
    pub skipped: usize,
    pub empty_body: usize,
    pub drawings_written: usize,
    pub drawings_updated: usize,
    pub drawings_pruned: usize,
    pub sidecar: Option<crate::drawings::identity::DrawingSidecar>,
    pub diagnostics: Vec<Value>,
}

#[allow(dead_code)]
pub fn convert_ir_to_bimc_project(
    ir: &Value,
    base_project: Option<Value>,
    project_name: Option<&str>,
) -> Result<(Value, usize, usize), CliError> {
    let res = convert_ir_to_bimc_project_with_diagnostics(ir, base_project, project_name)?;
    Ok((res.project, res.written, res.updated))
}

pub fn convert_ir_to_bimc_project_with_diagnostics(
    ir: &Value,
    base_project: Option<Value>,
    project_name: Option<&str>,
) -> Result<BimcWriteResult, CliError> {
    convert_ir_to_bimc_project_with_options(
        ir,
        base_project,
        project_name,
        BimcWriteOptions::default(),
    )
}

pub fn convert_ir_to_bimc_project_with_options(
    ir: &Value,
    base_project: Option<Value>,
    project_name: Option<&str>,
    options: BimcWriteOptions,
) -> Result<BimcWriteResult, CliError> {
    let ir_obj = ir.as_object().ok_or_else(|| {
        CliError::validation(
            "INVALID_IR",
            "Scene/BIM IR root must be a JSON object.",
            "Pipe output of `bimmux pull` or a valid Scene/BIM IR JSON file.",
            None,
        )
    })?;
    let unit_scale = match ir_obj.get("units").and_then(Value::as_str).unwrap_or("mm") {
        "m" => 1000.0,
        _ => 1.0,
    };

    let mut diagnostics: Vec<Value> = Vec::new();
    let has_base = base_project.is_some();
    let ir_project_info = extract_ir_project_info(ir_obj);
    let source_id_str = ir_obj
        .get("source")
        .and_then(|s| s.get("id"))
        .and_then(Value::as_str)
        .unwrap_or("bimmux");
    let pname = project_name
        .map(str::to_string)
        .or_else(|| ir_project_info.as_ref().and_then(|pi| pi.name.clone()))
        .or_else(|| {
            ir_obj
                .get("source")
                .and_then(|s| s.get("id"))
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| "Bimmux Roundtrip".to_string());

    let reader_ids = base_project
        .as_ref()
        .map(base_ids_by_reader_sync_key)
        .unwrap_or_default();
    let mut project = match base_project {
        Some(Value::Object(mut m)) => {
            check_base_sections(&m)?;
            if !m.get("uid").is_some_and(Value::is_u64) {
                m.insert(
                    "uid".to_string(),
                    json!(deterministic_project_uid(ir_obj, &pname)),
                );
            }
            if project_name.is_none() {
                if let Some(ref pi_name) = ir_project_info.as_ref().and_then(|pi| pi.name.clone()) {
                    m.insert("name".to_string(), json!(pi_name));
                }
            }
            ensure_required_types_buckets(&mut m);
            m
        }
        _ => {
            let mut m = Map::new();
            m.insert("format".to_string(), json!(22));
            m.insert("name".to_string(), json!(pname));
            m.insert(
                "uid".to_string(),
                json!(deterministic_project_uid(ir_obj, &pname)),
            );
            m.insert("next_id".to_string(), json!(100000));
            m.insert("units".to_string(), json!("mm"));
            m.insert("materials".to_string(), Value::Object(Map::new()));
            m.insert(
                "types".to_string(),
                json!({
                    "wall": {},
                    "floor": {},
                    "door": {},
                    "window": {},
                    "column": {},
                    "roof": {},
                    "ceiling": {},
                    "railing": {},
                    "toposolid": {}
                }),
            );
            m.insert("families".to_string(), Value::Object(Map::new()));
            m.insert("library".to_string(), Value::Object(Map::new()));
            m.insert("parameters".to_string(), Value::Object(Map::new()));
            m.insert("elements".to_string(), Value::Object(Map::new()));
            if let Some(coords) = ir_obj
                .get("extensions")
                .and_then(|x| x.get("bimcraft_coordinates"))
            {
                m.insert("coordinates".to_string(), coords.clone());
            }
            m
        }
    };

    let coord_xform =
        crate::drawings::CoordXform::from_ir_and_project(ir_obj, &project, unit_scale);

    let mut next_id: u64 = project
        .get("next_id")
        .and_then(Value::as_u64)
        .unwrap_or(100000)
        .max(100000);

    // Older bimmux versions wrote areas, which BIMCraft cannot open: a base with them would spoil the result again.
    if let Some(elems) = project.get_mut("elements").and_then(Value::as_object_mut) {
        let before = elems.len();
        elems.retain(|_, e| e.get("category").and_then(Value::as_str) != Some("area"));
        let removed = before - elems.len();
        if removed > 0 {
            diagnostics.push(json!({
                "filter": "bimmux-bimcraft",
                "level": "warn",
                "code": "BIMCRAFT_BASE_AREAS_REMOVED",
                "message": format!(
                    "Left out {removed} 'area' record(s) of the base project: BIMCraft has no area element and cannot open a file with one."
                ),
                "metrics": { "count": removed }
            }));
        }
    }

    // Index existing elements by stored or reader-made sync_key, guid, and level/grid name (when merging onto --base)
    let mut existing_id_by_sync_key: HashMap<String, String> = HashMap::new();
    let mut existing_id_by_guid = crate::guids::GuidIndex::default();
    let mut existing_level_id_by_name: HashMap<String, String> = HashMap::new();
    let mut existing_grid_id_by_name: HashMap<String, String> = HashMap::new();
    let mut level_guid_by_name: HashMap<String, (String, f64)> = HashMap::new();
    let mut level_guid_by_sync_key: HashMap<String, String> = HashMap::new();
    // (wall_id, wall_guid, bimc_start, bimc_end, arc_deg, loc_to_mid_ratio, base_z, base_offset, is_curtain)
    let wall_info_by_sync_key: HashMap<String, WriteWallInfo> = HashMap::new();
    let host_guid_by_sync_key: HashMap<String, String> = HashMap::new();
    let curtain_openings_by_wall_id: HashMap<String, Vec<[i64; 2]>> = HashMap::new();

    let base_guid_to_name = build_guid_to_name_from_project(&project);
    if let Some(elems) = project.get("elements").and_then(Value::as_object) {
        for (id_s, el) in elems {
            if let Ok(n) = id_s.parse::<u64>() {
                next_id = next_id.max(n + 1);
            }
            let g = el.get("guid").and_then(Value::as_str).unwrap_or("");
            if !g.is_empty() {
                existing_id_by_guid.insert_base(g.to_string(), id_s.clone());
            }
            if let Some(params_obj) = el.get("params").and_then(Value::as_object) {
                for (pk, pv) in params_obj {
                    let pname = base_guid_to_name
                        .get(pk)
                        .map(String::as_str)
                        .unwrap_or(pk.as_str());
                    if pname.eq_ignore_ascii_case("bimmux_sync_key")
                        || pname.eq_ignore_ascii_case("bimpipe_sync_key")
                    {
                        if let Some(sk) = pv.as_str() {
                            existing_id_by_sync_key.insert(sk.to_string(), id_s.clone());
                        }
                    }
                }
            }
            let cat = el.get("category").and_then(Value::as_str).unwrap_or("");
            if cat == "level" {
                if let (Some(name), Some(elev)) = (
                    el.get("name").and_then(Value::as_str),
                    el.get("elevation").and_then(Value::as_f64),
                ) {
                    existing_level_id_by_name.insert(name.to_string(), id_s.clone());
                    if !g.is_empty() {
                        level_guid_by_name.insert(name.to_string(), (g.to_string(), elev));
                    }
                }
            } else if cat == "grid" {
                if let Some(name) = el.get("name").and_then(Value::as_str) {
                    existing_grid_id_by_name.insert(name.to_string(), id_s.clone());
                }
            }
        }
        for (sk, id_s) in reader_ids {
            if elems.contains_key(&id_s) {
                existing_id_by_sync_key.entry(sk).or_insert(id_s);
            }
        }
    }

    ensure_readonly_roundtrip_parameters(&mut project, &mut next_id, &mut diagnostics);

    // Ensure IR materials & system_types are present in project
    if let Some(mats) = ir_obj.get("materials").and_then(Value::as_array) {
        for m in mats {
            let Some(name) = m.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
                continue;
            };
            let lib = object_mut(&mut project, "library");
            let _ = ensure_library_entry(lib, &mut next_id, "material", name);
            let mats_map = object_mut(&mut project, "materials");
            mats_map.entry(name.to_string()).or_insert_with(|| {
                let mut mo = Map::new();
                mo.insert(
                    "color".to_string(),
                    json!(normalize_bimc_color_rgb(m.get("color_rgb"))),
                );
                if let Some(tr) = normalize_bimc_transparency(m.get("transparency")) {
                    if tr > 0 {
                        mo.insert("transparency".to_string(), json!(tr));
                    }
                }
                if let Some(d) = m
                    .get("density_kg_m3")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite() && *v > 0.0)
                {
                    mo.insert("density".to_string(), json!(d));
                }
                Value::Object(mo)
            });
        }
    }

    let raw_ir_elements = ir_obj
        .get("elements")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let untransformed_elements =
        crate::drawings::untransform_ir_elements_for_write(raw_ir_elements, unit_scale, &coord_xform);
    let ir_elements: &[Value] = &untransformed_elements;
    for sk in ir_elements.iter().filter_map(|el| el.get("sync_key")?.as_str()) {
        if let Some(id) = existing_id_by_sync_key.get(sk) {
            existing_id_by_guid.reserve_id(id, sk);
        }
    }
    let ir_elements =
        crate::shafts::promote_split_parts(ir_elements, &existing_id_by_guid, &mut diagnostics);
    let ir_elements: &[Value] = &ir_elements;

    // Index IR family_definitions by key and by name for door/window/component reconstruction.
    let mut family_def_by_key: HashMap<String, &Value> = HashMap::new();
    let mut family_def_by_name: HashMap<String, &Value> = HashMap::new();
    if let Some(fdefs) = ir_obj.get("family_definitions").and_then(Value::as_array) {
        for fd in fdefs {
            if let Some(k) = fd.get("key").and_then(Value::as_str) {
                family_def_by_key.insert(k.to_string(), fd);
            }
            if let Some(n) = fd.get("name").and_then(Value::as_str) {
                family_def_by_name.insert(n.to_string(), fd);
            }
        }
    }

    // Snapshot pre-existing --base wall/floor/roof/ceiling type thicknesses before syncing IR types.
    let mut base_type_thickness: HashMap<(String, String), f64> = HashMap::new();
    if let Some(types_obj) = project.get("types").and_then(Value::as_object) {
        for kind in ["wall", "floor", "roof", "ceiling"] {
            if let Some(kmap) = types_obj.get(kind).and_then(Value::as_object) {
                for (tname, tval) in kmap {
                    if let Some(th) = tval
                        .get("thickness")
                        .and_then(Value::as_f64)
                        .filter(|v| v.is_finite() && *v > 0.0)
                    {
                        base_type_thickness.insert((kind.to_string(), tname.clone()), th);
                    }
                }
            }
        }
    }

    // Pre-scan explicit IR element thicknesses and system_types thicknesses by (kind, type_name)
    // so shared types always receive their true thickness regardless of element iteration order.
    let mut ir_elem_thickness_by_type: HashMap<(String, String), f64> = HashMap::new();
    for el in ir_elements {
        let kind = el.get("kind").and_then(Value::as_str).unwrap_or("");
        if !matches!(kind, "wall" | "floor" | "roof" | "ceiling") {
            continue;
        }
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
        if let Some(th) = read_ir_element_thickness_mm(el, unit_scale) {
            ir_elem_thickness_by_type
                .entry((kind.to_string(), type_name.to_string()))
                .or_insert(th);
        }
    }

    let mut ir_sys_type_thickness: HashMap<(String, String), f64> = HashMap::new();
    if let Some(stypes) = ir_obj.get("system_types").and_then(Value::as_array) {
        for st in stypes {
            let kind = st.get("kind").and_then(Value::as_str).unwrap_or("");
            if !matches!(kind, "wall" | "floor" | "roof" | "ceiling") {
                continue;
            }
            let Some(name) = st.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
                continue;
            };
            let layer_sum: f64 = st
                .get("layers")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|l| l.get("thickness_mm").and_then(Value::as_f64))
                        .filter(|v| v.is_finite() && *v >= 0.0)
                        .sum()
                })
                .unwrap_or(0.0);
            let th_opt = if layer_sum > 0.0 {
                Some(layer_sum)
            } else {
                st.get("thickness_mm")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite() && *v > 0.0)
            };
            if let Some(th) = th_opt {
                ir_sys_type_thickness
                    .entry((kind.to_string(), name.to_string()))
                    .or_insert(th);
            }
        }
    }

    let mut fallback_warned_types: HashSet<(String, String)> = HashSet::new();

    if let Some(ref pi) = ir_project_info {
        apply_ir_project_info_to_bimc(pi, &mut project, &mut next_id, source_id_str);
    }

    sync_ir_system_types_to_bimc(
        ir_obj,
        ir_elements,
        &ir_elem_thickness_by_type,
        &mut fallback_warned_types,
        &mut project,
        &mut next_id,
        &mut diagnostics,
    );
    crate::toposolid::sync_toposolid_system_types_to_bimc(
        ir_obj,
        &mut project,
        &mut next_id,
        ensure_library_entry,
    );

    let write_shaft_ctx = crate::shafts::WriteBaseShaftContext::from_project(
        &project,
        ir_elements,
        unit_scale,
        curve_loop_to_pts2,
    );

    let mut written_count = 0usize;
    let mut updated_count = 0usize;
    let mut written_elem_id_by_ir_idx: HashMap<usize, String> = HashMap::new();

    // Pass 1: Levels (so hosts & elements can reference level GUIDs)
    for (ir_idx, el) in ir_elements.iter().enumerate() {
        if el.get("kind").and_then(Value::as_str) != Some("level") {
            continue;
        }
        let sk = el.get("sync_key").and_then(Value::as_str).unwrap_or("");
        let name = el.get("name").and_then(Value::as_str).unwrap_or("Level 1");
        let elev = el.get("elevation").and_then(Value::as_f64).unwrap_or(0.0) * unit_scale;

        let (id_str, guid, is_upd) = resolve_or_alloc_datum_slot(
            &mut project,
            &mut next_id,
            name,
            sk,
            el,
            &existing_level_id_by_name,
            &existing_id_by_sync_key,
            &existing_id_by_guid,
            "level",
        );
        let mut rec = project
            .get("elements")
            .and_then(Value::as_object)
            .and_then(|m| m.get(&id_str))
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        rec.insert("guid".to_string(), json!(guid));
        rec.insert("category".to_string(), json!("level"));
        rec.insert("name".to_string(), json!(name));
        rec.insert("elevation".to_string(), json!(elev));
        // BIMCraft Level has deny_unknown_fields and no `params` field.
        rec.remove("params");

        existing_level_id_by_name.insert(name.to_string(), id_str.clone());
        if !sk.is_empty() {
            level_guid_by_sync_key.insert(sk.to_string(), guid.clone());
        }
        level_guid_by_name.insert(name.to_string(), (guid, elev));
        written_elem_id_by_ir_idx.insert(ir_idx, id_str.clone());
        object_mut(&mut project, "elements").insert(id_str, Value::Object(rec));
        written_count += 1;
        if is_upd {
            updated_count += 1;
        }
    }

    // Ensure at least one default level exists
    if level_guid_by_name.is_empty() {
        let g = existing_id_by_guid.claim_generated("level", "Level 1");
        while project
            .get("elements")
            .and_then(Value::as_object)
            .is_some_and(|m| m.contains_key(&next_id.to_string()))
            || project
                .get("library")
                .and_then(Value::as_object)
                .is_some_and(|m| m.contains_key(&next_id.to_string()))
        {
            next_id += 1;
        }
        let id_s = next_id.to_string();
        next_id += 1;
        object_mut(&mut project, "elements")
            .insert(
                id_s,
                json!({
                    "guid": g,
                    "category": "level",
                    "name": "Level 1",
                    "elevation": 0.0
                }),
            );
        level_guid_by_name.insert("Level 1".to_string(), (g, 0.0));
    }


    let mut write_ctx = WriteCtx {
        ir_obj,
        unit_scale,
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
        curtain_openings_by_wall_id,
        base_guid_to_name,
        ir_elements,
        family_def_by_key,
        family_def_by_name,
        base_type_thickness,
        ir_elem_thickness_by_type,
        ir_sys_type_thickness,
        fallback_warned_types,
        write_shaft_ctx,
        written_count,
        updated_count,
        written_elem_id_by_ir_idx,
    };

    run_pass2(&mut write_ctx);
    run_pass3(&mut write_ctx);

    let WriteCtx {
        mut diagnostics,
        mut project,
        coord_xform,
        mut next_id,
        existing_id_by_sync_key,
        existing_id_by_guid,
        level_guid_by_name,
        host_guid_by_sync_key,
        curtain_openings_by_wall_id,
        family_def_by_key,
        family_def_by_name,
        written_count,
        updated_count,
        written_elem_id_by_ir_idx,
        ..
    } = write_ctx;

    // Post-pass 1: register curtain panel openings on host curtain walls so panels don't overlap doors/windows.
    if !curtain_openings_by_wall_id.is_empty() {
        if let Some(elems) = project.get_mut("elements").and_then(Value::as_object_mut) {
            for (wall_id, cells) in curtain_openings_by_wall_id {
                if let Some(w_obj) = elems.get_mut(&wall_id).and_then(Value::as_object_mut) {
                    let curtain_obj = object_mut(w_obj, "curtain");
                    let openings_arr = array_mut(curtain_obj, "openings");
                    for [c, r] in cells {
                        let entry = json!([c, r]);
                        if !openings_arr.contains(&entry) {
                            openings_arr.push(entry);
                        }
                    }
                }
            }
        }
    }

    // Post-pass 2: sanitize all project parameter categories against BIMCraft's PARAMETER_CATEGORIES
    // and ensure custom instance parameters stamped onto elements are registered with valid categories/kinds.
    sanitize_and_register_bimc_parameters(&mut project, &mut next_id, &mut diagnostics);

    // Post-pass 3 (safety net): audit every IR element for silent drops or empty-body writes.
    let (skipped_count, empty_body_count) = audit_bimc_write_completeness(
        ir_elements,
        &written_elem_id_by_ir_idx,
        &family_def_by_key,
        &family_def_by_name,
        &project,
        &mut diagnostics,
    );

    // Post-pass 4: Apply IR v0.4 annotation_types[] and drawings (views, items, sidecar, prune).
    let base_guid_to_name_for_drawings = build_guid_to_name_from_project(&project);
    let mut target_guid_by_sync_key: HashMap<String, String> = HashMap::new();
    if let Some(elems) = project.get("elements").and_then(Value::as_object) {
        for (sk, id_s) in &existing_id_by_sync_key {
            if let Some(g) = elems
                .get(id_s)
                .and_then(|e| e.get("guid"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                target_guid_by_sync_key.insert(sk.clone(), g.to_string());
            }
        }
        for el in elems.values() {
            let Some(g) = el.get("guid").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
                continue;
            };
            if let Some(params_obj) = el.get("params").and_then(Value::as_object) {
                for (pk, pv) in params_obj {
                    let pname = base_guid_to_name_for_drawings
                        .get(pk)
                        .map(String::as_str)
                        .unwrap_or(pk.as_str());
                    if pname.eq_ignore_ascii_case("bimmux_sync_key")
                        || pname.eq_ignore_ascii_case("bimpipe_sync_key")
                    {
                        if let Some(sk) = pv.as_str().filter(|s| !s.is_empty()) {
                            target_guid_by_sync_key.insert(sk.to_string(), g.to_string());
                        }
                    }
                }
            }
        }
        for (ir_idx, el) in ir_elements.iter().enumerate() {
            let Some(sk) = el.get("sync_key").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
                continue;
            };
            if let Some(id_s) = written_elem_id_by_ir_idx.get(&ir_idx).filter(|s| !s.is_empty()) {
                if let Some(g) = elems
                    .get(id_s)
                    .and_then(|e| e.get("guid"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    target_guid_by_sync_key.insert(sk.to_string(), g.to_string());
                    continue;
                }
            }
            if let Some(src_g) = source_bimcraft_guid(el) {
                if elems.values().any(|e| {
                    e.get("guid")
                        .and_then(Value::as_str)
                        .is_some_and(|eg| crate::drawings::identity::same_guid(eg, src_g))
                }) {
                    target_guid_by_sync_key
                        .entry(sk.to_string())
                        .or_insert_with(|| src_g.to_string());
                }
            }
        }
    }
    for (sk, g) in &level_guid_by_sync_key {
        target_guid_by_sync_key.insert(sk.clone(), g.clone());
    }
    for (sk, g) in &host_guid_by_sync_key {
        target_guid_by_sync_key.insert(sk.clone(), g.clone());
    }

    let drawings_res = crate::drawings::apply_drawings_doc(
        ir_obj,
        &mut project,
        &mut next_id,
        &level_guid_by_name,
        &level_guid_by_sync_key,
        &target_guid_by_sync_key,
        &base_guid_to_name_for_drawings,
        options.base_sidecar.as_ref(),
        options.prune_drawings,
        &existing_id_by_guid,
        &coord_xform,
        unit_scale,
        &mut diagnostics,
    )?;

    let _ = has_base;
    project.insert("next_id".to_string(), json!(next_id));
    Ok(BimcWriteResult {
        project: Value::Object(project),
        written: written_count,
        updated: updated_count,
        skipped: skipped_count,
        empty_body: empty_body_count,
        drawings_written: drawings_res.written,
        drawings_updated: drawings_res.updated,
        drawings_pruned: drawings_res.pruned,
        sidecar: drawings_res.sidecar,
        diagnostics,
    })
}
