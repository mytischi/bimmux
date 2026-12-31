use super::family_emit::{
    collect_canonical_shared_nested, emit_family_definition_recursive, extract_roundtrip_identity,
};
use super::helpers::{
    assign_unique_datum_key, get_point2, resolve_bimc_height, sanitize_key_token, short_guid_slug,
    stable_datum_slug, strip_family_prefix, FlightHostInfo, LevelInfo, WallInfo,
};
use super::openings::{
    build_project_opening_family_definition, pick_project_opening_family_name, ProjectOpeningType,
};
use super::read_post::{
    emit_skipped_element_diagnostics, stamp_lossy_tags_and_summary, SkippedBimcElement,
};
use super::read_spatial::convert_spatial_element;
use super::read_structure::convert_structural_element;
use super::rooms_stairs::extract_bimc_stair_flights;
use super::wall_profile::{offset_wall_line, plain_wall_middle_offset, wall_length, Arc2d, WallTypeGeom};
use super::read_bimc_json;
use crate::curtain::{grid_plane_offset, middle_offset, CellFamilies, CurtainPlan, CurtainTypes};
use bimmux_ir::errors::CliError;
use bimmux_workspace::family_map::{apply_family_map_to_ir, ResolvedFamilyMap};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

pub(super) type RoomBoundSeg = ([f64; 2], [f64; 2], f64);

pub(super) struct ReadElem<'a> {
    pub(super) id_str: &'a String,
    pub(super) el: &'a Value,
    pub(super) cat: &'a str,
    pub(super) guid: &'a str,
    pub(super) slug: &'a str,
    pub(super) rt_sync_key: Option<String>,
    pub(super) rt_unique_id: Option<String>,
}

pub(super) struct ReadCtx<'a> {
    pub(super) root: &'a Map<String, Value>,
    pub(super) source_id: String,
    pub(super) guid_to_name: HashMap<String, String>,
    pub(super) column_type_dims_mm: HashMap<String, (f64, f64, bool)>,
    pub(super) ramp_types: HashMap<String, crate::ramps::RampTypeInfo>,
    pub(super) has_project_ramp_types: bool,
    pub(super) stair_type_waist_mm: HashMap<String, f64>,
    pub(super) structural_column_type_dims_mm: HashMap<String, (f64, f64, bool)>,
    pub(super) project_door_types: BTreeMap<String, ProjectOpeningType>,
    pub(super) project_door_type_by_guid: HashMap<String, String>,
    pub(super) project_window_types: BTreeMap<String, ProjectOpeningType>,
    pub(super) project_window_type_by_guid: HashMap<String, String>,
    pub(super) levels_by_guid: HashMap<String, LevelInfo>,
    pub(super) default_level_name: String,
    pub(super) default_level_elev: f64,
    pub(super) grid_keys_by_guid: HashMap<String, String>,
    pub(super) railing_types: crate::railings::BimcraftRailingTypes,
    pub(super) curtain_plans: HashMap<String, CurtainPlan>,
    pub(super) walls_by_guid: HashMap<String, WallInfo>,
    pub(super) flight_hosts_by_guid: HashMap<String, FlightHostInfo>,
    pub(super) host_sync_keys_by_guid: HashMap<String, String>,
    pub(super) room_bounds_by_level: HashMap<String, Vec<RoomBoundSeg>>,
    pub(super) area_bounds_by_level_scheme: HashMap<(String, String), Vec<RoomBoundSeg>>,
    pub(super) room_arcs_by_level: HashMap<String, Vec<([f64; 2], f64)>>,
    pub(super) room_area_at_finish: bool,
    pub(super) origin_shift: [f64; 3],
    pub(super) elements_out: Vec<Value>,
    pub(super) referenced_families: BTreeSet<String>,
    pub(super) referenced_project_door_types: BTreeSet<String>,
    pub(super) referenced_project_window_types: BTreeSet<String>,
    pub(super) face_hosted_families: BTreeSet<String>,
    pub(super) cell_families: CellFamilies,
    pub(super) curtain_fam_to_orig: HashMap<String, String>,
    pub(super) curtain_variants_by_orig: HashMap<String, BTreeSet<String>>,
    pub(super) families_in: Option<&'a Map<String, Value>>,
    pub(super) project_door_fam_name: String,
    pub(super) project_window_fam_name: String,
    pub(super) diagnostics_out: Vec<Value>,
    pub(super) slab_type_thick_mm: HashMap<(String, String), f64>,
    pub(super) model_shafts: Vec<crate::shafts::ShaftInfo>,
    pub(super) skipped_non_model: usize,
    pub(super) skipped_nested_elements: usize,
    pub(super) skipped_unsupported_3d: BTreeMap<String, Vec<String>>,
    pub(super) skipped_elements: Vec<SkippedBimcElement>,
    pub(super) intentionally_consumed: bool,
    pub(super) unenclosed_rooms: Vec<Value>,
    pub(super) unenclosed_areas: Vec<Value>,
}

#[allow(dead_code)]
pub fn convert_bimc_file(
    path: &Path,
    family_map: Option<&ResolvedFamilyMap>,
    origin_mode: &str,
    only_ids: Option<&HashSet<String>>,
    include_unused_families: bool,
) -> Result<Value, CliError> {
    convert_bimc_file_with_drawings(
        path,
        family_map,
        origin_mode,
        only_ids,
        include_unused_families,
        false,
    )
}

pub fn convert_bimc_file_with_drawings(
    path: &Path,
    family_map: Option<&ResolvedFamilyMap>,
    origin_mode: &str,
    only_ids: Option<&HashSet<String>>,
    include_unused_families: bool,
    include_drawings: bool,
) -> Result<Value, CliError> {
    let project = read_bimc_json(path)?;
    let sidecar = if include_drawings {
        crate::drawings::identity::load_sidecar(path)?
    } else {
        None
    };
    convert_bimc_project_with_drawings(
        &project,
        Some(path),
        family_map,
        origin_mode,
        only_ids,
        include_unused_families,
        include_drawings,
        sidecar.as_ref(),
    )
}

