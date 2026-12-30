use super::family_emit::is_roundtrip_meta_param;
use super::helpers::deterministic_guid;
use super::read::convert_bimc_project;
use super::read_post::{curtain_type_in_param_name, MULLION_PARAM_PREFIX, PANEL_PARAM_PREFIX};
use super::write_types::build_guid_to_name_from_project;
use crate::json_mut::{array_mut, object_mut};
use bimmux_ir::errors::CliError;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Exact BIMCraft `PARAMETER_CATEGORIES` enum (`crates/core/src/model.rs`).
pub(super) const BIMCRAFT_PARAMETER_CATEGORIES: &[&str] = &[
    "wall",
    "floor",
    "ceiling",
    "roof",
    "toposolid",
    "door",
    "window",
    "room",
    "column",
    "component",
    "stair",
    "ramp",
    "railing",
    "railingrail",
    "railingpost",
    "railingbaluster",
    "railingpanel",
    "mass",
    "structuralcolumn",
    "footing",
    "beam",
    "stripfooting",
    "pipe",
    "duct",
    "conduit",
    "cabletray",
    "wire",
    "downconductor",
    "groundconductor",
    "cable",
    "project",
    "material",
    "sheet",
    "titleblock",
];

/// BIMCraft `Element` variants that accept a `params` map (matches `Element::params` in BIMCraft).
pub(super) const BIMCRAFT_PARAM_ELEMENT_CATEGORIES: &[&str] = &[
    "wall",
    "floor",
    "ceiling",
    "roof",
    "mass",
    "toposolid",
    "door",
    "window",
    "room",
    "column",
    "structuralcolumn",
    "footing",
    "beam",
    "stripfooting",
    "pipe",
    "duct",
    "conduit",
    "cabletray",
    "wire",
    "downconductor",
    "groundconductor",
    "cable",
    "component",
    "annotation",
    "stair",
    "ramp",
    "railing",
    "structuralframing",
    "sheet",
    "project",
];

pub(crate) const ROUNDTRIP_PARAM_CATEGORIES: &[&str] = &[
    "wall",
    "floor",
    "ceiling",
    "roof",
    "toposolid",
    "door",
    "window",
    "column",
    "structuralcolumn",
    "beam",
    "component",
    "pipe",
    "duct",
    "cabletray",
    "conduit",
    "room",
    "stair",
    "ramp",
    "railing",
];

pub(crate) fn is_bimcraft_param_category(cat: &str) -> bool {
    BIMCRAFT_PARAMETER_CATEGORIES.contains(&cat)
}

pub(super) fn is_bimcraft_param_element_category(cat: &str) -> bool {
    BIMCRAFT_PARAM_ELEMENT_CATEGORIES.contains(&cat)
}

pub(super) fn is_bimcraft_reserved_param(name: &str) -> bool {
    matches!(
        name,
        "Phase Created"
            | "Phase Demolished"
            | "Design Option"
            | "Paint"
            | "Mass"
            | "Mass Floor"
    )
}

pub(super) fn is_bimcraft_nameable(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_alphabetic() || name.chars().count() > 256 {
        return false;
    }
    chars.all(|c| c.is_alphanumeric() || c == '_' || c == ' ')
}

pub(super) fn is_bimcraft_own_field(cat: &str, name: &str) -> bool {
    // Core schedule own fields that BIMCraft forbids shadowing with a project parameter.
    if matches!(
        name,
        "Count"
            | "Phase Created"
            | "Phase Demolished"
            | "Design Option"
            | "Level"
            | "Type"
            | "Family"
    ) {
        return true;
    }
    match cat {
        "door" | "window" => matches!(
            name,
            "Mark" | "Width" | "Height" | "Sill" | "Host" | "Opening Area" | "Operation"
        ),
        "room" => matches!(
            name,
            "Number" | "Name" | "Area" | "Perimeter" | "Unbounded Height" | "Volume"
        ),
        "wall" => matches!(name, "Length" | "Height" | "Area" | "Volume" | "Thickness"),
        "floor" | "roof" | "ceiling" | "toposolid" => {
            matches!(name, "Area" | "Volume" | "Thickness" | "Perimeter" | "Slope" | "Name")
        }
        "column" | "structuralcolumn" | "footing" => {
            matches!(name, "Width" | "Depth" | "Height" | "Volume" | "Length")
        }
        "stair" => matches!(name, "Height" | "Width" | "Risers" | "Treads" | "Length"),
        "ramp" => matches!(name, "Height" | "Width" | "Slope" | "Length"),
        "railing" => matches!(name, "Length" | "Height" | "Host"),
        "beam" | "stripfooting" | "pipe" | "duct" | "conduit" | "cabletray" => {
            matches!(name, "Length" | "Width" | "Depth" | "Volume" | "System")
        }
        _ => false,
    }
}

