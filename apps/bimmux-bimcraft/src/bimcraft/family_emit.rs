use super::family_parametric::{
    eval_form_meshes_for_vars, eval_simple_expr, extract_parametric_family_spec,
    value_to_expr_string,
};
use super::family_sketch::{eval_formula_params_into_vars, extract_plane_frames};
use super::helpers::{
    build_box_mesh, get_point2, merge_raw_meshes, sanitize_key_token, short_guid_slug,
};

/// Maps a BIMCraft family `category` string to `(revit_ost_category, default_hosting, is_mapped)`.
/// Returns `is_mapped == false` only for non-empty unrecognized categories so callers emit
/// `BIMCRAFT_FAMILY_CATEGORY_FALLBACK` instead of falling back to `OST_GenericModel` silently.
pub(super) fn map_bimcraft_family_category(cat: &str) -> (&'static str, &'static str, bool) {
    let trimmed = cat.trim();
    if trimmed.is_empty() {
        return ("OST_GenericModel", "level", true);
    }
    let norm = trimmed.to_ascii_lowercase().replace(['-', ' '], "_");
    match norm.as_str() {
        "door" | "doors" => ("OST_Doors", "wall_opening", true),
        "window" | "windows" => ("OST_Windows", "wall_opening", true),
        "column" | "columns" => ("OST_Columns", "level", true),
        "structural_column" | "structural_columns" | "structuralcolumn" => {
            ("OST_StructuralColumns", "level", true)
        }
        "beam" | "beams" | "structural_framing" | "structuralframing" => {
            ("OST_StructuralFraming", "level", true)
        }
        "foundation" | "structural_foundation" | "structuralfoundation" => {
            ("OST_StructuralFoundation", "level", true)
        }
        "furniture" => ("OST_Furniture", "level", true),
        "furniture_system" | "furniture_systems" | "furnituresystem" | "furnituresystems" => {
            ("OST_FurnitureSystems", "level", true)
        }
        "casework" => ("OST_Casework", "level", true),
        "plumbing"
        | "plumbing_fixture"
        | "plumbing_fixtures"
        | "plumbingfixture"
        | "plumbingfixtures"
        | "drain" => ("OST_PlumbingFixtures", "level", true),
        "pipefitting" | "pipe_fitting" | "pipe_fittings" => ("OST_PipeFitting", "level", true),
        "pipeaccessory" | "pipe_accessory" | "pipe_accessories" => {
            ("OST_PipeAccessory", "level", true)
        }
        "ductfitting" | "duct_fitting" | "duct_fittings" => ("OST_DuctFitting", "level", true),
        "ductaccessory" | "duct_accessory" | "duct_accessories" => {
            ("OST_DuctAccessory", "level", true)
        }
        "airterminal" | "air_terminal" | "air_terminals" | "duct_terminal" => {
            ("OST_DuctTerminal", "level", true)
        }
        "cabletrayfitting" | "cable_tray_fitting" | "cable_tray_fittings" => {
            ("OST_CableTrayFitting", "level", true)
        }
        "conduitfitting" | "conduit_fitting" | "conduit_fittings" => {
            ("OST_ConduitFitting", "level", true)
        }
        "audiovisual" | "audio_visual" => ("OST_AudioVisualDevices", "level", true),
        "fireprotection" | "fire_protection" => ("OST_FireProtection", "level", true),
        "firealarm" | "fire_alarm" => ("OST_FireAlarmDevices", "level", true),
        "irrigationsprinkler" | "irrigation_sprinkler" => ("OST_Sprinklers", "level", true),
        "irrigationvalve" | "irrigation_valve" => ("OST_PipeAccessory", "level", true),
        "lighting"
        | "lighting_fixture"
        | "lighting_fixtures"
        | "lightingfixture"
        | "lightingfixtures" => ("OST_LightingFixtures", "level", true),
        "mechanical" | "mechanical_equipment" | "mechanicalequipment" | "rack" => {
            ("OST_MechanicalEquipment", "level", true)
        }
        "equipment" | "electrical" | "electrical_equipment" | "electricalequipment" => {
            ("OST_ElectricalEquipment", "level", true)
        }
        "electrical_fixture"
        | "electrical_fixtures"
        | "electricalfixture"
        | "electricalfixtures"
        | "outlet"
        | "switch"
        | "dataoutlet"
        | "voiceoutlet"
        | "patchpanel"
        | "inspectionbox"
        | "earthing" => ("OST_ElectricalFixtures", "level", true),
        "specialty"
        | "specialty_equipment"
        | "specialtyequipment"
        | "speciality"
        | "speciality_equipment"
        | "specialityequipment" => ("OST_SpecialityEquipment", "level", true),
        "planting" => ("OST_Planting", "level", true),
        "site" => ("OST_Site", "level", true),
        "entourage" => ("OST_Entourage", "level", true),
        "parking" => ("OST_Parking", "level", true),
        "curtain_panel" | "curtain_wall_panel" | "curtainpanel" => {
            ("OST_CurtainWallPanels", "curtain_panel", true)
        }
        "profile" => ("OST_ProfileFamilies", "profile", true),
        "generic" | "generic_model" | "generic_models" | "genericmodel" => {
            ("OST_GenericModel", "level", true)
        }
        _ => ("OST_GenericModel", "level", false),
    }
}
use bimmux_ir::errors::CliError;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