pub fn convert_bimc_project(
    project: &Value,
    source_path: Option<&Path>,
    family_map: Option<&ResolvedFamilyMap>,
    origin_mode: &str,
    only_ids: Option<&HashSet<String>>,
    include_unused_families: bool,
) -> Result<Value, CliError> {
    convert_bimc_project_with_drawings(
        project,
        source_path,
        family_map,
        origin_mode,
        only_ids,
        include_unused_families,
        false,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn convert_bimc_project_with_drawings(
    project: &Value,
    source_path: Option<&Path>,
    family_map: Option<&ResolvedFamilyMap>,
    origin_mode: &str,
    only_ids: Option<&HashSet<String>>,
    include_unused_families: bool,
    include_drawings: bool,
    sidecar: Option<&crate::drawings::identity::DrawingSidecar>,
) -> Result<Value, CliError> {
    let root = project.as_object().ok_or_else(|| {
        CliError::validation(
            "INVALID_BIMC",
            "BIMCraft project root must be a JSON object.",
            "Pass a valid .bimc project file.",
            None,
        )
    })?;

    let project_uid = root
        .get("uid")
        .map(|v| match v {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            _ => "default".to_string(),
        })
        .unwrap_or_else(|| "default".to_string());
    let source_id = format!("bimcraft:{}", sanitize_key_token(&project_uid));

    // 1. Build GUID -> (kind, name) index from `library`
    let mut guid_to_name: HashMap<String, String> = HashMap::new();
    let mut guid_to_kind: HashMap<String, String> = HashMap::new();
    if let Some(lib_obj) = root.get("library").and_then(Value::as_object) {
        for entry in lib_obj.values() {
            if let (Some(g), Some(n)) = (
                entry.get("guid").and_then(Value::as_str),
                entry.get("name").and_then(Value::as_str),
            ) {
                guid_to_name.insert(g.to_string(), n.to_string());
                if let Some(k) = entry.get("kind").and_then(Value::as_str) {
                    guid_to_kind.insert(g.to_string(), k.to_string());
                }
            }
        }
    }

    // 2. Materials
    let mut materials_out: Vec<Value> = Vec::new();
    if let Some(mats_obj) = root.get("materials").and_then(Value::as_object) {
        for (mat_name, mat_val) in mats_obj {
            let mut m = Map::new();
            m.insert("name".to_string(), json!(mat_name));
            if let Some(rgb) = mat_val.get("color").and_then(Value::as_array) {
                if rgb.len() == 3 {
                    m.insert("color_rgb".to_string(), Value::Array(rgb.clone()));
                }
            }
            if let Some(tr) = mat_val.get("transparency").and_then(Value::as_f64) {
                let pct = if tr <= 1.0 && tr > 0.0 {
                    (tr * 100.0).round() as i64
                } else {
                    tr.round() as i64
                };
                m.insert("transparency".to_string(), json!(pct.clamp(0, 100)));
            }
            if let Some(d) = mat_val.get("density").and_then(Value::as_f64) {
                if d >= 0.0 {
                    m.insert("density_kg_m3".to_string(), json!(d));
                }
            }
            materials_out.push(Value::Object(m));
        }
    }

    // 3. Compound System Types (`types.wall`, `types.floor`, `types.roof`, `types.ceiling`)
    let mut system_types_out: Vec<Value> = Vec::new();
    let mut wall_type_thick_mm: HashMap<String, f64> = HashMap::new();
    let mut wall_type_geom: HashMap<String, WallTypeGeom> = HashMap::new();
    let mut column_type_dims_mm: HashMap<String, (f64, f64, bool)> = HashMap::new();
    let (ramp_types, has_project_ramp_types) = crate::ramps::collect_ramp_types(root);
    let mut stair_type_waist_mm: HashMap<String, f64> = HashMap::new();
    let mut structural_column_type_dims_mm: HashMap<String, (f64, f64, bool)> = HashMap::new();
    let mut project_door_types: BTreeMap<String, ProjectOpeningType> = BTreeMap::new();
    let mut project_door_type_by_guid: HashMap<String, String> = HashMap::new();
    let mut project_window_types: BTreeMap<String, ProjectOpeningType> = BTreeMap::new();
    let mut project_window_type_by_guid: HashMap<String, String> = HashMap::new();
    if let Some(types_obj) = root.get("types").and_then(Value::as_object) {
        if let Some(stair_types) = types_obj.get("stair").and_then(Value::as_object) {
            for (t_name, t_val) in stair_types {
                if let Some(w) = t_val.get("waist").and_then(Value::as_f64).filter(|v| *v > 0.0) {
                    stair_type_waist_mm.insert(t_name.clone(), w);
                    if let Some(g) = t_val.get("guid").and_then(Value::as_str) {
                        stair_type_waist_mm.insert(g.to_string(), w);
                    }
                }
            }
        }
        let read_opening_types = |bucket: &str,
                                  out: &mut BTreeMap<String, ProjectOpeningType>,
                                  by_guid: &mut HashMap<String, String>| {
            if let Some(op_types) = types_obj.get(bucket).and_then(Value::as_object) {
                for (t_name, t_val) in op_types {
                    let w = t_val
                        .get("width")
                        .and_then(Value::as_f64)
                        .filter(|v| v.is_finite() && *v > 0.0);
                    let h = t_val
                        .get("height")
                        .and_then(Value::as_f64)
                        .filter(|v| v.is_finite() && *v > 0.0);
                    let sill = t_val
                        .get("sill")
                        .and_then(Value::as_f64)
                        .filter(|v| v.is_finite());
                    let operation = t_val
                        .get("operation")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    if let (Some(width_mm), Some(height_mm)) = (w, h) {
                        out.insert(
                            t_name.clone(),
                            ProjectOpeningType {
                                width_mm,
                                height_mm,
                                sill_mm: sill,
                                operation,
                            },
                        );
                        if let Some(g) = t_val.get("guid").and_then(Value::as_str) {
                            by_guid.insert(g.to_string(), t_name.clone());
                        }
                    }
                }
            }
        };
        read_opening_types("door", &mut project_door_types, &mut project_door_type_by_guid);
        read_opening_types(
            "window",
            &mut project_window_types,
            &mut project_window_type_by_guid,
        );
        let read_col_types = |bucket: &str, out: &mut HashMap<String, (f64, f64, bool)>| {
            if let Some(col_types) = types_obj.get(bucket).and_then(Value::as_object) {
                for (t_name, t_val) in col_types {
                    let is_round = t_val.get("round").and_then(Value::as_bool).unwrap_or(false);
                    let w = t_val
                        .get("width")
                        .and_then(Value::as_f64)
                        .filter(|v| v.is_finite() && *v > 0.0);
                    let d = t_val
                        .get("depth")
                        .and_then(Value::as_f64)
                        .filter(|v| v.is_finite() && *v > 0.0);
                    let dims = match (w, d) {
                        (Some(wv), Some(dv)) => Some((wv, dv, is_round)),
                        (Some(wv), None) if is_round => Some((wv, wv, true)),
                        _ => None,
                    };
                    if let Some(triple) = dims {
                        out.insert(t_name.clone(), triple);
                        if let Some(g) = t_val.get("guid").and_then(Value::as_str) {
                            out.insert(g.to_string(), triple);
                        }
                    }
                }
            }
        };
        read_col_types("column", &mut column_type_dims_mm);
        read_col_types("structural_column", &mut structural_column_type_dims_mm);
        read_col_types("structuralcolumn", &mut structural_column_type_dims_mm);
        for sys_kind in ["wall", "floor", "roof", "ceiling", "toposolid"] {
            if let Some(kind_map) = types_obj.get(sys_kind).and_then(Value::as_object) {
                for (t_name, t_val) in kind_map {
                    if sys_kind == "wall" {
                        // Curtain wall types come from `CurtainTypes::read`, with their mullions and panels.
                        if t_val.get("curtain").is_some_and(Value::is_object) {
                            continue;
                        }
                    }

                    let mut st = Map::new();
                    st.insert("kind".to_string(), json!(sys_kind));
                    st.insert("name".to_string(), json!(t_name));
                    let mut sum_layer_th = 0.0f64;
                    if let Some(th) = t_val.get("thickness").and_then(Value::as_f64) {
                        if th > 0.0 {
                            st.insert("thickness_mm".to_string(), json!(th));
                            sum_layer_th = th;
                        }
                    }
                    let mut core_span_opt: Option<(f64, f64)> = None;
                    if let Some(layers) = t_val.get("layers").and_then(Value::as_array) {
                        let mut out_layers = Vec::new();
                        let mut layers_acc = 0.0f64;
                        for l in layers {
                            let fn_raw = l
                                .get("function")
                                .and_then(Value::as_str)
                                .unwrap_or("structure")
                                .to_ascii_lowercase();
                            let norm_fn = match fn_raw.as_str() {
                                "structure" | "substrate" | "thermal" | "membrane" | "finish"
                                | "finish1" | "finish2" => fn_raw,
                                "insulation" => "thermal".to_string(),
                                _ => "structure".to_string(),
                            };
                            let thick = l.get("thickness").and_then(Value::as_f64).unwrap_or(0.0).max(0.0);
                            if norm_fn == "structure" {
                                core_span_opt = Some((
                                    core_span_opt.map_or(layers_acc, |c| c.0),
                                    layers_acc + thick,
                                ));
                            }
                            layers_acc += thick;
                            let mut lo = Map::new();
                            lo.insert("function".to_string(), json!(norm_fn));
                            lo.insert("thickness_mm".to_string(), json!(thick));
                            if let Some(m_ref) = l.get("material").and_then(Value::as_str) {
                                let resolved = guid_to_name
                                    .get(m_ref)
                                    .cloned()
                                    .unwrap_or_else(|| m_ref.to_string());
                                lo.insert("material".to_string(), json!(resolved));
                            }
                            if l.get("variable").and_then(Value::as_bool).unwrap_or(false) {
                                lo.insert("variable".to_string(), json!(true));
                            }
                            out_layers.push(Value::Object(lo));
                        }
                        if !out_layers.is_empty() {
                            st.insert("layers".to_string(), Value::Array(out_layers));
                            if sum_layer_th <= 0.0 && layers_acc > 0.0 {
                                sum_layer_th = layers_acc;
                            }
                        }
                    }
                    if sys_kind == "wall" && sum_layer_th > 0.0 {
                        let wgeom = WallTypeGeom {
                            thickness_mm: sum_layer_th,
                            core_span: core_span_opt.unwrap_or((0.0, sum_layer_th)),
                        };
                        wall_type_thick_mm.insert(t_name.clone(), sum_layer_th);
                        wall_type_geom.insert(t_name.clone(), wgeom);
                        if let Some(g) = t_val.get("guid").and_then(Value::as_str) {
                            wall_type_thick_mm.insert(g.to_string(), sum_layer_th);
                            wall_type_geom.insert(g.to_string(), wgeom);
                        }
                    }
                    system_types_out.push(Value::Object(st));
                }
            }
        }
    }

    // 4. First pass over `elements`: collect levels and walls for cross-references
    let elements_map = root
        .get("elements")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            CliError::validation(
                "MISSING_ELEMENTS",
                "BIMCraft project.json does not contain an 'elements' object.",
                "Verify the .bimc project file.",
                None,
            )
        })?;

    // Sort element keys numerically when possible for deterministic output
    let mut sorted_entries: Vec<(&String, &Value)> = elements_map.iter().collect();
    sorted_entries.sort_by(|a, b| {
        let na = a.0.parse::<u64>().ok();
        let nb = b.0.parse::<u64>().ok();
        match (na, nb) {
            (Some(x), Some(y)) => x.cmp(&y),
            _ => a.0.cmp(b.0),
        }
    });

    let mut levels_by_guid: HashMap<String, LevelInfo> = HashMap::new();
    let mut default_level_name = "Level 1".to_string();
    let mut default_level_elev = 0.0f64;

    // Collect levels and assign deterministic name-based default sync_keys (ARC-138).
    struct PendingLevel {
        guid: String,
        name: String,
        elevation: f64,
        explicit_key: Option<String>,
        order_idx: usize,
    }
    let mut pending_levels: Vec<PendingLevel> = Vec::new();
    let mut used_level_keys: HashSet<String> = HashSet::new();
    for (order_idx, (id_str, el)) in sorted_entries.iter().enumerate() {
        if el.get("category").and_then(Value::as_str) == Some("level") {
            let guid = el.get("guid").and_then(Value::as_str).unwrap_or(id_str);
            let name = el
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("Level 1")
                .to_string();
            let elev = el.get("elevation").and_then(Value::as_f64).unwrap_or(0.0);
            let (rt_sk, _) = extract_roundtrip_identity(el, &guid_to_name);
            if let Some(ref k) = rt_sk {
                used_level_keys.insert(k.clone());
            }
            if pending_levels.is_empty() {
                default_level_name = name.clone();
                default_level_elev = elev;
            }
            pending_levels.push(PendingLevel {
                guid: guid.to_string(),
                name,
                elevation: elev,
                explicit_key: rt_sk,
                order_idx,
            });
        }
    }
    // Sort unnamed-key levels deterministically by (base_key, elevation, creation order)
    // so equal-named levels always get the same disambiguation suffix across rebuilds.
    let mut auto_level_indices: Vec<usize> = pending_levels
        .iter()
        .enumerate()
        .filter(|(_, l)| l.explicit_key.is_none())
        .map(|(i, _)| i)
        .collect();
    auto_level_indices.sort_by(|&a, &b| {
        let la = &pending_levels[a];
        let lb = &pending_levels[b];
        let ka = format!("bimcraft/level/{}", stable_datum_slug(&la.name));
        let kb = format!("bimcraft/level/{}", stable_datum_slug(&lb.name));
        let ea = (la.elevation * 1000.0).round() as i64;
        let eb = (lb.elevation * 1000.0).round() as i64;
        (ka, ea, la.order_idx).cmp(&(kb, eb, lb.order_idx))
    });
    let mut resolved_level_keys: Vec<String> = vec![String::new(); pending_levels.len()];
    for (i, lvl) in pending_levels.iter().enumerate() {
        if let Some(ref k) = lvl.explicit_key {
            resolved_level_keys[i] = k.clone();
        }
    }
    for i in auto_level_indices {
        let base_key = format!("bimcraft/level/{}", stable_datum_slug(&pending_levels[i].name));
        resolved_level_keys[i] = assign_unique_datum_key(&base_key, &mut used_level_keys);
    }
    for (lvl, sk) in pending_levels.into_iter().zip(resolved_level_keys) {
        levels_by_guid.insert(
            lvl.guid,
            LevelInfo {
                sync_key: sk,
                name: lvl.name,
                elevation: lvl.elevation,
            },
        );
    }

    // Collect grids and assign deterministic name-based default sync_keys (ARC-138).
    struct PendingGrid {
        guid: String,
        name: String,
        geom_key: (i64, i64, i64, i64),
        explicit_key: Option<String>,
        order_idx: usize,
    }
    let mut pending_grids: Vec<PendingGrid> = Vec::new();
    let mut used_grid_keys: HashSet<String> = HashSet::new();
    for (order_idx, (id_str, el)) in sorted_entries.iter().enumerate() {
        if el.get("category").and_then(Value::as_str) == Some("grid") {
            if let (Some(s), Some(e)) = (get_point2(el.get("start")), get_point2(el.get("end"))) {
                let guid = el.get("guid").and_then(Value::as_str).unwrap_or(id_str);
                let name = el
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or(id_str)
                    .to_string();
                let (rt_sk, _) = extract_roundtrip_identity(el, &guid_to_name);
                if let Some(ref k) = rt_sk {
                    used_grid_keys.insert(k.clone());
                }
                let q = |v: f64| (v * 10.0).round() as i64;
                let (a, b) = ((q(s[0]), q(s[1])), (q(e[0]), q(e[1])));
                let (p0, p1) = if a <= b { (a, b) } else { (b, a) };
                pending_grids.push(PendingGrid {
                    guid: guid.to_string(),
                    name,
                    geom_key: (p0.0, p0.1, p1.0, p1.1),
                    explicit_key: rt_sk,
                    order_idx,
                });
            }
        }
    }
    let mut auto_grid_indices: Vec<usize> = pending_grids
        .iter()
        .enumerate()
        .filter(|(_, g)| g.explicit_key.is_none())
        .map(|(i, _)| i)
        .collect();
    auto_grid_indices.sort_by(|&a, &b| {
        let ga = &pending_grids[a];
        let gb = &pending_grids[b];
        let ka = format!("bimcraft/grid/{}", stable_datum_slug(&ga.name));
        let kb = format!("bimcraft/grid/{}", stable_datum_slug(&gb.name));
        (ka, ga.geom_key, ga.order_idx).cmp(&(kb, gb.geom_key, gb.order_idx))
    });
    let mut grid_keys_by_guid: HashMap<String, String> = HashMap::with_capacity(pending_grids.len());
    for g in &pending_grids {
        if let Some(ref k) = g.explicit_key {
            grid_keys_by_guid.insert(g.guid.clone(), k.clone());
        }
    }
    for i in auto_grid_indices {
        let g = &pending_grids[i];
        let base_key = format!("bimcraft/grid/{}", stable_datum_slug(&g.name));
        let sk = assign_unique_datum_key(&base_key, &mut used_grid_keys);
        grid_keys_by_guid.insert(g.guid.clone(), sk);
    }

    let used_wall_types: HashSet<String> = sorted_entries
        .iter()
        .filter(|(_, el)| el.get("category").and_then(Value::as_str) == Some("wall"))
        .filter_map(|(_, el)| el.get("type").and_then(Value::as_str))
        .map(|raw| guid_to_name.get(raw).cloned().unwrap_or_else(|| raw.to_string()))
        .collect();
    let curtain_types = root
        .get("types")
        .and_then(Value::as_object)
        .map(|t| CurtainTypes::read(t, &guid_to_name, &used_wall_types, &mut system_types_out));
    crate::curtain_source::attach_layouts(root, &mut system_types_out);
    let used_railing_types: BTreeSet<String> = sorted_entries
        .iter()
        .filter(|(_, el)| el.get("category").and_then(Value::as_str) == Some("railing"))
        .filter_map(|(_, el)| el.get("type").and_then(Value::as_str))
        .map(str::to_string)
        .collect();
    let railing_types = crate::railings::BimcraftRailingTypes::read(
        root,
        &guid_to_name,
        &used_railing_types,
        &mut system_types_out,
    );
    let mut curtain_plans: HashMap<String, CurtainPlan> = HashMap::new();
    let mut unsupported_location_lines: Vec<String> = Vec::new();

    let mut walls_by_guid: HashMap<String, WallInfo> = HashMap::new();
    let mut flight_hosts_by_guid: HashMap<String, FlightHostInfo> = HashMap::new();
    let mut host_sync_keys_by_guid: HashMap<String, String> = HashMap::new();
    let mut room_bounds_by_level: HashMap<String, Vec<RoomBoundSeg>> = HashMap::new();
    let mut area_bounds_by_level_scheme: HashMap<(String, String), Vec<RoomBoundSeg>> =
        HashMap::new();
    let mut room_arcs_by_level: HashMap<String, Vec<([f64; 2], f64)>> = HashMap::new();
    let room_area_at_finish = root
        .get("room_area")
        .and_then(Value::as_str)
        .map(|s| !s.eq_ignore_ascii_case("centerline"))
        .unwrap_or(true);
    for (id_str, el) in &sorted_entries {
        let cat = el.get("category").and_then(Value::as_str).unwrap_or("");
        let guid = el.get("guid").and_then(Value::as_str).unwrap_or(id_str);
        let (rt_sk, _) = extract_roundtrip_identity(el, &guid_to_name);
        if cat == "roomseparator" {
            if let (Some(s), Some(e)) = (get_point2(el.get("start")), get_point2(el.get("end"))) {
                let lvl_guid = el.get("level").and_then(Value::as_str).unwrap_or("").to_string();
                room_bounds_by_level.entry(lvl_guid).or_default().push((s, e, 0.0));
            }
            continue;
        }
        if cat == "areaseparator" {
            if let (Some(s), Some(e)) = (get_point2(el.get("start")), get_point2(el.get("end"))) {
                let lvl_guid = el.get("level").and_then(Value::as_str).unwrap_or("").to_string();
                let scheme_key = el
                    .get("area_scheme")
                    .or_else(|| el.get("scheme"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_lowercase();
                area_bounds_by_level_scheme
                    .entry((lvl_guid, scheme_key))
                    .or_default()
                    .push((s, e, 0.0));
            }
            continue;
        }
        if cat == "wall" {
            let mut start = get_point2(el.get("start")).unwrap_or([0.0, 0.0]);
            let mut end = get_point2(el.get("end")).unwrap_or([1000.0, 0.0]);
            let arc_deg = el.get("arc").and_then(Value::as_f64).unwrap_or(0.0);
            let lvl_guid = el.get("level").and_then(Value::as_str).unwrap_or("");
            let raw_wall_type = el.get("type").and_then(Value::as_str).unwrap_or("");
            let wall_type = guid_to_name
                .get(raw_wall_type)
                .map(String::as_str)
                .unwrap_or(raw_wall_type);
            let mut loc_to_mid_ratio = 1.0f64;
            let (room_start, room_end);
            if let Some(ct) = curtain_types.as_ref().and_then(|c| c.get(wall_type)) {
                // The grid is laid along the BIMCraft location line; the IR curve is BIMCraft's grid plane
                // (where curtain doors/windows and Revit's curtain grid stand), while room bounds use the wall middle.
                let length = wall_length(start, end, arc_deg);
                (room_start, room_end) = offset_wall_line(start, end, arc_deg, middle_offset(el, ct.thickness));
                let shift = grid_plane_offset(el, ct.thickness, ct.front);
                (start, end) = offset_wall_line(start, end, arc_deg, shift);
                let ratio = wall_length(start, end, arc_deg) / length.max(1e-6);
                loc_to_mid_ratio = ratio;
                let base_z = levels_by_guid.get(lvl_guid).map_or(default_level_elev, |l| l.elevation)
                    + el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0);
                let (height, _) = resolve_bimc_height(el, base_z, &levels_by_guid, 3000.0);
                if height > 0.0 {
                    if let Some(plan) =
                        curtain_types.as_ref().and_then(|c| c.plan(wall_type, el, length, height, ratio))
                    {
                        curtain_plans.insert(guid.to_string(), plan);
                    }
                }
                wall_type_thick_mm.entry(wall_type.to_string()).or_insert(ct.thickness);
            } else {
                let wgeom = wall_type_geom
                    .get(raw_wall_type)
                    .or_else(|| wall_type_geom.get(wall_type))
                    .copied();
                match plain_wall_middle_offset(el, wgeom) {
                    Some(shift) if shift.abs() > 1e-6 => {
                        let can_offset = if let Some(arc) = Arc2d::from_start_end_turn(start, end, arc_deg) {
                            (arc.radius - arc.sweep.signum() * shift) > 1.0
                        } else {
                            true
                        };
                        if can_offset {
                            let orig_len = wall_length(start, end, arc_deg);
                            (start, end) = offset_wall_line(start, end, arc_deg, shift);
                            loc_to_mid_ratio = wall_length(start, end, arc_deg) / orig_len.max(1e-6);
                        } else {
                            unsupported_location_lines.push(id_str.to_string());
                        }
                    }
                    Some(_) => {}
                    None => {
                        unsupported_location_lines.push(id_str.to_string());
                    }
                }
                (room_start, room_end) = (start, end);
            }
            let is_room_bounding = el
                .get("room_bounding")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            if is_room_bounding {
                let raw_t = el.get("type").and_then(Value::as_str).unwrap_or("");
                let resolved_t = guid_to_name.get(raw_t).map(String::as_str).unwrap_or(raw_t);
                let thick = wall_type_thick_mm
                    .get(raw_t)
                    .or_else(|| wall_type_thick_mm.get(resolved_t))
                    .copied()
                    .unwrap_or(200.0);
                let entry = room_bounds_by_level
                    .entry(lvl_guid.to_string())
                    .or_default();
                if let Some(arc) = Arc2d::from_start_end_turn(room_start, room_end, arc_deg) {
                    let arcs_entry = room_arcs_by_level
                        .entry(lvl_guid.to_string())
                        .or_default();
                    arcs_entry.push((arc.center, arc.radius));
                    if thick > 2.0 {
                        if arc.radius > thick * 0.5 + 1.0 {
                            arcs_entry.push((arc.center, arc.radius - thick * 0.5));
                        }
                        arcs_entry.push((arc.center, arc.radius + thick * 0.5));
                    }
                    for (a, b) in arc.tessellate_segments(10.0) {
                        entry.push((a, b, thick));
                    }
                } else {
                    entry.push((room_start, room_end, thick));
                }
            }
            let (lvl_name, lvl_elev) = levels_by_guid
                .get(lvl_guid)
                .map(|l| (l.name.clone(), l.elevation))
                .unwrap_or_else(|| (default_level_name.clone(), default_level_elev));
            let base_offset = el.get("base_offset").and_then(Value::as_f64).unwrap_or(0.0);
            let sk = rt_sk.unwrap_or_else(|| format!("bimcraft/wall/{}", short_guid_slug(guid, id_str)));
            host_sync_keys_by_guid.insert(guid.to_string(), sk.clone());
            walls_by_guid.insert(
                guid.to_string(),
                WallInfo {
                    sync_key: sk,
                    start,
                    end,
                    arc_deg,
                    loc_to_mid_ratio,
                    level_name: lvl_name,
                    level_elev: lvl_elev,
                    base_offset,
                },
            );
        } else if matches!(cat, "floor" | "roof" | "ceiling" | "toposolid") {
            let sk = rt_sk.unwrap_or_else(|| format!("bimcraft/{}/{}", cat, short_guid_slug(guid, id_str)));
            host_sync_keys_by_guid.insert(guid.to_string(), sk);
        } else if cat == "stair" {
            let (lvl_name, lvl_elev, base_offset, _, _, height, width, riser_count, tread_depth, _, raw_flights) =
                extract_bimc_stair_flights(
                    el,
                    &levels_by_guid,
                    &guid_to_name,
                    &stair_type_waist_mm,
                    &default_level_name,
                    default_level_elev,
                );
            let st_layout = crate::railings::extract_bimc_stair_layout(
                el,
                lvl_elev + base_offset,
                height,
                width,
                riser_count,
                tread_depth,
                &raw_flights,
            );
            let sk = rt_sk.unwrap_or_else(|| format!("bimcraft/stair/{}", short_guid_slug(guid, id_str)));
            host_sync_keys_by_guid.insert(guid.to_string(), sk.clone());
            flight_hosts_by_guid.insert(
                guid.to_string(),
                FlightHostInfo {
                    sync_key: sk,
                    level_name: lvl_name,
                    level_elev: lvl_elev,
                    flights: st_layout.flights,
                    left_rail_line: Vec::new(),
                    right_rail_line: Vec::new(),
                    stair_walk: st_layout.walk,
                    stair_width: st_layout.width,
                    stair_ground: Some(st_layout.ground),
                    stair_unsupported_reason: st_layout.unsupported_reason,
                },
            );
        } else if cat == "ramp" {
            let sk = rt_sk.unwrap_or_else(|| format!("bimcraft/ramp/{}", short_guid_slug(guid, id_str)));
            let levels_map: HashMap<String, (String, f64)> = levels_by_guid
                .iter()
                .map(|(k, v)| (k.clone(), (v.name.clone(), v.elevation)))
                .collect();
            let extracted = crate::ramps::extract_bimc_ramp(
                id_str,
                &sk,
                el,
                &levels_map,
                &guid_to_name,
                &ramp_types,
                has_project_ramp_types,
                &default_level_name,
                default_level_elev,
            );
            host_sync_keys_by_guid.insert(guid.to_string(), sk.clone());
            flight_hosts_by_guid.insert(
                guid.to_string(),
                FlightHostInfo {
                    sync_key: sk,
                    level_name: extracted.level_name,
                    level_elev: extracted.level_elev,
                    flights: extracted.flights,
                    left_rail_line: extracted.left_rail_line,
                    right_rail_line: extracted.right_rail_line,
                    stair_walk: Vec::new(),
                    stair_width: 0.0,
                    stair_ground: None,
                    stair_unsupported_reason: None,
                },
            );
        }
    }

    // Helper: resolve origin offset when --origin project_base is requested
    let origin_shift = if origin_mode.eq_ignore_ascii_case("project_base") {
        root.get("coordinates")
            .and_then(|c| c.get("base"))
            .and_then(Value::as_array)
            .and_then(|a| {
                if a.len() == 3 {
                    Some([a[0].as_f64()?, a[1].as_f64()?, a[2].as_f64()?])
                } else {
                    None
                }
            })
            .unwrap_or([0.0, 0.0, 0.0])
    } else {
        [0.0, 0.0, 0.0]
    };

    let elements_out: Vec<Value> = Vec::new();
    let referenced_families: BTreeSet<String> = BTreeSet::new();
    let referenced_project_door_types: BTreeSet<String> = BTreeSet::new();
    let referenced_project_window_types: BTreeSet<String> = BTreeSet::new();
    let face_hosted_families: BTreeSet<String> = BTreeSet::new();
    let cell_families = CellFamilies::default();
    let curtain_fam_to_orig: HashMap<String, String> = HashMap::new();
    let curtain_variants_by_orig: HashMap<String, BTreeSet<String>> = HashMap::new();
    let families_in = root.get("families").and_then(Value::as_object);
    let project_door_fam_name = pick_project_opening_family_name("door", families_in);
    let project_window_fam_name = pick_project_opening_family_name("window", families_in);
    let mut diagnostics_out: Vec<Value> =
        curtain_types.as_ref().map(|c| c.warnings.clone()).unwrap_or_default();
    let slab_type_thick_mm = crate::shafts::build_slab_thickness_map(root);
    let level_elev_by_guid: HashMap<String, f64> = levels_by_guid
        .iter()
        .map(|(g, l)| (g.clone(), l.elevation))
        .collect();
    let model_shafts = crate::shafts::collect_shafts(
        &sorted_entries,
        &level_elev_by_guid,
        default_level_elev,
        [origin_shift[0], origin_shift[1]],
    );
    if !unsupported_location_lines.is_empty() {
        diagnostics_out.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_WALL_LOCATION_LINE",
            "message": format!(
                "{} wall(s) are drawn by a face or core line in BIMCraft, but are placed with that line as their centreline (bimcraft_id: {}).",
                unsupported_location_lines.len(),
                unsupported_location_lines.join(", ")
            ),
            "metrics": { "bimcraft_ids": unsupported_location_lines }
        }));
    }
    let skipped_non_model = 0usize;
    let skipped_nested_elements = 0usize;
    let skipped_unsupported_3d: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let unenclosed_rooms: Vec<Value> = Vec::new();
    let unenclosed_areas: Vec<Value> = Vec::new();

    let mut read_ctx = ReadCtx {
        root,
        source_id: source_id.clone(),
        guid_to_name,
        column_type_dims_mm,
        ramp_types,
        has_project_ramp_types,
        stair_type_waist_mm,
        structural_column_type_dims_mm,
        project_door_types,
        project_door_type_by_guid,
        project_window_types,
        project_window_type_by_guid,
        levels_by_guid,
        default_level_name,
        default_level_elev,
        grid_keys_by_guid,
        railing_types,
        curtain_plans,
        walls_by_guid,
        flight_hosts_by_guid,
        host_sync_keys_by_guid,
        room_bounds_by_level,
        area_bounds_by_level_scheme,
        room_arcs_by_level,
        room_area_at_finish,
        origin_shift,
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
        skipped_non_model,
        skipped_nested_elements,
        skipped_unsupported_3d,
        skipped_elements: Vec::new(),
        intentionally_consumed: false,
        unenclosed_rooms,
        unenclosed_areas,
    };

    for (id_str, el) in &sorted_entries {
        let cat = el
            .get("category")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();

        // Always include levels & walls referenced by selected items if filter is active
        if let Some(filter) = only_ids {
            if !filter.contains(*id_str) && cat != "level" && cat != "wall" {
                continue;
            }
        }

        let guid = el.get("guid").and_then(Value::as_str).unwrap_or(id_str);
        let slug = short_guid_slug(guid, id_str);
        let (rt_sync_key, rt_unique_id) = extract_roundtrip_identity(el, &read_ctx.guid_to_name);

        let before_elements = read_ctx.elements_out.len();
        let before_non_model = read_ctx.skipped_non_model;
        let before_skipped = read_ctx.skipped_elements.len();
        read_ctx.intentionally_consumed = false;

        let elem = ReadElem {
            id_str,
            el,
            cat: cat.as_str(),
            guid,
            slug: &slug,
            rt_sync_key,
            rt_unique_id,
        };
        if let Some(elem) = convert_structural_element(&mut read_ctx, elem) {
            convert_spatial_element(&mut read_ctx, elem);
        }

        // Safety net (ARC-250): never silently drop any model element without an explicit
        // `BIMCRAFT_ELEMENT_SKIPPED` diagnostic.
        if read_ctx.elements_out.len() == before_elements
            && read_ctx.skipped_non_model == before_non_model
            && read_ctx.skipped_elements.len() == before_skipped
            && !read_ctx.intentionally_consumed
            && cat != "areaseparator"
        {
            let kind_label = if cat.is_empty() { "unknown" } else { cat.as_str() };
            read_ctx.skipped_elements.push(SkippedBimcElement {
                bimcraft_id: (*id_str).clone(),
                kind: kind_label.to_string(),
                sync_key: None,
                reason: "element could not be converted (missing or invalid geometry/host reference)"
                    .to_string(),
            });
        }
    }

    let ReadCtx {
        guid_to_name,
        project_door_types,
        project_window_types,
        elements_out,
        referenced_families,
        referenced_project_door_types,
        referenced_project_window_types,
        face_hosted_families,
        cell_families,
        curtain_fam_to_orig,
        curtain_variants_by_orig,
        project_door_fam_name,
        project_window_fam_name,
        mut diagnostics_out,
        skipped_non_model,
        skipped_nested_elements,
        skipped_unsupported_3d,
        skipped_elements,
        unenclosed_rooms,
        unenclosed_areas,
        ..
    } = read_ctx;
    let mut elements_out = elements_out;

    // ARC-248: Only keep the `" (curtain)"` suffix when a wall-hosted / non-curtain family
    // with the exact same name also exists in the model (or when multiple curtain-wall
    // thickness variants exist for the same base family). When used exclusively inside
    // curtain wall cells as a single variant, keep the clean original `family_name`.
    let mut rename_curtain_family: HashMap<String, String> = HashMap::new();
    let mut clean_curtain_only_families: BTreeSet<String> = BTreeSet::new();
    for (curtain_name, orig_fam) in &curtain_fam_to_orig {
        let variant_count = curtain_variants_by_orig
            .get(orig_fam)
            .map_or(0, BTreeSet::len);
        let collides_with_hosted = referenced_families.contains(orig_fam)
            || (!referenced_project_door_types.is_empty() && orig_fam == &project_door_fam_name)
            || (!referenced_project_window_types.is_empty() && orig_fam == &project_window_fam_name);
        if !collides_with_hosted && variant_count == 1 && curtain_name != orig_fam {
            rename_curtain_family.insert(curtain_name.clone(), orig_fam.clone());
            clean_curtain_only_families.insert(orig_fam.clone());
        }
    }
    if !rename_curtain_family.is_empty() {
        for el in &mut elements_out {
            let Some(obj) = el.as_object_mut() else {
                continue;
            };
            if obj.get("kind").and_then(Value::as_str) != Some("family_instance") {
                continue;
            }
            let Some(cur_fam) = obj
                .get("family_name")
                .and_then(Value::as_str)
                .map(str::to_string)
            else {
                continue;
            };
            if let Some(clean_name) = rename_curtain_family.get(&cur_fam) {
                let clean_ref = format!("{}/{}", source_id, sanitize_key_token(clean_name));
                let ty_name = obj
                    .get("type_name")
                    .and_then(Value::as_str)
                    .unwrap_or("Default")
                    .to_string();
                obj.insert("family_name".to_string(), json!(clean_name));
                obj.insert("family_ref".to_string(), json!(clean_ref));
                obj.insert("name".to_string(), json!(format!("{} {}", clean_name, ty_name)));
            }
        }
    }

    // 5. Build decoupled `family_definitions[]` in post-order DAG (leaves -> parents),
    //    unifying `shared == true` nested families (`Family::unify_shared` semantics).
    let mut family_defs_out: Vec<Value> = Vec::new();
    let mut emitted_fam_keys: HashMap<String, String> = HashMap::new();
    let mut canonical_shared: BTreeMap<String, Value> = BTreeMap::new();
    if let Some(fams_obj) = root.get("families").and_then(Value::as_object) {
        let mut fam_names: Vec<&String> = fams_obj.keys().collect();
        fam_names.sort();

        // Pre-pass: unify shared nested family definitions (first definition per name wins,
        // or top-level project definition if one already exists with that name).
        for fam_name in &fam_names {
            if !include_unused_families && !referenced_families.contains(*fam_name) {
                continue;
            }
            let fam_val = &fams_obj[*fam_name];
            if fam_val.get("shared").and_then(Value::as_bool).unwrap_or(false) {
                canonical_shared
                    .entry((*fam_name).clone())
                    .or_insert_with(|| fam_val.clone());
            }
            collect_canonical_shared_nested(fam_val, &mut canonical_shared, 0);
        }

        for fam_name in fam_names {
            if clean_curtain_only_families.contains(fam_name) {
                continue;
            }
            if !include_unused_families && !referenced_families.contains(fam_name) {
                continue;
            }
            let fam_val = &fams_obj[fam_name];
            let def_key = format!("{}/{}", source_id, sanitize_key_token(fam_name));
            emit_family_definition_recursive(
                fam_name,
                fam_val,
                &def_key,
                &source_id,
                fams_obj,
                &canonical_shared,
                &face_hosted_families,
                &guid_to_name,
                &mut emitted_fam_keys,
                &mut family_defs_out,
                &mut diagnostics_out,
                0,
            )?;
        }

        for (raw_fam_name, fam_val) in
            cell_families.definitions(fams_obj, |f, t| strip_family_prefix(f, t).to_string())
        {
            let fam_name = rename_curtain_family
                .get(&raw_fam_name)
                .cloned()
                .unwrap_or(raw_fam_name);
            let def_key = format!("{}/{}", source_id, sanitize_key_token(&fam_name));
            emit_family_definition_recursive(
                &fam_name,
                &fam_val,
                &def_key,
                &source_id,
                fams_obj,
                &canonical_shared,
                &face_hosted_families,
                &guid_to_name,
                &mut emitted_fam_keys,
                &mut family_defs_out,
                &mut diagnostics_out,
                0,
            )?;
            if let Some(def) = family_defs_out.last_mut().filter(|d| d["key"] == json!(def_key)) {
                def["hosting"] = json!("curtain_panel");
            }
        }
    }

    // Synthesize parametric family definitions for project-defined door/window types (`types.door` / `types.window`)
    // that have no separate entry in `families`.
    for (cat, synth_fam_name, all_types, ref_types) in [
        (
            "door",
            &project_door_fam_name,
            &project_door_types,
            &referenced_project_door_types,
        ),
        (
            "window",
            &project_window_fam_name,
            &project_window_types,
            &referenced_project_window_types,
        ),
    ] {
        let selected: Vec<(&String, &ProjectOpeningType)> = all_types
            .iter()
            .filter(|(t_name, _)| include_unused_families || ref_types.contains(*t_name))
            .collect();
        if selected.is_empty() {
            continue;
        }
        let def_key = format!("{}/{}", source_id, sanitize_key_token(synth_fam_name));
        if !emitted_fam_keys.contains_key(&def_key) {
            emitted_fam_keys.insert(def_key.clone(), synth_fam_name.clone());
            family_defs_out.push(build_project_opening_family_definition(
                cat,
                synth_fam_name,
                &def_key,
                &selected,
            ));
        }
    }

    if !unenclosed_rooms.is_empty() {
        let labels: Vec<String> = unenclosed_rooms
            .iter()
            .take(8)
            .map(|r| {
                format!(
                    "{} ({})",
                    r.get("number").and_then(Value::as_str).unwrap_or("?"),
                    r.get("name").and_then(Value::as_str).unwrap_or("Room")
                )
            })
            .collect();
        diagnostics_out.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_ROOMS_UNENCLOSED",
            "message": format!(
                "{} room(s) could not be enclosed by room-bounding walls/separators and have no boundary or area_m2 ({}{}). Check room_bounding flags on surrounding walls/storefronts or add room separators.",
                unenclosed_rooms.len(),
                labels.join(", "),
                if unenclosed_rooms.len() > 8 { ", ..." } else { "" }
            ),
            "metrics": {
                "unenclosed_rooms": unenclosed_rooms.len(),
                "rooms": unenclosed_rooms,
            }
        }));
    }

    if !unenclosed_areas.is_empty() {
        let labels: Vec<String> = unenclosed_areas
            .iter()
            .take(8)
            .map(|r| {
                format!(
                    "{} ({})",
                    r.get("number").and_then(Value::as_str).unwrap_or("?"),
                    r.get("name").and_then(Value::as_str).unwrap_or("Area")
                )
            })
            .collect();
        diagnostics_out.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_AREAS_UNENCLOSED",
            "message": format!(
                "{} area(s) could not be enclosed and have no boundary or area_m2 ({}{}). Provide an explicit boundary or enclosing area separators.",
                unenclosed_areas.len(),
                labels.join(", "),
                if unenclosed_areas.len() > 8 { ", ..." } else { "" }
            ),
            "metrics": {
                "unenclosed_areas": unenclosed_areas.len(),
                "areas": unenclosed_areas,
            }
        }));
    }

    for (cat, ids) in skipped_unsupported_3d {
        diagnostics_out.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_UNSUPPORTED_3D_CATEGORY",
            "message": format!(
                "Skipped {} unsupported 3D '{}' element(s) during BIMCraft -> IR v0.3 conversion (bimcraft_id: {}).",
                ids.len(),
                cat,
                ids.join(", ")
            ),
            "metrics": {
                "category": cat,
                "count": ids.len(),
                "bimcraft_ids": ids,
            }
        }));
    }

    emit_skipped_element_diagnostics(&skipped_elements, &mut diagnostics_out);

    if skipped_non_model > 0 {
        diagnostics_out.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "info",
            "code": "BIMCRAFT_SKIPPED_NON_MODEL",
            "message": format!("Skipped {} non-3D/view/annotation/nested items ({} Element::Nested suppressed to avoid 2x schedule counts) during BIMCraft -> IR v0.3 conversion.", skipped_non_model, skipped_nested_elements),
            "metrics": { "skipped": skipped_non_model, "skipped_nested_elements": skipped_nested_elements }
        }));
    }

    let mut source_obj = Map::new();
    source_obj.insert("id".to_string(), json!(source_id));
    source_obj.insert("tool".to_string(), json!("bimcraft"));
    source_obj.insert("version".to_string(), json!(env!("CARGO_PKG_VERSION")));
    if let Some(p) = source_path {
        source_obj.insert("file".to_string(), json!(p.display().to_string()));
    }

    let mut extensions = Map::new();
    if let Some(coords) = root.get("coordinates") {
        extensions.insert("bimcraft_coordinates".to_string(), coords.clone());
    }
    if let Some(geo) = root.get("georeference") {
        extensions.insert("georeference".to_string(), geo.clone());
    }

    crate::shafts::dedupe_split_part_keys(&mut elements_out);

    let drawings_export = if include_drawings {
        Some(crate::drawings::extract_drawings_doc(
            root,
            &sorted_entries,
            &elements_out,
            &guid_to_name,
            origin_shift,
            only_ids,
            sidecar,
        )?)
    } else {
        None
    };

    // BIMCraft keeps a property line flat on its level; the site boundary runs on the terrain.
    bimmux_geom::drape_property_lines(&mut elements_out, 1.0);
    // ARC-244: Stamp structured `lossy` metadata on elements that underwent genuine lossy
    // simplification during read, and emit a single grouped `BIMCRAFT_LOSSY_SUMMARY`.
    stamp_lossy_tags_and_summary(
        root,
        &guid_to_name,
        &system_types_out,
        &mut elements_out,
        &mut diagnostics_out,
    );

    let mut ir = Map::new();
    let emit_v04 = drawings_export.is_some();
    ir.insert(
        "schema_version".to_string(),
        json!(if emit_v04 { "0.4" } else { "0.3" }),
    );
    ir.insert("units".to_string(), json!("mm"));
    ir.insert(
        "coord_system".to_string(),
        json!({
            "origin": if origin_mode.eq_ignore_ascii_case("project_base") { "project_base" } else { "internal" },
            "offset": [0.0, 0.0, 0.0],
            "rotation_deg": 0.0
        }),
    );
    ir.insert("source".to_string(), Value::Object(source_obj));
    if !materials_out.is_empty() {
        ir.insert("materials".to_string(), Value::Array(materials_out));
    }
    if !system_types_out.is_empty() {
        ir.insert("system_types".to_string(), Value::Array(system_types_out));
    }
    if !family_defs_out.is_empty() {
        ir.insert("family_definitions".to_string(), Value::Array(family_defs_out));
    }
    if let Some(drw) = drawings_export {
        ir.insert(
            "annotation_types".to_string(),
            Value::Array(drw.annotation_types),
        );
        ir.insert("drawings".to_string(), drw.drawings_doc);
        diagnostics_out.extend(drw.diagnostics);
    }
    ir.insert("elements".to_string(), Value::Array(elements_out));
    if !diagnostics_out.is_empty() {
        ir.insert("diagnostics".to_string(), Value::Array(diagnostics_out));
    }
    if !extensions.is_empty() {
        ir.insert("extensions".to_string(), Value::Object(extensions));
    }

    let mut ir_val = Value::Object(ir);
    if let Some(fm) = family_map {
        apply_family_map_to_ir(&mut ir_val, fm);
    }

    Ok(ir_val)
}