pub(super) fn filter_bimcraft_param_categories(
    param_name: &str,
    categories: &[String],
    diagnostics: &mut Vec<Value>,
) -> Vec<String> {
    let mut kept = Vec::new();
    let mut dropped = Vec::new();
    for cat in categories {
        if is_bimcraft_param_category(cat) {
            if !kept.iter().any(|k| k == cat) {
                kept.push(cat.clone());
            }
        } else {
            dropped.push(cat.clone());
        }
    }
    if !dropped.is_empty() {
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_PARAM_CATEGORY_DROPPED",
            "message": format!(
                "Dropped unsupported BIMCraft parameter category binding(s) {} from parameter '{}'.",
                dropped.join(", "),
                param_name
            ),
            "metrics": {
                "parameter": param_name,
                "dropped_categories": dropped
            }
        }));
    }
    kept
}

pub(super) fn deterministic_project_uid(ir_obj: &Map<String, Value>, pname: &str) -> u64 {
    if let Some(src_id) = ir_obj
        .get("source")
        .and_then(|s| s.get("id"))
        .and_then(Value::as_str)
    {
        if let Some(raw) = src_id.strip_prefix("bimcraft:") {
            if let Ok(n) = raw.parse::<u64>() {
                if n != 0 {
                    return n;
                }
            }
        }
    }
    let mut h = Sha256::new();
    h.update(b"bimmux-bimcraft-uid-v1:");
    h.update(pname.as_bytes());
    let d = h.finalize();
    let n = u64::from_le_bytes([d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]]);
    if n == 0 { 1 } else { n }
}

/// The writer adds entries to these sections. One of a wrong type means a damaged file: an error is better than
/// starting the section anew and losing what it holds.
pub(super) fn check_base_sections(project: &Map<String, Value>) -> Result<(), CliError> {
    let check = |parent: &Map<String, Value>, prefix: &str, keys: &[&str]| {
        let wrong = keys
            .iter()
            .find(|k| parent.get(**k).is_some_and(|v| !v.is_object() && !v.is_null()));
        match wrong {
            Some(key) => Err(CliError::validation(
                "INVALID_BIMC",
                format!("'{prefix}{key}' of the base project must be a JSON object."),
                "Pass a valid .bimc project file to --base.",
                None,
            )),
            None => Ok(()),
        }
    };
    check(project, "", &["elements", "families", "library", "materials", "parameters", "types"])?;
    match project.get("types").and_then(Value::as_object) {
        Some(types) => check(
            types,
            "types.",
            &[
                "ceiling", "column", "curtain_panel", "door", "floor", "mullion", "railing", "roof", "runs", "stair",
                "structural_column", "toposolid", "wall", "window",
            ],
        ),
        None => Ok(()),
    }
}

pub(super) fn ensure_library_entry(
    library: &mut Map<String, Value>,
    next_id: &mut u64,
    kind: &str,
    name: &str,
) -> String {
    for entry in library.values() {
        if entry.get("kind").and_then(Value::as_str) == Some(kind)
            && entry.get("name").and_then(Value::as_str) == Some(name)
        {
            if let Some(g) = entry.get("guid").and_then(Value::as_str) {
                return g.to_string();
            }
        }
    }
    let guid = deterministic_guid(kind, name);
    while library.contains_key(&next_id.to_string()) {
        *next_id += 1;
    }
    let id = *next_id;
    *next_id += 1;
    library.insert(
        id.to_string(),
        json!({
            "kind": kind,
            "name": name,
            "guid": guid,
        }),
    );
    guid
}