pub(crate) fn is_roundtrip_meta_param(name: &str) -> bool {
    name.eq_ignore_ascii_case("bimmux_sync_key")
        || name.eq_ignore_ascii_case("bimpipe_sync_key")
        || name.eq_ignore_ascii_case("revit_unique_id")
        || name.eq_ignore_ascii_case("bimmux_revit_unique_id")
}

pub(super) fn extract_roundtrip_identity(
    src_el: &Value,
    guid_to_name: &HashMap<String, String>,
) -> (Option<String>, Option<String>) {
    let mut sync_key: Option<String> = None;
    let mut unique_id: Option<String> = None;
    if let Some(p_obj) = src_el.get("params").and_then(Value::as_object) {
        for (k, v) in p_obj {
            let p_name = guid_to_name.get(k).map(String::as_str).unwrap_or(k.as_str());
            let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                continue;
            };
            if p_name.eq_ignore_ascii_case("bimmux_sync_key")
                || (sync_key.is_none() && p_name.eq_ignore_ascii_case("bimpipe_sync_key"))
            {
                if s.len() <= 200
                    && s.chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '/' | '-'))
                {
                    sync_key = Some(s.to_string());
                }
            } else if p_name.eq_ignore_ascii_case("revit_unique_id")
                || p_name.eq_ignore_ascii_case("bimmux_revit_unique_id")
            {
                unique_id = Some(s.to_string());
            }
        }
    }
    (sync_key, unique_id)
}

pub(super) fn attach_revit_adoption_hint(out_el: &mut Map<String, Value>, unique_id: Option<&str>) {
    if let Some(uid) = unique_id {
        if !uid.trim().is_empty() {
            out_el.insert("revit".to_string(), json!({ "unique_id": uid.trim() }));
        }
    }
}

pub(super) fn extract_component_adaptive_points(el: &Value, origin_shift: [f64; 3]) -> Vec<[f64; 3]> {
    let Some(frames) = el
        .get("adaptive")
        .and_then(|a| a.get("frames"))
        .and_then(Value::as_object)
    else {
        return Vec::new();
    };
    let mut numbered: Vec<(u32, [f64; 3])> = Vec::new();
    for (k, v) in frames {
        let Ok(num) = k.parse::<u32>() else {
            continue;
        };
        let Some(orig) = v.get("origin").and_then(Value::as_array) else {
            continue;
        };
        if orig.len() >= 3 {
            if let (Some(x), Some(y), Some(z)) =
                (orig[0].as_f64(), orig[1].as_f64(), orig[2].as_f64())
            {
                numbered.push((
                    num,
                    [x - origin_shift[0], y - origin_shift[1], z - origin_shift[2]],
                ));
            }
        }
    }
    numbered.sort_by_key(|(n, _)| *n);
    numbered.into_iter().map(|(_, p)| p).collect()
}

pub(super) fn extract_component_face_host(el: &Value) -> Option<(String, String, Option<[f64; 2]>, f64)> {
    let host_obj = el.get("host")?.as_object()?;
    let uv = get_point2(host_obj.get("uv"));
    let offset = host_obj.get("offset").and_then(Value::as_f64).unwrap_or(0.0);
    let inner_face = host_obj
        .get("host")
        .and_then(|h| h.get("face"))
        .or_else(|| host_obj.get("face"))?
        .as_object()?;
    let elem_guid = inner_face.get("element")?.as_str()?.trim().to_string();
    let face_role = inner_face
        .get("face")
        .and_then(Value::as_str)
        .unwrap_or("exterior")
        .trim()
        .to_ascii_lowercase();
    if elem_guid.is_empty() {
        return None;
    }
    Some((elem_guid, face_role, uv, offset))
}

pub(super) fn collect_canonical_shared_nested(
    fam_val: &Value,
    canonical_shared: &mut BTreeMap<String, Value>,
    depth: usize,
) {
    if depth >= 5 {
        return;
    }
    if let Some(nested_arr) = fam_val.get("nested").and_then(Value::as_array) {
        for nf in nested_arr {
            let Some(name) = nf.get("name").and_then(Value::as_str) else {
                continue;
            };
            let Some(child_fam) = nf.get("family") else {
                continue;
            };
            if child_fam.get("shared").and_then(Value::as_bool).unwrap_or(false) {
                canonical_shared
                    .entry(name.to_string())
                    .or_insert_with(|| child_fam.clone());
            }
            collect_canonical_shared_nested(child_fam, canonical_shared, depth + 1);
        }
    }
}

pub(super) fn extract_form_triangle_meshes(fam_val: &Value) -> Option<Value> {
    let forms_arr = fam_val.get("forms").and_then(Value::as_array)?;
    let mut vertices: Vec<Value> = Vec::new();
    let mut faces: Vec<Value> = Vec::new();
    for form in forms_arr {
        if form.get("void").and_then(Value::as_bool).unwrap_or(false) {
            continue;
        }
        let Some(tris) = form.get("mesh").and_then(Value::as_array) else {
            continue;
        };
        for tri in tris {
            let Some(pts) = tri.as_array() else {
                continue;
            };
            if pts.len() != 3 {
                continue;
            }
            let base = vertices.len();
            let mut ok = true;
            let mut local_v = Vec::with_capacity(3);
            for p in pts {
                if let Some(arr) = p.as_array() {
                    if arr.len() >= 3 {
                        if let (Some(x), Some(y), Some(z)) =
                            (arr[0].as_f64(), arr[1].as_f64(), arr[2].as_f64())
                        {
                            local_v.push(json!([x, y, z]));
                            continue;
                        }
                    }
                }
                ok = false;
                break;
            }
            if ok {
                vertices.extend(local_v);
                faces.push(json!([base, base + 1, base + 2]));
            }
        }
    }
    if vertices.len() >= 3 && !faces.is_empty() {
        Some(json!({ "vertices": vertices, "faces": faces }))
    } else {
        None
    }
}