pub(super) fn ensure_readonly_roundtrip_parameters(
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    diagnostics: &mut Vec<Value>,
) {
    let lib = object_mut(project, "library");
    let _g_sync = ensure_library_entry(lib, next_id, "parameter", "bimmux_sync_key");
    let _g_uid = ensure_library_entry(lib, next_id, "parameter", "revit_unique_id");

    let valid_rt_cats: Vec<String> = ROUNDTRIP_PARAM_CATEGORIES
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    let valid_rt_cats =
        filter_bimcraft_param_categories("bimmux_sync_key", &valid_rt_cats, diagnostics);

    let params = object_mut(project, "parameters");

    for (pname, desc) in [
        (
            "bimmux_sync_key",
            "Canonical bimmux sync_key preserved across Revit <-> BIMCraft round-trip (read-only).",
        ),
        (
            "revit_unique_id",
            "Revit Element UniqueId for lossless in-place adoption in SyncEngine (read-only).",
        ),
    ] {
        let entry = params.entry(pname.to_string()).or_insert_with(|| {
            json!({
                "kind": "text",
                "description": desc,
                "group": "Identity Data",
                "read_only": true,
                "scope": "instance",
                "categories": valid_rt_cats
            })
        });
        if let Some(obj) = entry.as_object_mut() {
            let mut merged: Vec<String> = obj
                .get("categories")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            for c in &valid_rt_cats {
                if !merged.iter().any(|x| x == c) {
                    merged.push(c.clone());
                }
            }
            let filtered = filter_bimcraft_param_categories(pname, &merged, diagnostics);
            obj.insert("categories".to_string(), json!(filtered));
        }
    }
}

pub(super) fn ir_family_def_has_geometry(fdef: &Value) -> bool {
    if fdef
        .get("parametric")
        .and_then(|p| p.get("forms"))
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty())
    {
        return true;
    }
    if fdef
        .get("nested_instances")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty())
    {
        return true;
    }
    if fdef.get("adaptive").is_some_and(|v| !v.is_null()) {
        return true;
    }
    if let Some(baked) = fdef.get("baked").and_then(Value::as_object) {
        for v in baked.values() {
            let check_mesh = |m: &Value| {
                m.get("vertices")
                    .and_then(Value::as_array)
                    .is_some_and(|a| a.len() >= 3)
                    && (m
                        .get("faces")
                        .and_then(Value::as_array)
                        .is_some_and(|a| !a.is_empty())
                        || m.get("indices")
                            .and_then(Value::as_array)
                            .is_some_and(|a| a.len() >= 3))
            };
            if let Some(arr) = v.as_array() {
                if arr
                    .iter()
                    .any(|it| it.get("mesh").is_some_and(check_mesh))
                {
                    return true;
                }
            } else if v.get("mesh").is_some_and(check_mesh) {
                return true;
            }
        }
    }
    false
}

pub(super) fn bimc_family_has_body(fam_obj: &Value) -> bool {
    if fam_obj
        .get("forms")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty())
    {
        return true;
    }
    if fam_obj
        .get("nested_instances")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty())
    {
        return true;
    }
    if fam_obj.get("adaptive").is_some_and(|v| !v.is_null()) {
        return true;
    }
    false
}

pub(super) fn audit_bimc_write_completeness(
    ir_elements: &[Value],
    written_elem_id_by_ir_idx: &HashMap<usize, String>,
    family_def_by_key: &HashMap<String, &Value>,
    family_def_by_name: &HashMap<String, &Value>,
    project: &Map<String, Value>,
    diagnostics: &mut Vec<Value>,
) -> (usize, usize) {
    let mut dropped_by_kind: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut empty_body_by_kind: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let guid_to_name = build_guid_to_name_from_project(project);
    let written_elems = project.get("elements").and_then(Value::as_object);
    let written_fams = project.get("families").and_then(Value::as_object);

    for (ir_idx, el) in ir_elements.iter().enumerate() {
        let kind = el
            .get("kind")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("unknown");
        let sk = el
            .get("sync_key")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("#{}", ir_idx));

        let Some(elem_id) = written_elem_id_by_ir_idx.get(&ir_idx) else {
            dropped_by_kind
                .entry(kind.to_string())
                .or_default()
                .push(sk);
            continue;
        };

        // Check if a written family-based element lost its 3D body despite having geometry in IR.
        if elem_id.is_empty() || kind == "opening" {
            continue;
        }
        let Some(w_el) = written_elems.and_then(|m| m.get(elem_id)) else {
            continue;
        };
        let w_cat = w_el.get("category").and_then(Value::as_str).unwrap_or("");
        if !matches!(w_cat, "component" | "door" | "window") {
            continue;
        }
        let Some(fam_ref_guid) = w_el.get("family").and_then(Value::as_str) else {
            // Project door/window types (`types.door`/`types.window`) synthesize built-in geometry.
            continue;
        };
        let fam_name = guid_to_name
            .get(fam_ref_guid)
            .map(String::as_str)
            .unwrap_or(fam_ref_guid);
        let written_has_body = written_fams
            .and_then(|m| m.get(fam_name))
            .is_some_and(bimc_family_has_body);
        if written_has_body {
            continue;
        }
        let fdef = el
            .get("family_ref")
            .and_then(Value::as_str)
            .and_then(|k| family_def_by_key.get(k).copied())
            .or_else(|| {
                el.get("family_name")
                    .and_then(Value::as_str)
                    .and_then(|n| family_def_by_name.get(n).copied())
            });
        let ir_has_geom = fdef.is_some_and(ir_family_def_has_geometry)
            || el.get("geometry").is_some_and(|g| !g.is_null())
            || el.get("mesh").is_some_and(|m| !m.is_null())
            || el
                .get("adaptive_points")
                .and_then(Value::as_array)
                .is_some_and(|a| !a.is_empty());
        if ir_has_geom {
            empty_body_by_kind
                .entry(kind.to_string())
                .or_default()
                .push(sk);
        }
    }

    let fmt_sample = |keys: &[String]| -> (Vec<String>, String) {
        let sample: Vec<String> = keys.iter().take(5).cloned().collect();
        let tail = if keys.len() > sample.len() {
            format!(" (+{} more)", keys.len() - sample.len())
        } else {
            String::new()
        };
        let joined = format!("{}{}", sample.join(", "), tail);
        (sample, joined)
    };

    let mut total_dropped = 0usize;
    for (kind, keys) in dropped_by_kind {
        let count = keys.len();
        total_dropped += count;
        let (sample, joined) = fmt_sample(&keys);
        let reason = if kind == "area" {
            " (BIMCraft has no area element, only rooms)"
        } else {
            ""
        };
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_WRITE_ELEMENTS_DROPPED",
            "message": format!(
                "Skipped {} '{}' IR element(s) not written to BIMCraft{}: {}",
                count, kind, reason, joined
            ),
            "metrics": {
                "kind": kind,
                "count": count,
                "sample_sync_keys": sample
            }
        }));
    }

    let mut total_empty_body = 0usize;
    for (kind, keys) in empty_body_by_kind {
        let count = keys.len();
        total_empty_body += count;
        let (sample, joined) = fmt_sample(&keys);
        diagnostics.push(json!({
            "filter": "bimmux-bimcraft",
            "level": "warn",
            "code": "BIMCRAFT_WRITE_ELEMENTS_EMPTY_BODY",
            "message": format!(
                "Wrote {} '{}' element(s) without 3D body geometry (family has no forms) despite IR geometry: {}",
                count, kind, joined
            ),
            "metrics": {
                "kind": kind,
                "count": count,
                "sample_sync_keys": sample
            }
        }));
    }

    (total_dropped, total_empty_body)
}