pub(super) fn detect_family_provenance(fam_val: &Value) -> Value {
    let source_path = fam_val
        .get("source")
        .and_then(|s| s.get("path").or_else(|| s.get("file")))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let forms_arr = fam_val.get("forms").and_then(Value::as_array);
    let mut mesh_forms = 0usize;
    let mut sketch_forms = 0usize;
    if let Some(forms) = forms_arr {
        for f in forms {
            let has_mesh = f
                .get("mesh")
                .and_then(Value::as_array)
                .map(|a| !a.is_empty())
                .unwrap_or(false);
            let has_sketch = f
                .get("sketch")
                .and_then(Value::as_array)
                .map(|a| !a.is_empty())
                .unwrap_or(false);
            if has_mesh && !has_sketch {
                mesh_forms += 1;
            } else if has_sketch {
                sketch_forms += 1;
            }
        }
    }
    let has_mesh_only = mesh_forms > 0 && sketch_forms == 0;

    let source_format = if let Some(sp) = source_path {
        let low = sp.to_ascii_lowercase();
        if low.ends_with(".rvt") || low.ends_with(".rfa") {
            "rvt_import"
        } else if low.ends_with(".ifc") {
            "ifc_import"
        } else {
            "mesh_import"
        }
    } else if has_mesh_only {
        "rvt_import"
    } else {
        "bimcraft"
    };

    let mut p = Map::new();
    p.insert("source_format".to_string(), json!(source_format));
    p.insert("has_mesh_only".to_string(), json!(has_mesh_only));
    if let Some(sp) = source_path {
        p.insert("original_path".to_string(), json!(sp));
    }
    Value::Object(p)
}

pub(super) fn extract_family_connectors(fam_val: &Value, default_vars: &HashMap<String, f64>) -> Vec<Value> {
    let mut out = Vec::new();
    let Some(conns) = fam_val.get("connectors").and_then(Value::as_array) else {
        return out;
    };
    for c in conns {
        let kind = c
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("power")
            .trim()
            .to_ascii_lowercase();
        let mut co = Map::new();
        co.insert("kind".to_string(), json!(kind));
        if let Some(name) = c.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            co.insert("name".to_string(), json!(name));
        }
        if let Some(sys) = c.get("system").and_then(Value::as_str) {
            co.insert("system".to_string(), json!(sys));
        }
        if let Some(dom) = c.get("domain").and_then(Value::as_str) {
            co.insert("domain".to_string(), json!(dom));
        }
        let flow = c.get("flow").and_then(Value::as_str).unwrap_or("both");
        co.insert("flow".to_string(), json!(flow));
        if let Some(at) = c.get("at").and_then(Value::as_array) {
            if at.len() == 3 {
                let evaluated: Vec<Value> = at
                    .iter()
                    .map(|v| {
                        eval_simple_expr(v, default_vars)
                            .map(|n| json!(n))
                            .unwrap_or_else(|| v.clone())
                    })
                    .collect();
                co.insert("at".to_string(), Value::Array(evaluated));
            }
        }
        if let Some(dir) = c.get("direction").and_then(Value::as_array) {
            if dir.len() == 3 {
                let evaluated: Vec<Value> = dir
                    .iter()
                    .map(|v| {
                        eval_simple_expr(v, default_vars)
                            .map(|n| json!(n))
                            .unwrap_or_else(|| v.clone())
                    })
                    .collect();
                co.insert("direction".to_string(), Value::Array(evaluated));
            }
        }
        if let Some(sz) = c.get("size") {
            let v = eval_simple_expr(sz, default_vars)
                .map(|n| json!(n))
                .or_else(|| value_to_expr_string(sz).map(|s| json!(s)));
            if let Some(val) = v {
                co.insert("size".to_string(), val);
            }
        }
        if let Some(poles) = c.get("poles").and_then(Value::as_u64) {
            co.insert("poles".to_string(), json!(poles.clamp(1, 4)));
        }
        if let Some(v) = c.get("voltage").and_then(|x| eval_simple_expr(x, default_vars)) {
            if v > 0.0 {
                co.insert("voltage".to_string(), json!(v));
            }
        }
        if let Some(lva) = c.get("load_va") {
            if let Some(v) = eval_simple_expr(lva, default_vars) {
                if v > 0.0 {
                    co.insert("load_va".to_string(), json!(v));
                }
            } else if let Some(arr) = lva.as_array() {
                let sum: f64 = arr
                    .iter()
                    .filter_map(|x| eval_simple_expr(x, default_vars))
                    .sum();
                if sum > 0.0 {
                    co.insert("load_va".to_string(), json!(sum));
                }
            }
        }
        if let Some(pf) = c.get("power_factor").and_then(|x| eval_simple_expr(x, default_vars)) {
            if pf > 0.0 && pf <= 1.0 {
                co.insert("power_factor".to_string(), json!(pf));
            }
        }
        if let Some(cls) = c
            .get("classification")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            co.insert("classification".to_string(), json!(cls));
        }
        out.push(Value::Object(co));
    }
    out
}