pub(super) fn sanitize_and_register_bimc_parameters(
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    diagnostics: &mut Vec<Value>,
) {
    // 1. Sanitize existing project["parameters"] entries against BIMCRAFT_PARAMETER_CATEGORIES.
    let mut empty_params = Vec::new();
    if let Some(params_obj) = project.get_mut("parameters").and_then(Value::as_object_mut) {
        for (pname, pval) in params_obj.iter_mut() {
            if let Some(po) = pval.as_object_mut() {
                if let Some(cats) = po.get("categories").and_then(Value::as_array) {
                    let raw: Vec<String> = cats
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect();
                    let kept = filter_bimcraft_param_categories(pname, &raw, diagnostics);
                    if kept.is_empty() {
                        empty_params.push(pname.clone());
                    } else {
                        po.insert("categories".to_string(), json!(kept));
                    }
                }
            }
        }
        for ep in &empty_params {
            params_obj.remove(ep);
        }
    }

    // 2. Collect family parameter names per family (by name and by library GUID) so family params aren't
    // mis-registered as project parameters.
    let guid_to_name = build_guid_to_name_from_project(project);
    let mut family_params_by_name: HashMap<String, HashSet<String>> = HashMap::new();
    if let Some(fams) = project.get("families").and_then(Value::as_object) {
        for (fname, fval) in fams {
            let set: HashSet<String> = fval
                .get("parameters")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|p| p.get("name").and_then(Value::as_str).map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            family_params_by_name.insert(fname.clone(), set);
        }
    }

    // 3. Walk elements and ensure every custom parameter in `el.params` is registered for `cat` with a matching kind.
    let mut needed_bindings: Vec<(String, String, &'static str)> = Vec::new();
    let mut existing_param_meta: HashMap<String, (String, String, HashSet<String>)> = HashMap::new();
    if let Some(params_obj) = project.get("parameters").and_then(Value::as_object) {
        for (pname, pval) in params_obj {
            let kind = pval
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("text")
                .to_string();
            let scope = pval
                .get("scope")
                .and_then(Value::as_str)
                .unwrap_or("instance")
                .to_string();
            let cats: HashSet<String> = pval
                .get("categories")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
                .unwrap_or_default();
            existing_param_meta.insert(pname.clone(), (kind, scope, cats));
        }
    }

    let param_holds = |kind: &str, v: &Value| -> bool {
        match kind {
            "text" => v.as_str().is_some_and(|s| s.chars().count() <= 256),
            "number" | "length" | "area" | "volume" | "angle" => {
                v.as_f64().is_some_and(|x| x.is_finite() && x.abs() <= 1e9)
            }
            "integer" => v
                .as_f64()
                .is_some_and(|x| x.is_finite() && x.abs() <= 1e9 && x.fract() == 0.0),
            "yesno" => v.is_boolean(),
            _ => false,
        }
    };

    let all_family_param_names: HashSet<String> = family_params_by_name
        .values()
        .flatten()
        .cloned()
        .collect();

    if let Some(elems) = project.get_mut("elements").and_then(Value::as_object_mut) {
        for el in elems.values_mut() {
            let Some(eo) = el.as_object_mut() else {
                continue;
            };
            let cat = eo
                .get("category")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if !is_bimcraft_param_element_category(&cat) {
                eo.remove("params");
                continue;
            }
            if !is_bimcraft_param_category(&cat) {
                continue;
            }
            let fam_ref = eo
                .get("family")
                .and_then(Value::as_str)
                .map(|r| guid_to_name.get(r).cloned().unwrap_or_else(|| r.to_string()));
            let Some(p_map) = eo.get_mut("params").and_then(Value::as_object_mut) else {
                continue;
            };
            let mut to_remove = Vec::new();
            for (raw_k, v) in p_map.iter() {
                let pname = guid_to_name
                    .get(raw_k)
                    .map(String::as_str)
                    .unwrap_or(raw_k.as_str());
                if is_bimcraft_reserved_param(pname) {
                    continue;
                }
                if let Some(ref fname) = fam_ref {
                    if family_params_by_name
                        .get(fname)
                        .is_some_and(|s| s.contains(pname))
                    {
                        continue;
                    }
                }
                if cat == "component" && all_family_param_names.contains(pname) {
                    to_remove.push(raw_k.clone());
                    diagnostics.push(json!({
                        "filter": "bimmux-bimcraft",
                        "level": "warn",
                        "code": "BIMCRAFT_PARAM_FAMILY_CLASH",
                        "message": format!(
                            "Dropped parameter '{}' on 'component' element because another family defines a parameter of that name.",
                            pname
                        ),
                        "metrics": { "parameter": pname, "category": cat }
                    }));
                    continue;
                }
                if !is_bimcraft_nameable(pname) || is_bimcraft_own_field(&cat, pname) {
                    to_remove.push(raw_k.clone());
                    diagnostics.push(json!({
                        "filter": "bimmux-bimcraft",
                        "level": "warn",
                        "code": "BIMCRAFT_PARAM_UNSUPPORTED",
                        "message": format!(
                            "Dropped parameter '{}' on '{}' element (reserved own field or invalid BIMCraft parameter name).",
                            pname, cat
                        ),
                        "metrics": { "parameter": pname, "category": cat }
                    }));
                    continue;
                }
                if let Some((ref pkind, ref pscope, _)) = existing_param_meta.get(pname) {
                    if pscope == "type" || !param_holds(pkind, v) {
                        to_remove.push(raw_k.clone());
                        diagnostics.push(json!({
                            "filter": "bimmux-bimcraft",
                            "level": "warn",
                            "code": "BIMCRAFT_PARAM_VALUE_INCOMPATIBLE",
                            "message": format!(
                                "Dropped incompatible value for parameter '{}' (scope={}, kind={}) on '{}' element.",
                                pname, pscope, pkind, cat
                            ),
                            "metrics": { "parameter": pname, "category": cat, "kind": pkind, "scope": pscope }
                        }));
                        continue;
                    }
                    needed_bindings.push((pname.to_string(), cat.clone(), "text"));
                } else {
                    let inferred = if v.is_boolean() {
                        "yesno"
                    } else if v.is_number() {
                        "number"
                    } else if v.is_string() {
                        "text"
                    } else {
                        to_remove.push(raw_k.clone());
                        continue;
                    };
                    if !param_holds(inferred, v) {
                        to_remove.push(raw_k.clone());
                        continue;
                    }
                    needed_bindings.push((pname.to_string(), cat.clone(), inferred));
                }
            }
            for rk in to_remove {
                p_map.remove(&rk);
            }
            if p_map.is_empty() {
                eo.remove("params");
            }
        }
    }

    for (pname, cat, inferred_kind) in needed_bindings {
        if !is_bimcraft_param_category(&cat) {
            continue;
        }
        if cat == "component" && all_family_param_names.contains(&pname) {
            continue;
        }
        let lib = object_mut(project, "library");
        let _ = ensure_library_entry(lib, next_id, "parameter", &pname);
        let params_obj = object_mut(project, "parameters");
        let entry = params_obj.entry(pname).or_insert_with(|| {
            json!({
                "kind": inferred_kind,
                "scope": "instance",
                "categories": [cat.clone()]
            })
        });
        if let Some(po) = entry.as_object_mut() {
            let cats = array_mut(po, "categories");
            let cv = json!(cat);
            if !cats.contains(&cv) {
                cats.push(cv);
            }
        }
    }
}

/// Record ids of a `--base` project by the `sync_key` that `bimcraft read` gives its elements. An element drawn in
/// BIMCraft has no stored key, so the reader makes one up, and Revit returns only that key. Running the reader itself
/// keeps the keys equal on both sides, with the numbering of levels and grids that share a name.
pub(super) fn base_ids_by_reader_sync_key(base: &Value) -> HashMap<String, String> {
    let Ok(ir) = convert_bimc_project(base, None, None, "internal", None, false) else {
        return HashMap::new();
    };
    ir.get("elements")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        // Further parts of a slab split by a shaft have no record of their own.
        .filter(|el| crate::shafts::split_part_index(el).is_none_or(|i| i == 0))
        .filter_map(|el| {
            let sync_key = el.get("sync_key")?.as_str()?;
            let id = el.get("extensions")?.get("bimcraft_id")?.as_str()?;
            Some((sync_key.to_string(), id.to_string()))
        })
        .collect()
}

pub(super) fn bimc_element<'a>(project: &'a Map<String, Value>, id: &str) -> Option<&'a Value> {
    project.get("elements").and_then(|m| m.get(id))
}