pub(super) fn extract_adaptive_family_spec(
    fam_val: &Value,
    default_vars: &HashMap<String, f64>,
    guid_to_name: &HashMap<String, String>,
) -> Option<Value> {
    let adp = fam_val.get("adaptive")?.as_object()?;
    let nodes = adp.get("nodes").and_then(Value::as_array)?;
    if nodes.is_empty() {
        return None;
    }

    let preview_frames = adp
        .get("preview")
        .and_then(|p| p.get("frames"))
        .and_then(Value::as_object);

    let mut placement_points: Vec<Value> = Vec::new();
    let mut lines: Vec<Value> = Vec::new();
    let mut polylines: Vec<Value> = Vec::new();
    let mut forms: Vec<Value> = Vec::new();

    for node in nodes {
        let Some(id) = node.get("id").and_then(Value::as_str) else {
            continue;
        };
        let Some(op) = node.get("operation").and_then(Value::as_object) else {
            continue;
        };
        let kind = op.get("kind").and_then(Value::as_str).unwrap_or("");
        let app = node.get("appearance");
        let is_void = app
            .and_then(|a| a.get("void"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mat = app
            .and_then(|a| a.get("material"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(|m| guid_to_name.get(m).cloned().unwrap_or_else(|| m.to_string()));

        match kind {
            "point" => {
                if let Some(host) = op.get("host").and_then(Value::as_object) {
                    if host.get("type").and_then(Value::as_str) == Some("adaptive") {
                        let num = host.get("number").and_then(Value::as_u64).unwrap_or(1);
                        let pos = preview_frames
                            .and_then(|pf| pf.get(&num.to_string()))
                            .and_then(|f| f.get("origin"))
                            .or_else(|| host.get("frame").and_then(|f| f.get("origin")))
                            .and_then(Value::as_array)
                            .and_then(|a| {
                                if a.len() >= 3 {
                                    Some([a[0].as_f64()?, a[1].as_f64()?, a[2].as_f64()?])
                                } else {
                                    None
                                }
                            })
                            .unwrap_or([0.0, 0.0, 0.0]);
                        let orients = host
                            .get("orients")
                            .and_then(Value::as_str)
                            .unwrap_or("instance");
                        placement_points.push(json!({
                            "id": id,
                            "number": num,
                            "position": pos,
                            "orients": orients
                        }));
                    }
                }
            }
            "line" => {
                if let (Some(a), Some(b)) = (
                    op.get("a").and_then(Value::as_str),
                    op.get("b").and_then(Value::as_str),
                ) {
                    lines.push(json!({ "id": id, "a": a, "b": b }));
                }
            }
            "polyline" => {
                if let Some(pts) = op.get("points").and_then(Value::as_array) {
                    let p_ids: Vec<String> = pts
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect();
                    if p_ids.len() >= 2 {
                        let closed = op.get("closed").and_then(Value::as_bool).unwrap_or(false);
                        polylines.push(json!({ "id": id, "points": p_ids, "closed": closed }));
                    }
                }
            }
            "patch" => {
                if let Some(chain) = op.get("chain").and_then(Value::as_str) {
                    let mut fo = Map::new();
                    fo.insert("id".to_string(), json!(id));
                    fo.insert("kind".to_string(), json!("patch"));
                    fo.insert("profiles".to_string(), json!([chain]));
                    fo.insert("is_void".to_string(), json!(is_void));
                    if let Some(m) = mat {
                        fo.insert("material".to_string(), json!(m));
                    }
                    forms.push(Value::Object(fo));
                }
            }
            "extrude" => {
                if let Some(chain) = op.get("chain").and_then(Value::as_str) {
                    let mut fo = Map::new();
                    fo.insert("id".to_string(), json!(id));
                    fo.insert("kind".to_string(), json!("extrude"));
                    fo.insert("profiles".to_string(), json!([chain]));
                    if let Some(d) = op.get("distance") {
                        let dv = eval_simple_expr(d, default_vars)
                            .map(|n| json!(n))
                            .or_else(|| value_to_expr_string(d).map(|s| json!(s)));
                        if let Some(val) = dv {
                            fo.insert("distance".to_string(), val);
                        }
                    }
                    fo.insert("is_void".to_string(), json!(is_void));
                    if let Some(m) = mat {
                        fo.insert("material".to_string(), json!(m));
                    }
                    forms.push(Value::Object(fo));
                }
            }
            "loft" => {
                if let Some(profs) = op.get("profiles").and_then(Value::as_array) {
                    let p_ids: Vec<String> = profs
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect();
                    if !p_ids.is_empty() {
                        let mut fo = Map::new();
                        fo.insert("id".to_string(), json!(id));
                        fo.insert("kind".to_string(), json!("loft"));
                        fo.insert("profiles".to_string(), json!(p_ids));
                        fo.insert("is_void".to_string(), json!(is_void));
                        if let Some(m) = mat {
                            fo.insert("material".to_string(), json!(m));
                        }
                        forms.push(Value::Object(fo));
                    }
                }
            }
            _ => {}
        }
    }

    if placement_points.is_empty() {
        return None;
    }

    placement_points.sort_by_key(|p| p.get("number").and_then(Value::as_u64).unwrap_or(0));
    let mut out = Map::new();
    out.insert("placement_points".to_string(), Value::Array(placement_points));
    if !lines.is_empty() {
        out.insert("lines".to_string(), Value::Array(lines));
    }
    if !polylines.is_empty() {
        out.insert("polylines".to_string(), Value::Array(polylines));
    }
    if !forms.is_empty() {
        out.insert("forms".to_string(), Value::Array(forms));
    }
    Some(Value::Object(out))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_family_definition_recursive(
    fam_name: &str,
    fam_val: &Value,
    def_key: &str,
    source_id: &str,
    top_level_fams: &Map<String, Value>,
    canonical_shared: &BTreeMap<String, Value>,
    face_hosted_families: &BTreeSet<String>,
    guid_to_name: &HashMap<String, String>,
    emitted_keys: &mut HashMap<String, String>,
    family_defs_out: &mut Vec<Value>,
    diagnostics_out: &mut Vec<Value>,
    depth: usize,
) -> Result<(), CliError> {
    if depth > 5 {
        return Ok(());
    }
    if let Some(existing_name) = emitted_keys.get(def_key) {
        if existing_name != fam_name {
            return Err(CliError::validation(
                "FAMILY_KEY_COLLISION",
                format!(
                    "Family key collision: '{}' and '{}' both map to '{}'.",
                    existing_name, fam_name, def_key
                ),
                "Rename one of the colliding families so their sanitized keys are distinct.",
                Some(json!({
                    "key": def_key,
                    "family_a": existing_name,
                    "family_b": fam_name
                })),
            ));
        }
        return Ok(());
    }
    emitted_keys.insert(def_key.to_string(), fam_name.to_string());

    let raw_bc_cat = fam_val
        .get("category")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let bc_cat = if raw_bc_cat.is_empty() {
        "generic"
    } else {
        raw_bc_cat
    };
    if bc_cat.eq_ignore_ascii_case("title_block")
        || bc_cat.eq_ignore_ascii_case("annotation")
        || bc_cat.eq_ignore_ascii_case("baluster")
    {
        return Ok(());
    }

    // 1. Recursively emit nested child family definitions FIRST (post-order DAG: leaves -> parents)
    let mut depends_on: Vec<String> = Vec::new();
    let mut child_name_to_key: HashMap<String, (String, bool)> = HashMap::new();
    if let Some(nested_arr) = fam_val.get("nested").and_then(Value::as_array) {
        for nf in nested_arr {
            let Some(child_name) = nf.get("name").and_then(Value::as_str) else {
                continue;
            };
            let Some(raw_child_fam) = nf.get("family") else {
                continue;
            };
            let is_shared = raw_child_fam
                .get("shared")
                .and_then(Value::as_bool)
                .unwrap_or(false);

            let (child_key, child_def_val) = if is_shared {
                // Shared family unification (`Family::unify_shared`): single canonical definition across project
                let shared_key = if top_level_fams.contains_key(child_name) {
                    format!("{}/{}", source_id, sanitize_key_token(child_name))
                } else {
                    format!("{}/shared_{}", source_id, sanitize_key_token(child_name))
                };
                let unified_val = canonical_shared
                    .get(child_name)
                    .unwrap_or(raw_child_fam);
                (shared_key, unified_val)
            } else {
                let scoped_key = format!("{}__nested__{}", def_key, sanitize_key_token(child_name));
                (scoped_key, raw_child_fam)
            };

            child_name_to_key.insert(child_name.to_string(), (child_key.clone(), is_shared));
            if !depends_on.contains(&child_key) {
                depends_on.push(child_key.clone());
            }

            emit_family_definition_recursive(
                child_name,
                child_def_val,
                &child_key,
                source_id,
                top_level_fams,
                canonical_shared,
                face_hosted_families,
                guid_to_name,
                emitted_keys,
                family_defs_out,
                diagnostics_out,
                depth + 1,
            )?;
        }
    }

    let (revit_cat, base_hosting, cat_mapped) = map_bimcraft_family_category(bc_cat);
    if !cat_mapped {
        diagnostics_out.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_FAMILY_CATEGORY_FALLBACK",
            "message": format!(
                "Family '{}' has unmapped BIMCraft category '{}'; falling back to '{}'.",
                fam_name, bc_cat, revit_cat
            ),
            "metrics": {
                "family": fam_name,
                "family_key": def_key,
                "source_category": bc_cat,
                "fallback_category": revit_cat
            }
        }));
    }
    let is_shared = fam_val.get("shared").and_then(Value::as_bool).unwrap_or(false);
    let work_plane_based = fam_val
        .get("work_plane_based")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let always_vertical = fam_val
        .get("always_vertical")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let cut_with_voids = fam_val
        .get("cut_with_voids_when_loaded")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    // 2. Collect parameters & default numeric vars
    let mut default_vars: HashMap<String, f64> = HashMap::new();
    default_vars.insert("Wall Thickness".to_string(), 200.0);
    let mut material_param_names: HashSet<String> = HashSet::new();
    let mut params_out: Vec<Value> = Vec::new();
    if let Some(p_arr) = fam_val.get("parameters").and_then(Value::as_array) {
        for p in p_arr {
            let Some(p_name) = p.get("name").and_then(Value::as_str) else {
                continue;
            };
            let raw_kind = p.get("kind").and_then(Value::as_str).unwrap_or("length");
            let p_kind = if raw_kind.eq_ignore_ascii_case("familytype")
                || raw_kind.eq_ignore_ascii_case("family_type")
            {
                "family_type"
            } else {
                raw_kind
            };
            if p_kind.eq_ignore_ascii_case("material") {
                material_param_names.insert(p_name.to_string());
            }
            let is_inst = p.get("instance").and_then(Value::as_bool).unwrap_or(false);
            let mut pd = Map::new();
            pd.insert("key".to_string(), json!(sanitize_key_token(p_name)));
            pd.insert("name".to_string(), json!(p_name));
            pd.insert("spec".to_string(), json!(p_kind));
            pd.insert(
                "scope".to_string(),
                json!(if is_inst { "instance" } else { "type" }),
            );
            if p_kind == "family_type" {
                let of_cat = p.get("of").and_then(Value::as_str).unwrap_or("generic");
                let (ft_revit_cat, _, _) = map_bimcraft_family_category(of_cat);
                pd.insert("family_type_category".to_string(), json!(ft_revit_cat));
            }
            if let Some(shared_guid) = p.get("shared").and_then(Value::as_str) {
                pd.insert("guid".to_string(), json!(shared_guid));
            }
            if let Some(formula) = p.get("formula").and_then(Value::as_str) {
                pd.insert("formula".to_string(), json!(formula));
            }
            if let Some(v) = p.get("value") {
                if let Some(n) = v.as_f64() {
                    default_vars.insert(p_name.to_string(), n);
                    if p_kind == "length" {
                        pd.insert("default".to_string(), json!({ "value": n, "unit": "mm" }));
                    } else {
                        pd.insert("default".to_string(), json!(n));
                    }
                } else if let Some(s) = v.as_str() {
                    let resolved = guid_to_name.get(s).cloned().unwrap_or_else(|| s.to_string());
                    pd.insert("default".to_string(), json!(resolved));
                } else if let Some(b) = v.as_bool() {
                    pd.insert("default".to_string(), json!(b));
                }
            }
            params_out.push(Value::Object(pd));
        }
    }

    // 3. Adaptive spec, connectors, nested instances, provenance
    let adaptive_spec = extract_adaptive_family_spec(fam_val, &default_vars, guid_to_name);
    let connectors_out = extract_family_connectors(fam_val, &default_vars);
    let provenance_val = detect_family_provenance(fam_val);

    let hosting = if adaptive_spec.is_some() {
        "adaptive"
    } else if base_hosting == "level" && face_hosted_families.contains(fam_name) {
        if work_plane_based {
            "work_plane"
        } else {
            "face_based"
        }
    } else if base_hosting == "level" && work_plane_based {
        "work_plane"
    } else {
        base_hosting
    };

    // 4. Nested instances placed inside this parent family
    let mut nested_instances_out: Vec<Value> = Vec::new();
    if let Some(ni_arr) = fam_val.get("nested_instances").and_then(Value::as_array) {
        for (idx, ni) in ni_arr.iter().enumerate() {
            let Some(child_name) = ni.get("family").and_then(Value::as_str) else {
                continue;
            };
            let Some((child_key, child_shared)) = child_name_to_key.get(child_name) else {
                continue;
            };
            let type_name = ni
                .get("type")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("Default");
            let mut nio = Map::new();
            nio.insert(
                "id".to_string(),
                json!(ni
                    .get("guid")
                    .and_then(Value::as_str)
                    .map(|g| format!("ni_{}", short_guid_slug(g, &idx.to_string())))
                    .unwrap_or_else(|| format!("ni_{}", idx))),
            );
            nio.insert("family_ref".to_string(), json!(child_key));
            nio.insert("family_name".to_string(), json!(child_name));
            nio.insert("type_name".to_string(), json!(type_name));
            nio.insert("shared".to_string(), json!(*child_shared));

            if let Some(at) = ni.get("at").and_then(Value::as_array) {
                if at.len() >= 2 {
                    if let Some(xs) = value_to_expr_string(&at[0]) {
                        nio.insert("x".to_string(), json!(xs));
                    }
                    if let Some(ys) = value_to_expr_string(&at[1]) {
                        nio.insert("y".to_string(), json!(ys));
                    }
                }
            }
            if let Some(off) = ni.get("offset").and_then(value_to_expr_string) {
                nio.insert("z".to_string(), json!(off));
            }
            if let Some(ang) = ni.get("angle").and_then(value_to_expr_string) {
                nio.insert("angle_deg".to_string(), json!(ang));
            }
            if let Some(vis) = ni
                .get("visible")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                nio.insert("visible".to_string(), json!(vis));
            }
            if let Some(lbl) = ni
                .get("label")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                nio.insert("label_param".to_string(), json!(lbl));
            }
            if let Some(p_map) = ni.get("params").and_then(Value::as_object) {
                let mut bound_params = Map::new();
                for (pk, pv) in p_map {
                    if let Some(expr_s) = value_to_expr_string(pv) {
                        bound_params.insert(pk.clone(), json!(expr_s));
                    } else if pv.is_boolean() {
                        bound_params.insert(pk.clone(), pv.clone());
                    }
                }
                if !bound_params.is_empty() {
                    nio.insert("params".to_string(), Value::Object(bound_params));
                }
            }
            nested_instances_out.push(Value::Object(nio));
        }
    }

    // Fill missing/zero parameter defaults from the first defined type, then evaluate formula parameters
    // so parametric extraction and baked fallback succeed even when defaults live only in `types`.
    let mut param_eval_vars = default_vars.clone();
    if let Some(t_map) = fam_val.get("types").and_then(Value::as_object) {
        if let Some((_, first_tv)) = t_map.iter().next() {
            if let Some(tv_obj) = first_tv.as_object() {
                for (k, v) in tv_obj {
                    if let Some(n) = v.as_f64().filter(|x| x.is_finite()) {
                        let cur = param_eval_vars.get(k).copied();
                        if cur.is_none() || (cur == Some(0.0) && n.abs() > 1e-6) {
                            param_eval_vars.insert(k.clone(), n);
                        }
                    }
                }
            }
        }
    }
    eval_formula_params_into_vars(fam_val, &mut default_vars);
    eval_formula_params_into_vars(fam_val, &mut param_eval_vars);

    // 5. Extract Tier-2 parametric geometry spec (forms + flexing 2D symbols)
    let parametric_val = extract_parametric_family_spec(
        fam_name,
        def_key,
        fam_val,
        bc_cat,
        &param_eval_vars,
        &material_param_names,
        guid_to_name,
        diagnostics_out,
    );
    let plane_frames_for_baked = extract_plane_frames(fam_val);
    let form_triangle_mesh = extract_form_triangle_meshes(fam_val);

    // 6. Collect types + per-type baked multi-form fallback geometry (Tier 3)
    let mut types_out: Vec<Value> = Vec::new();
    let mut baked_map = Map::new();
    if let Some(t_map) = fam_val.get("types").and_then(Value::as_object) {
        for (t_name, t_vals) in t_map {
            let mut type_vars = default_vars.clone();
            let mut out_vals = Map::new();
            if let Some(tv_obj) = t_vals.as_object() {
                for (k, v) in tv_obj {
                    if let Some(n) = v.as_f64() {
                        type_vars.insert(k.clone(), n);
                        out_vals.insert(k.clone(), json!({ "value": n, "unit": "mm" }));
                    } else if let Some(s) = v.as_str() {
                        let resolved = guid_to_name.get(s).cloned().unwrap_or_else(|| s.to_string());
                        out_vals.insert(k.clone(), json!(resolved));
                    } else if let Some(b) = v.as_bool() {
                        out_vals.insert(k.clone(), json!(b));
                    }
                }
            }
            eval_formula_params_into_vars(fam_val, &mut type_vars);
            let mut baked_solids: Vec<(bimmux_geom::RawMesh, Option<String>)> = Vec::new();
            let mut has_any_solid_form = false;
            let mut fallback_baked_mat: Option<String> = None;
            if let Some(forms_arr) = fam_val.get("forms").and_then(Value::as_array) {
                for form in forms_arr {
                    if let Some(vis) = form.get("visible") {
                        if !bimmux_geom::v03::eval_visible_cond(Some(vis), &type_vars) {
                            continue;
                        }
                    }
                    let is_void = form.get("void").and_then(Value::as_bool).unwrap_or(false);
                    let form_mat = if !is_void {
                        let m = form
                            .get("material")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .and_then(|raw_m| {
                                if material_param_names.contains(raw_m) || out_vals.contains_key(raw_m) {
                                    out_vals
                                        .get(raw_m)
                                        .and_then(Value::as_str)
                                        .map(|s| s.to_string())
                                        .or_else(|| {
                                            params_out.iter().find_map(|p| {
                                                if p.get("name").and_then(Value::as_str) == Some(raw_m) {
                                                    p.get("default").and_then(Value::as_str).map(|s| s.to_string())
                                                } else {
                                                    None
                                                }
                                            })
                                        })
                                } else {
                                    Some(guid_to_name.get(raw_m).cloned().unwrap_or_else(|| raw_m.to_string()))
                                }
                            })
                            .filter(|s| !s.trim().is_empty());
                        if fallback_baked_mat.is_none() {
                            fallback_baked_mat = m.clone();
                        }
                        m
                    } else {
                        None
                    };
                    let form_meshes = eval_form_meshes_for_vars(
                        form,
                        &plane_frames_for_baked,
                        &type_vars,
                    );
                    if form_meshes.is_empty() {
                        continue;
                    }
                    if is_void {
                        // In BIMCraft, a void cuts only the solids that stand before it in the form list.
                        let mut next_solids = Vec::with_capacity(baked_solids.len());
                        for (mut solid_mesh, mat) in baked_solids {
                            let mut alive = true;
                            for vm in &form_meshes {
                                match bimmux_geom::subtract_mesh(&solid_mesh, vm) {
                                    Some(cut) => solid_mesh = cut,
                                    None => {
                                        alive = false;
                                        break;
                                    }
                                }
                            }
                            if alive {
                                next_solids.push((solid_mesh, mat));
                            }
                        }
                        baked_solids = next_solids;
                    } else {
                        has_any_solid_form = true;
                        for m in form_meshes {
                            baked_solids.push((m, form_mat.clone()));
                        }
                    }
                }
            }

            if !baked_solids.is_empty() {
                // Keep materials of separate bodies separate.
                let mut mat_groups: Vec<(Option<String>, Vec<bimmux_geom::RawMesh>)> = Vec::new();
                for (m, mat) in baked_solids {
                    if let Some((_, list)) = mat_groups.iter_mut().find(|(gm, _)| gm == &mat) {
                        list.push(m);
                    } else {
                        mat_groups.push((mat, vec![m]));
                    }
                }
                if let [(mat, meshes)] = &mat_groups[..] {
                    let mut baked_entry = Map::new();
                    baked_entry.insert("mesh".to_string(), merge_raw_meshes(meshes));
                    if let Some(bm) = mat {
                        baked_entry.insert("material".to_string(), json!(bm));
                    }
                    baked_map.insert(t_name.clone(), Value::Object(baked_entry));
                } else {
                    let entries: Vec<Value> = mat_groups
                        .into_iter()
                        .map(|(mat, meshes)| {
                            let mut entry = Map::new();
                            entry.insert("mesh".to_string(), merge_raw_meshes(&meshes));
                            if let Some(bm) = mat {
                                entry.insert("material".to_string(), json!(bm));
                            }
                            Value::Object(entry)
                        })
                        .collect();
                    baked_map.insert(t_name.clone(), Value::Array(entries));
                }
            } else if has_any_solid_form {
                // All solid forms were completely cut away by voids -> emit empty array so no phantom box appears.
                baked_map.insert(t_name.clone(), Value::Array(Vec::new()));
            } else {
                let baked_mesh = if let Some(ref tm) = form_triangle_mesh {
                    tm.clone()
                } else {
                    let w = type_vars
                        .get("Width")
                        .or_else(|| type_vars.get("Diameter"))
                        .copied()
                        .unwrap_or(600.0);
                    let d = type_vars
                        .get("Depth")
                        .or_else(|| type_vars.get("Thickness"))
                        .or_else(|| type_vars.get("Diameter"))
                        .copied()
                        .unwrap_or(if bc_cat == "door" || bc_cat == "window" { 150.0 } else { 600.0 });
                    let h = type_vars.get("Height").copied().unwrap_or(900.0);
                    build_box_mesh(w, d, h)
                };
                let mut baked_entry = Map::new();
                baked_entry.insert("mesh".to_string(), baked_mesh);
                if let Some(bm) = fallback_baked_mat {
                    baked_entry.insert("material".to_string(), json!(bm));
                }
                baked_map.insert(t_name.clone(), Value::Object(baked_entry));
            }
            types_out.push(json!({
                "key": t_name,
                "name": t_name,
                "values": Value::Object(out_vals),
            }));
        }
    }
    if types_out.is_empty() {
        let fallback_mesh = form_triangle_mesh.unwrap_or_else(|| build_box_mesh(600.0, 600.0, 600.0));
        baked_map.insert("Default".to_string(), json!({ "mesh": fallback_mesh }));
        types_out.push(json!({ "key": "Default", "name": "Default", "values": {} }));
    }

    // 7. Extract 2D GOST Symbolic Curves (`symbols[]`) evaluated at default dimensions
    let symbols_2d_out = crate::symbols_2d::extract_static_symbols_2d(
        fam_name,
        fam_val,
        &default_vars,
        eval_simple_expr,
        diagnostics_out,
    );

    let resolve_val = json!({ "policy": ["library", "parametric", "baked"] });

    let mut fd = Map::new();
    fd.insert("key".to_string(), json!(def_key));
    fd.insert("name".to_string(), json!(fam_name));
    fd.insert("category".to_string(), json!(revit_cat));
    fd.insert("hosting".to_string(), json!(hosting));
    if is_shared {
        fd.insert("shared".to_string(), json!(true));
    }
    if work_plane_based || hosting == "work_plane" {
        fd.insert("work_plane_based".to_string(), json!(true));
    }
    if !always_vertical {
        fd.insert("always_vertical".to_string(), json!(false));
    }
    if cut_with_voids {
        fd.insert("cut_with_voids_when_loaded".to_string(), json!(true));
    }
    fd.insert("provenance".to_string(), provenance_val);
    fd.insert("resolve".to_string(), resolve_val);
    fd.insert("parameters".to_string(), Value::Array(params_out));
    fd.insert("types".to_string(), Value::Array(types_out));
    if !symbols_2d_out.is_empty() {
        fd.insert("symbols_2d".to_string(), Value::Array(symbols_2d_out));
    }
    if let Some(param_spec) = parametric_val {
        fd.insert("parametric".to_string(), param_spec);
    }
    if !nested_instances_out.is_empty() {
        fd.insert("nested_instances".to_string(), Value::Array(nested_instances_out));
    }
    if !connectors_out.is_empty() {
        fd.insert("connectors".to_string(), Value::Array(connectors_out));
    }
    if let Some(adp_val) = adaptive_spec {
        fd.insert("adaptive".to_string(), adp_val);
    }
    if !depends_on.is_empty() {
        fd.insert("depends_on".to_string(), json!(depends_on));
    }
    if !baked_map.is_empty() {
        fd.insert("baked".to_string(), Value::Object(baked_map));
    }
    let mut src_meta = Map::new();
    src_meta.insert("bimcraft_category".to_string(), json!(bc_cat));
    if let Some(k) = fam_val
        .get("kind")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        src_meta.insert("bimcraft_kind".to_string(), json!(k));
    }
    if let Some(op) = fam_val
        .get("operation")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        src_meta.insert("bimcraft_operation".to_string(), json!(op));
    }
    fd.insert("source_meta".to_string(), Value::Object(src_meta));
    family_defs_out.push(Value::Object(fd));
    Ok(())
}