/// GUID the IR element was read with. Further parts of a slab split by a shaft carry the GUID of the whole slab, which
/// belongs to the first part.
pub(super) fn source_bimcraft_guid(ir_el: &Value) -> Option<&str> {
    ir_el
        .get("extensions")
        .and_then(|x| x.get("bimcraft_guid"))
        .and_then(Value::as_str)
        .filter(|_| crate::shafts::split_part_index(ir_el).is_none_or(|i| i == 0))
}

/// Record of the base project for an IR element: by `sync_key`, then by the BIMCraft GUID it was read with. A record
/// that belongs to another IR element is not returned.
pub(super) fn find_base_record_id<'a>(
    sync_key: &str,
    ir_el: &Value,
    by_sk: &'a HashMap<String, String>,
    by_guid: &'a crate::guids::GuidIndex,
) -> Option<&'a String> {
    let free = |id: &&String| by_guid.is_id_free(id, sync_key);
    by_sk
        .get(sync_key)
        .filter(free)
        .or_else(|| by_guid.get(source_bimcraft_guid(ir_el)?).filter(free))
}

/// Takes an existing record: its id, its GUID and the "already exists" flag.
pub(super) fn take_base_record(
    project: &Map<String, Value>,
    id: &str,
    guid_seed: &str,
    by_guid: &crate::guids::GuidIndex,
    cat: &str,
) -> (String, String, bool) {
    by_guid.take_id(id);
    let guid = bimc_element(project, id)
        .and_then(|e| e.get("guid"))
        .and_then(Value::as_str)
        .filter(|g| !g.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| by_guid.claim_generated(cat, guid_seed));
    (id.to_string(), guid, true)
}

/// Same as `resolve_or_alloc_bimc_slot` for a level or a grid. These are matched by name first, because other elements
/// refer to them by name; a renamed one is found by its `sync_key`.
#[allow(clippy::too_many_arguments)]
pub(super) fn resolve_or_alloc_datum_slot(
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    name: &str,
    sync_key: &str,
    ir_el: &Value,
    by_name: &HashMap<String, String>,
    by_sk: &HashMap<String, String>,
    by_guid: &crate::guids::GuidIndex,
    cat: &str,
) -> (String, String, bool) {
    // The record may have been renamed earlier in this write.
    let same_name = |id: &&String| {
        bimc_element(project, id).and_then(|e| e.get("name")).and_then(Value::as_str) == Some(name)
    };
    let existing = by_sk
        .get(sync_key)
        .filter(same_name)
        .filter(|id| by_guid.is_id_free(id, sync_key))
        .or_else(|| by_name.get(name).filter(same_name));
    match existing {
        Some(id) => take_base_record(project, id, name, by_guid, cat),
        None => resolve_or_alloc_bimc_slot(project, next_id, sync_key, ir_el, by_sk, by_guid, cat),
    }
}

/// Record id, GUID and "already exists" flag for an IR element: the record of the base project it belongs to, else a
/// new record.
///
/// A new GUID never repeats one of the project. BIMCraft property lines have no `params` to keep a `sync_key`, so an
/// earlier write of the same element is found by its generated GUID.
pub(super) fn resolve_or_alloc_bimc_slot(
    project: &mut Map<String, Value>,
    next_id: &mut u64,
    sync_key: &str,
    ir_el: &Value,
    by_sk: &HashMap<String, String>,
    by_guid: &crate::guids::GuidIndex,
    cat: &str,
) -> (String, String, bool) {
    let existing = find_base_record_id(sync_key, ir_el, by_sk, by_guid).or_else(|| {
        (matches!(cat, "propertyline" | "roomseparator") && !sync_key.is_empty())
            .then(|| by_guid.get(&deterministic_guid(cat, sync_key)))
            .flatten()
            .filter(|id| by_guid.is_id_free(id, sync_key))
    });
    if let Some(id) = existing {
        return take_base_record(project, id, sync_key, by_guid, cat);
    }
    while bimc_element(project, &next_id.to_string()).is_some()
        || project
            .get("library")
            .and_then(Value::as_object)
            .is_some_and(|m| m.contains_key(&next_id.to_string()))
    {
        *next_id += 1;
    }
    let id_str = next_id.to_string();
    *next_id += 1;
    let guid = source_bimcraft_guid(ir_el)
        .filter(|g| by_guid.claim(g))
        .map(str::to_string)
        .unwrap_or_else(|| by_guid.claim_generated(cat, if sync_key.is_empty() { &id_str } else { sync_key }));
    (id_str, guid, false)
}

pub(super) fn stamp_bimc_roundtrip_params(
    rec: &mut Map<String, Value>,
    sync_key: &str,
    revit_unique_id: Option<&str>,
    ir_params: Option<&Value>,
) {
    let is_opening = matches!(
        rec.get("category").and_then(Value::as_str),
        Some("door" | "window")
    );
    let mut p_map = rec
        .get("params")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if let Some(ip) = ir_params.and_then(Value::as_object) {
        for (k, v) in ip {
            if k == "Mark" && is_opening {
                if let Some(s) = v.as_str() {
                    rec.insert("mark".to_string(), json!(s));
                }
            } else if !is_roundtrip_meta_param(k)
                && (v.is_string() || v.is_number() || v.is_boolean())
            {
                p_map.insert(k.clone(), v.clone());
            }
        }
    }
    if !sync_key.is_empty() {
        p_map.insert("bimmux_sync_key".to_string(), json!(sync_key));
    }
    if let Some(uid) = revit_unique_id.map(str::trim).filter(|s| !s.is_empty()) {
        p_map.insert("revit_unique_id".to_string(), json!(uid));
    }
    if !p_map.is_empty() {
        rec.insert("params".to_string(), Value::Object(p_map));
    }
}

pub(super) fn stamp_bimc_curtain_part_params(rec: &mut Map<String, Value>, curtain: Option<&Value>) {
    let Some(cw) = curtain.and_then(Value::as_object) else {
        return;
    };
    let mut p_map = rec
        .get("params")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut changed = false;
    for (field, prefix) in [
        ("mullion_parameters", MULLION_PARAM_PREFIX),
        ("panel_parameters", PANEL_PARAM_PREFIX),
    ] {
        if let Some(part_params) = cw.get(field).and_then(Value::as_object) {
            for (k, v) in part_params {
                if !k.is_empty()
                    && !is_roundtrip_meta_param(k)
                    && (v.is_string() || v.is_number() || v.is_boolean())
                {
                    p_map.insert(format!("{prefix}{k}"), v.clone());
                    changed = true;
                }
            }
        }
    }
    if let Some(by_type) = cw
        .get("panel_parameters_by_type")
        .and_then(Value::as_object)
    {
        for (ptype, pmap) in by_type {
            if ptype.is_empty() {
                continue;
            }
            let ptype = curtain_type_in_param_name(ptype);
            if let Some(part_params) = pmap.as_object() {
                for (k, v) in part_params {
                    if !k.is_empty()
                        && !is_roundtrip_meta_param(k)
                        && (v.is_string() || v.is_number() || v.is_boolean())
                    {
                        p_map.insert(format!("{PANEL_PARAM_PREFIX}{ptype}__{k}"), v.clone());
                        changed = true;
                    }
                }
            }
        }
    }
    if changed {
        rec.insert("params".to_string(), Value::Object(p_map));
    }
}
